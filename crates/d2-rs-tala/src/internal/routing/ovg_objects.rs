// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Root-owned routing objects. Internal references never own the root itself.
use super::ovg_ports::{PortEdge, PortNode, SharedPortNode};
use crate::internal::go_cell::GoCell;
use std::sync::{Arc, Mutex, Weak};

/// ovg.go `ovgSlabSize`: Connect carves edges from chunks of this many.
const OVG_SLAB_SIZE: usize = 256;
type EdgeSlot = std::sync::OnceLock<GoCell<PortEdge>>;

/// ovg.go `edgeSlab`: one chunk of edge objects. Each slot is written once,
/// when Connect carves it. A handle to an edge is the chunk plus its slot
/// number, so creating an edge allocates nothing and its handles share the
/// chunk the way Go's `*OVGEdge` pointers into `g.edgeSlab` keep the chunk
/// alive. The chunk lives while any object domain or handle retains it.
#[repr(transparent)]
#[derive(Debug)]
pub(super) struct EdgeSlab([EdgeSlot; OVG_SLAB_SIZE]);
impl EdgeSlab {
    fn slot(&self, index: u16) -> &GoCell<PortEdge> {
        self.0[usize::from(index)]
            .get()
            .expect("carved OVG edge slot")
    }
    fn slot_key(slab: *const Self, index: u16) -> usize {
        // repr(transparent): slot `index` sits at that array offset.
        slab as usize + usize::from(index) * std::mem::size_of::<EdgeSlot>()
    }
}

/// The OVG's current edge chunk (`OVG.edgeSlab`). A copied build starts a
/// fresh chunk: two builds must never carve the same slot.
#[derive(Debug, Default)]
pub(super) struct EdgeSlabCursor {
    slab: Option<Arc<EdgeSlab>>,
    next: u16,
}
impl Clone for EdgeSlabCursor {
    fn clone(&self) -> Self {
        Self::default()
    }
}
impl EdgeSlabCursor {
    /// ovg.go newSlabEdge.
    fn carve(&mut self, edge: PortEdge) -> (Arc<EdgeSlab>, u16) {
        if self.slab.is_none() || usize::from(self.next) == OVG_SLAB_SIZE {
            self.slab = Some(Arc::new(EdgeSlab(std::array::from_fn(|_| {
                std::sync::OnceLock::new()
            }))));
            self.next = 0;
        }
        let slab = self.slab.clone().expect("current OVG edge chunk");
        let index = self.next;
        self.next += 1;
        if slab.0[usize::from(index)].set(GoCell::new(edge)).is_err() {
            unreachable!("OVG edge slot carved twice");
        }
        (slab, index)
    }
}

