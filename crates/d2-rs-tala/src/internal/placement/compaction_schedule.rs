// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! placement/compaction_schedule.go: skip a compaction known to change
//! nothing.
//!
//! A compaction is a deterministic function of its options and of the state
//! placement changes: the geometry of the level's nodes and of their members,
//! the cluster arrangements, the herd fences and the routing costs. The image
//! below records that state bit for bit, for the level workspace and, on the
//! owner-session path, for the owner arena the session publishes positions
//! to (its bound points included). When the last compaction with the same
//! options left the level as it found it, and the level is still in that
//! state, running it again changes nothing, so it is skipped; that changes
//! only the work charged to its budgets. A compaction that changed the
//! state or failed is not recorded.
use super::model::{ClusterArrangement, HerdAssignment, Orientation};
use super::shared_topology::OwnerNodePointSnapshot;
use super::{ArenaGraph, NodeId};

/// The options a compaction call is a function of (compactionScheduleKey;
/// the edge abductions and move work limit are fixed per call site).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CompactionKey {
    horizontal: bool,
    factor: u64,
    include_sizes: bool,
}

impl CompactionKey {
    pub(super) fn new(horizontal: bool, factor: f64, include_sizes: bool) -> Self {
        Self {
            horizontal,
            factor: factor.to_bits(),
            include_sizes,
        }
    }
}

#[derive(PartialEq)]
struct NodeImage {
    position: Option<(u64, u64)>,
    origin: (u64, u64),
    size: (u64, u64),
    herd: Option<HerdImage>,
}

#[derive(PartialEq)]
struct HerdImage {
    orientation: Orientation,
    value: u64,
    same_side: Vec<i64>,
    opposite_side: Vec<i64>,
}

impl HerdImage {
    fn of(herd: &HerdAssignment) -> Self {
        Self {
            orientation: herd.orientation,
            value: herd.value.to_bits(),
            same_side: herd.same_side_paired.iter().copied().collect(),
            opposite_side: herd.opposite_side_paired.iter().copied().collect(),
        }
    }
}

impl HerdImage {
    fn matches(&self, herd: &HerdAssignment) -> bool {
        self.orientation == herd.orientation
            && self.value == herd.value.to_bits()
            && self.same_side.iter().eq(herd.same_side_paired.iter())
            && self
                .opposite_side
                .iter()
                .eq(herd.opposite_side_paired.iter())
    }
}

impl NodeImage {
    fn of(n: &super::model::ArenaNode) -> Self {
        Self {
            position: n.position.map(|p| (p.x.to_bits(), p.y.to_bits())),
            origin: (n.rect.origin.x.to_bits(), n.rect.origin.y.to_bits()),
            size: (n.rect.size.width.to_bits(), n.rect.size.height.to_bits()),
            herd: n.herd_assignment.as_ref().map(HerdImage::of),
        }
    }

    fn matches(&self, n: &super::model::ArenaNode) -> bool {
        self.position == n.position.map(|p| (p.x.to_bits(), p.y.to_bits()))
            && self.origin == (n.rect.origin.x.to_bits(), n.rect.origin.y.to_bits())
            && self.size == (n.rect.size.width.to_bits(), n.rect.size.height.to_bits())
            && match (&self.herd, &n.herd_assignment) {
                (None, None) => true,
                (Some(image), Some(herd)) => image.matches(herd),
                _ => false,
            }
    }
}

#[derive(PartialEq)]
struct ClusterImage {
    arrangement: ClusterArrangement,
    desired: ClusterArrangement,
    padding: u64,
    fixed_size: bool,
    members: Vec<NodeId>,
}

#[derive(Default)]
struct GraphImage {
    nodes: Vec<NodeImage>,
    bound_points: Vec<(NodeId, OwnerNodePointSnapshot)>,
    pending: Vec<(usize, (u64, u64))>,
    clusters: Vec<ClusterImage>,
    sequences: usize,
    node_order: Vec<NodeId>,
    routing: (u64, u64, u64),
}

/// The nodes whose geometry the image records, in a fixed order: the arena
/// nodes, then the transaction projections compaction moves with them.
fn image_nodes(graph: &ArenaGraph) -> impl Iterator<Item = &super::model::ArenaNode> {
    graph
        .nodes
        .iter()
        .chain(graph.transaction_external_containers.iter())
        .chain(
            graph
                .transaction_external_container_children
                .values()
                .flatten(),
        )
        .chain(
            graph
                .transaction_external_aggregate_children
                .values()
                .flatten(),
        )
}

impl GraphImage {
    fn capture(&mut self, graph: &ArenaGraph) {
        self.nodes.clear();
        let node_count = graph.nodes.len()
            + graph.transaction_external_containers.len()
            + graph
                .transaction_external_container_children
                .values()
                .map(Vec::len)
                .sum::<usize>()
            + graph
                .transaction_external_aggregate_children
                .values()
                .map(Vec::len)
                .sum::<usize>();
        self.nodes.reserve(node_count);
        self.nodes.extend(image_nodes(graph).map(NodeImage::of));
        self.bound_points.clear();
        if graph.has_bound_points() {
            self.bound_points
                .extend((0..graph.nodes.len()).filter_map(|i| {
                    let id = NodeId(i as u32);
                    graph.owner_node_point(id).ok().map(|p| (id, p.snapshot()))
                }));
        }
        self.pending.clear();
        self.pending.extend(
            graph
                .pending_cluster_vessel_positions
                .iter()
                .map(|(&key, p)| (key, (p.x.to_bits(), p.y.to_bits()))),
        );
        self.clusters.clear();
        self.clusters
            .extend(graph.clusters.iter().map(|cluster| ClusterImage {
                arrangement: cluster.arrangement,
                desired: cluster.desired_arrangement,
                padding: cluster.padding.to_bits(),
                fixed_size: cluster.fixed_size,
                members: cluster.members.clone(),
            }));
        self.sequences = graph.sequences.len();
        self.node_order.clone_from(&graph.node_order);
        let (ports, turns, crossings) = graph.cost_cache.raw();
        self.routing = (ports.to_bits(), turns.to_bits(), crossings.to_bits());
    }

    /// Compare directly with the live graph using the capture's bitwise representation.
    fn matches(&self, graph: &ArenaGraph) -> bool {
        let routing = graph.cost_cache.raw();
        if self.routing
            != (
                routing.0.to_bits(),
                routing.1.to_bits(),
                routing.2.to_bits(),
            )
            || self.sequences != graph.sequences.len()
            || self.node_order != graph.node_order
            || self.pending.len() != graph.pending_cluster_vessel_positions.len()
            || self.clusters.len() != graph.clusters.len()
        {
            return false;
        }
        let mut nodes = image_nodes(graph);
        for image in &self.nodes {
            match nodes.next() {
                Some(node) if image.matches(node) => {}
                _ => return false,
            }
        }
        if nodes.next().is_some() {
            return false;
        }
        if !self
            .pending
            .iter()
            .zip(&graph.pending_cluster_vessel_positions)
            .all(|(&(k, (x, y)), (&key, p))| k == key && x == p.x.to_bits() && y == p.y.to_bits())
        {
            return false;
        }
        if !self.clusters.iter().zip(&graph.clusters).all(|(image, c)| {
            image.arrangement == c.arrangement
                && image.desired == c.desired_arrangement
                && image.padding == c.padding.to_bits()
                && image.fixed_size == c.fixed_size
                && image.members == c.members
        }) {
            return false;
        }
        if !graph.has_bound_points() {
            return self.bound_points.is_empty();
        }
        let mut bound = self.bound_points.iter();
        for i in 0..graph.nodes.len() {
            let n = NodeId(i as u32);
            let Ok(point) = graph.owner_node_point(n) else {
                continue;
            };
            match bound.next() {
                Some((id, snapshot)) if *id == n && snapshot.same_state(&point.snapshot()) => {}
                _ => return false,
            }
        }
        bound.next().is_none()
    }
}

/// optimizerStateImage for one compaction call site: the level workspace
/// and, with an owner session, the owner arena.
#[derive(Default)]
pub(super) struct CompactionImage {
    level: GraphImage,
    owner: Option<GraphImage>,
}

impl CompactionImage {
    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn capture(level: &ArenaGraph, owner: Option<&ArenaGraph>) -> Self {
        let mut image = Self::default();
        image.recapture(level, owner);
        image
    }

    fn recapture(&mut self, level: &ArenaGraph, owner: Option<&ArenaGraph>) {
        self.level.capture(level);
        if let Some(owner) = owner {
            self.owner
                .get_or_insert_with(GraphImage::default)
                .capture(owner);
        } else {
            self.owner = None;
        }
    }