#[derive(Default, Debug)]
struct Objects {
    parent: Option<Arc<ObjectRoot>>,
    rank: usize,
    nodes: Vec<Arc<GoCell<PortNode>>>,
    // Chunks holding at least one of this domain's edges. A chunk is pushed
    // once per run of edges, so retaining an edge costs no per-edge push.
    edges: Vec<Arc<EdgeSlab>>,
}
impl Objects {
    fn retain_slab(&mut self, slab: &Arc<EdgeSlab>) {
        if !self
            .edges
            .last()
            .is_some_and(|last| Arc::ptr_eq(last, slab))
        {
            self.edges.push(slab.clone());
        }
    }
}
#[derive(Default, Debug)]
pub(super) struct ObjectRoot(Mutex<Objects>);
// Union-find over object domains with no global lock. A domain is a
// representative while its `parent` is None, and a union sets the donor's
// parent while holding the donor's lock. So a domain locked and seen without
// a parent is the representative for as long as the lock is held. Two
// representatives are always locked in address order, and an operation that
// finds a locked domain already joined retries from the new representative.
// No caller callbacks run under these locks.
impl ObjectRoot {
    fn lock(&self) -> std::sync::MutexGuard<'_, Objects> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    fn representative(root: &Arc<Self>) -> Arc<Self> {
        let mut current = root.clone();
        loop {
            let parent = current.lock().parent.clone();
            match parent {
                Some(parent) => current = parent,
                None => return current,
            }
        }
    }
    /// Run `update` on the representative of `root`'s domain while it is
    /// locked and still the representative.
    fn with_representative<R>(
        root: &Arc<Self>,
        update: impl FnOnce(&Arc<Self>, &mut Objects) -> R,
    ) -> R {
        let mut current = root.clone();
        loop {
            let mut objects = current.lock();
            match objects.parent.clone() {
                None => return update(&current, &mut objects),
                Some(parent) => {
                    drop(objects);
                    current = parent;
                }
            }
        }
    }
    /// Union of the two domains (by rank; on a tie the first argument's
    /// representative owns), then `update` on the owner while it is locked.
    fn join<R>(
        a: &Arc<Self>,
        b: &Arc<Self>,
        update: impl FnOnce(&Arc<Self>, &mut Objects) -> R,
    ) -> R {
        if Arc::ptr_eq(a, b) {
            return Self::with_representative(a, update);
        }
        loop {
            let ra = Self::representative(a);
            let rb = Self::representative(b);
            if Arc::ptr_eq(&ra, &rb) {
                let mut objects = ra.lock();
                if objects.parent.is_none() {
                    return update(&ra, &mut objects);
                }
                continue;
            }
            let a_first = Arc::as_ptr(&ra) < Arc::as_ptr(&rb);
            let (first, second) = if a_first { (&ra, &rb) } else { (&rb, &ra) };
            let first_guard = first.lock();
            let second_guard = second.lock();
            if first_guard.parent.is_some() || second_guard.parent.is_some() {
                continue;
            }
            let (mut objects_a, objects_b) = if a_first {
                (first_guard, second_guard)
            } else {
                (second_guard, first_guard)
            };
            let (owner, mut owner_objects, mut donor_objects) = if objects_a.rank < objects_b.rank {
                (&rb, objects_b, objects_a)
            } else {
                if objects_a.rank == objects_b.rank {
                    objects_a.rank += 1;
                }
                (&ra, objects_a, objects_b)
            };
            for node in &donor_objects.nodes {
                node.write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .edges
                    .set_owner(Arc::downgrade(owner));
            }
            owner_objects.nodes.append(&mut donor_objects.nodes);
            owner_objects.edges.append(&mut donor_objects.edges);
            donor_objects.parent = Some(owner.clone());
            drop(donor_objects);
            return update(owner, &mut owner_objects);
        }
    }
    pub(super) fn add_node(root: &Arc<Self>, node: Arc<GoCell<PortNode>>) {
        Self::with_representative(root, |root, objects| {
            node.write()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .edges
                .set_owner(Arc::downgrade(root));
            objects.nodes.push(node);
        });
    }
    fn adopt(root: &Arc<Self>, other: &Arc<Self>) {
        Self::join(root, other, |_, _| ());
    }
    /// Join the endpoints' domains and retain the edge's chunk in the result.
    fn add_edge(a: &Arc<Self>, b: &Arc<Self>, slab: &Arc<EdgeSlab>) -> Arc<Self> {
        Self::join(a, b, |owner, objects| {
            objects.retain_slab(slab);
            owner.clone()
        })
    }
}