    /// `same(&CompactionImage::capture(level, owner))` without the capture.
    pub(super) fn matches(&self, level: &ArenaGraph, owner: Option<&ArenaGraph>) -> bool {
        self.level.matches(level)
            && match (&self.owner, owner) {
                (None, None) => true,
                (Some(image), Some(owner)) => image.matches(owner),
                _ => false,
            }
    }
}

/// compactionScheduleEntries: the option sets that recur within a level
/// (the sizeless phase's two axes, the sized phase's two axes once its
/// factor has reached 1).
const ENTRIES: usize = 4;

/// compactionSchedule for the compactions of one annealing phase of a level.
#[derive(Default)]
pub(super) struct CompactionSchedule {
    entries: [Option<(CompactionKey, CompactionImage)>; ENTRIES],
    before: Option<CompactionImage>,
    next: usize,
}

impl CompactionSchedule {
    /// Reuse the previous capture or the image evicted by `record_before`, as in
    /// Go's compactionSchedule.run (placement/compaction_schedule.go:90–111).
    pub(super) fn capture_before(
        &mut self,
        level: &ArenaGraph,
        owner: &ArenaGraph,
    ) -> CompactionImage {
        let previous = self.before.take();
        #[cfg(feature = "diagnostic-traces")]
        let reused = previous.is_some();
        let mut image = previous.unwrap_or_default();
        image.recapture(level, Some(owner));
        #[cfg(feature = "diagnostic-traces")]
        if reused && crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE") {
            assert!(
                image.matches(level, Some(owner)),
                "reused compaction image differs from live state"
            );
            crate::internal::call_counts::count!(CompactionImageReuseVerified);
        }
        image
    }

    /// Whether the last compaction with `key` changed nothing and the level
    /// is still in the state it left.
    pub(super) fn known_no_op(
        &self,
        key: CompactionKey,
        level: &ArenaGraph,
        owner: Option<&ArenaGraph>,
    ) -> bool {
        let Some((_, image)) = self.entries.iter().flatten().find(|(k, _)| *k == key) else {
            return false;
        };
        image.matches(level, owner)
    }

    /// Cache unchanged state or keep the image as scratch for the next capture.
    pub(super) fn record_before(
        &mut self,
        key: CompactionKey,
        before: CompactionImage,
        level: &ArenaGraph,
        owner: &ArenaGraph,
    ) {
        if !before.matches(level, Some(owner)) {
            self.before = Some(before);
            return;
        }
        let slot = self
            .entries
            .iter()
            .position(|entry| entry.as_ref().is_some_and(|(k, _)| *k == key))
            .unwrap_or_else(|| {
                let slot = self.next;
                self.next = (self.next + 1) % ENTRIES;
                slot
            });
        self.before = self.entries[slot]
            .replace((key, before))
            .map(|(_, image)| image);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Graph, Node, Point, Size};

    #[test]
    fn sized_schedule_recaptures_changed_and_evicted_images() {
        let mut input = Graph::default();
        input.add_node(Node::new(
            "node",
            Size {
                width: 30.,
                height: 20.,
            },
        ));
        let level = ArenaGraph::from_input(&input);
        let mut owner = ArenaGraph::from_input(&input);
        let node = NodeId(0);
        owner.set_position(node, Point { x: -0.0, y: 4. });
        let mut schedule = CompactionSchedule::default();
        let key = CompactionKey::new(true, 1., true);

        let before = schedule.capture_before(&level, &owner);
        let allocation = before.level.nodes.as_ptr();
        owner.set_position(node, Point { x: 0.0, y: 4. });
        schedule.record_before(key, before, &level, &owner);
        assert!(!schedule.known_no_op(key, &level, Some(&owner)));

        let before = schedule.capture_before(&level, &owner);
        assert_eq!(before.level.nodes.as_ptr(), allocation);
        schedule.record_before(key, before, &level, &owner);
        assert!(schedule.known_no_op(key, &level, Some(&owner)));

        owner.set_position(node, Point { x: -0.0, y: 4. });
        assert!(!schedule.known_no_op(key, &level, Some(&owner)));
        let before = schedule.capture_before(&level, &owner);
        schedule.record_before(key, before, &level, &owner);
        assert!(schedule.known_no_op(key, &level, Some(&owner)));

        owner.clear_position(node);
        let before = schedule.capture_before(&level, &owner);
        assert_eq!(before.level.nodes.as_ptr(), allocation);
        assert!(before.matches(&level, Some(&owner)));
    }
}