#[derive(Clone, Debug)]
pub(super) struct SharedPortEdge {
    slab: Arc<EdgeSlab>,
    index: u16,
    pub(super) root: Arc<ObjectRoot>,
}
impl SharedPortEdge {
    /// ovg.go Connect's `g.newSlabEdge(nodeA, nodeB)`.
    pub(super) fn new(
        cursor: &mut EdgeSlabCursor,
        from: &SharedPortNode,
        to: &SharedPortNode,
        from_slot: usize,
        to_slot: usize,
    ) -> Self {
        let (slab, index) = cursor.carve(PortEdge {
            from: u32::try_from(from_slot).expect("OVG node slot"),
            to: u32::try_from(to_slot).expect("OVG node slot"),
            from_object: from.0.clone(),
            to_object: to.0.clone(),
            distance: 0.0,
        });
        let root = ObjectRoot::add_edge(&from.1, &to.1, &slab);
        Self { slab, index, root }
    }
    fn cell(&self) -> &GoCell<PortEdge> {
        self.slab.slot(self.index)
    }
    pub(super) fn allocation_key(&self) -> usize {
        EdgeSlab::slot_key(Arc::as_ptr(&self.slab), self.index)
    }
    pub(super) fn read(&self) -> crate::internal::go_cell::GoCellRef<'_, PortEdge> {
        self.cell()
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
    pub(super) fn write(&self) -> EdgeWrite<'_> {
        let guard = self
            .cell()
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let before = (
            Arc::as_ptr(&guard.from_object),
            Arc::as_ptr(&guard.to_object),
        );
        EdgeWrite {
            guard: Some(guard),
            root: &self.root,
            before,
        }
    }
    pub(super) fn incident(&self, local_index: usize) -> IncidentEdge {
        #[cfg(not(any(test, feature = "diagnostic-traces")))]
        let _ = local_index;
        IncidentEdge {
            slab: Arc::downgrade(&self.slab),
            index: self.index,
            #[cfg(any(test, feature = "diagnostic-traces"))]
            local_index,
            retained_owner: None,
        }
    }
    #[cfg(test)]
    pub(super) fn downgrade(&self) -> Weak<EdgeSlab> {
        Arc::downgrade(&self.slab)
    }
}
// Endpoint pointer mutation changes reachability, not cached distance or any
// node's incident slice. Adopt the new allocation domains after releasing the
// edge lock; ordinary distance writes never enter ownership union.
pub(super) struct EdgeWrite<'a> {
    guard: Option<crate::internal::go_cell::GoCellMut<'a, PortEdge>>,
    root: &'a Arc<ObjectRoot>,
    before: (*const GoCell<PortNode>, *const GoCell<PortNode>),
}
impl std::ops::Deref for EdgeWrite<'_> {
    type Target = PortEdge;
    fn deref(&self) -> &PortEdge {
        self.guard.as_ref().unwrap()
    }
}
impl std::ops::DerefMut for EdgeWrite<'_> {
    fn deref_mut(&mut self) -> &mut PortEdge {
        self.guard.as_mut().unwrap()
    }
}
impl Drop for EdgeWrite<'_> {
    fn drop(&mut self) {
        let guard = self.guard.take().unwrap();
        let after = (
            Arc::as_ptr(&guard.from_object),
            Arc::as_ptr(&guard.to_object),
        );
        if after == self.before {
            return;
        }
        let endpoints = [guard.from_object.clone(), guard.to_object.clone()];
        drop(guard);
        for node in endpoints {
            let owner = node
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .edges
                .owner_root()
                .expect("live OVG endpoint allocation domain");
            ObjectRoot::adopt(self.root, &owner);
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct IncidentEdge {
    slab: Weak<EdgeSlab>,
    index: u16,
    // Source adjacency slots hold only an edge pointer. Local numbers are
    // diagnostic labels, not identity: a hierarchy import keeps the original
    // pointer even when the receiver has different edge indices.
    #[cfg(any(test, feature = "diagnostic-traces"))]
    local_index: usize,
    retained_owner: Option<Arc<ObjectRoot>>,
}
impl IncidentEdge {
    #[cfg(test)]
    pub(super) fn allocation_key(&self) -> usize {
        EdgeSlab::slot_key(self.slab.as_ptr(), self.index)
    }
    pub(super) fn record(&self) -> SharedPortEdge {
        SharedPortEdge {
            slab: self.slab.upgrade().expect("retained OVG edge object"),
            index: self.index,
            root: self
                .retained_owner
                .as_ref()
                .expect("retained OVG edge root")
                .clone(),
        }
    }
    pub(super) fn adjacent(&self, node: &SharedPortNode) -> SharedPortNode {
        let record = self.record();
        let edge = record.read();
        let other = if Arc::ptr_eq(&node.0, &edge.from_object) {
            &edge.to_object
        } else {
            &edge.from_object
        };
        SharedPortNode(other.clone(), node.1.clone())
    }
}
/// An incident slot in an OVG node's edge backing array. Stored slots never
/// carried an owner root; the reading header supplies it.
#[derive(Clone, Debug)]
pub(super) struct StoredIncident {
    slab: Weak<EdgeSlab>,
    index: u16,
    #[cfg(any(test, feature = "diagnostic-traces"))]
    local_index: usize,
}
impl StoredIncident {
    pub(super) fn allocation_key(&self) -> usize {
        EdgeSlab::slot_key(self.slab.as_ptr(), self.index)
    }
    /// Read an incident while its containing OVG node keeps the root alive.
    /// No retained edge or endpoint handle escapes this callback-free walk.
    pub(super) fn with_record<R>(&self, read: impl FnOnce(&PortEdge) -> R) -> R {
        let slab = self.slab.upgrade().expect("retained OVG edge object");
        let edge = slab
            .slot(self.index)
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        read(&edge)
    }
}
impl super::ovg_edge_header::SlotValue for IncidentEdge {
    type Stored = StoredIncident;
    fn retained(stored: &StoredIncident, owner: Option<Arc<ObjectRoot>>) -> Self {
        Self {
            slab: stored.slab.clone(),
            index: stored.index,
            #[cfg(any(test, feature = "diagnostic-traces"))]
            local_index: stored.local_index,
            retained_owner: owner,
        }
    }
    fn stored(&self) -> StoredIncident {
        StoredIncident {
            slab: self.slab.clone(),
            index: self.index,
            #[cfg(any(test, feature = "diagnostic-traces"))]
            local_index: self.local_index,
        }
    }
    fn into_stored(self) -> StoredIncident {
        StoredIncident {
            slab: self.slab,
            index: self.index,
            #[cfg(any(test, feature = "diagnostic-traces"))]
            local_index: self.local_index,
        }
    }
}
#[cfg(any(test, feature = "diagnostic-traces"))]
impl PartialEq<usize> for IncidentEdge {
    fn eq(&self, other: &usize) -> bool {
        self.local_index == *other
    }
}
#[cfg(any(test, feature = "diagnostic-traces"))]
impl serde::Serialize for IncidentEdge {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.local_index.serialize(serializer)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Point, ovg_ports::PortBuild};
    use super::*;
    #[test]
    fn rewritten_endpoint_domains_retain_incidents_and_release_without_cycles() {
        for side in [0, 1, 2] {
            let mut original = PortBuild::default();
            let a = original
                .add_point(
                    Point { x: 1., y: 2. },
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            let b = original
                .add_point(
                    Point { x: 11., y: 2. },
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            original
                .connect(
                    a,
                    b,
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            let edge = original.edges[0].clone();
            let mut foreign = PortBuild::default();
            let c = foreign
                .add_point(
                    Point { x: 101., y: 102. },
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            let d = foreign
                .add_point(
                    Point { x: 111., y: 102. },
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            foreign
                .connect(
                    c,
                    d,
                    &super::super::route_search_guard::OvgBuildBudget::new(),
                )
                .unwrap();
            let nodes = [
                Arc::downgrade(&original.nodes[a].0),
                Arc::downgrade(&original.nodes[b].0),
                Arc::downgrade(&foreign.nodes[c].0),
                Arc::downgrade(&foreign.nodes[d].0),
            ];
            let edges = [edge.downgrade(), foreign.edges[0].downgrade()];
            let roots = [
                Arc::downgrade(&original.nodes[a].1),
                Arc::downgrade(&foreign.nodes[c].1),
            ];
            if side != 1 {
                edge.write().from_object = foreign.nodes[c].0.clone();
            }
            if side != 0 {
                edge.write().to_object = foreign.nodes[d].0.clone();
            }
            drop(original);
            drop(foreign);
            assert!(nodes.iter().all(|n| n.upgrade().is_some()));
            assert!(edges.iter().all(|e| e.upgrade().is_some()));
            drop(edge);
            assert!(nodes.iter().all(|n| n.upgrade().is_none()));
            assert!(edges.iter().all(|e| e.upgrade().is_none()));
            assert!(roots.iter().all(|r| r.upgrade().is_none()));
        }
    }

    #[test]
    fn retained_nodes_edges_and_headers_keep_objects_then_release_every_allocation() {
        let mut source = PortBuild::default();
        let a = source
            .add_point(
                Point { x: 1.0, y: 2.0 },
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let b = source.allocate_node(Point { x: 11.0, y: 2.0 });
        source
            .connect(
                a,
                b,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let node = source.nodes[a].clone();
        let captured = node.read().edges.clone();
        let retained_edge = source.edges[0].clone();
        let source_root = Arc::downgrade(&node.1);
        let from = Arc::downgrade(&node.0);
        let foreign = Arc::downgrade(&source.nodes[b].0);
        let old_edge = retained_edge.downgrade();
        let mut receiver = PortBuild::default();
        let local = receiver.import_object(node.clone());
        let c = receiver
            .add_point(
                Point { x: 1.0, y: 12.0 },
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let receiver_root = Arc::downgrade(&receiver.nodes[c].1);
        let receiver_node = Arc::downgrade(&receiver.nodes[c].0);
        receiver
            .connect(
                local,
                c,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let late = source.allocate_node(Point { x: 1.0, y: 22.0 });
        let late_node = Arc::downgrade(&source.nodes[late].0);
        source
            .connect(
                a,
                late,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let late_edge = source.edges[1].downgrade();
        drop(source);
        drop(receiver);
        assert_eq!(node.read().edges.len(), 3);
        assert_eq!(captured.len(), 1);
        assert_eq!(
            captured.get(0).unwrap().adjacent(&node).point(),
            Point { x: 11.0, y: 2.0 }
        );
        let extracted = captured.get(0).unwrap();
        let extracted_record = extracted.record();
        drop(node);
        assert!(old_edge.upgrade().is_some() && foreign.upgrade().is_some());
        drop(captured);
        // An edge alone roots its endpoints and their current incidences.
        assert!(late_edge.upgrade().is_some() && receiver_node.upgrade().is_some());
        drop(retained_edge);
        assert!(old_edge.upgrade().is_some() && foreign.upgrade().is_some());
        drop(extracted);
        assert!(late_edge.upgrade().is_some());
        drop(extracted_record);
        assert!(from.upgrade().is_none() && foreign.upgrade().is_none());
        assert!(late_node.upgrade().is_none() && receiver_node.upgrade().is_none());
        assert!(old_edge.upgrade().is_none() && late_edge.upgrade().is_none());
        assert!(source_root.upgrade().is_none() && receiver_root.upgrade().is_none());
    }
}
