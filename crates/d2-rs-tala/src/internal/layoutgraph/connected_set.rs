// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Pointer identities visible to Graph.Containers while clusters are active.
use super::*;
use crate::internal::IdHashMap;
use std::ops::Range;

/// A vessel and its first member share an arena index, but are distinct Go
/// nodes. Keep that distinction when traversing retained container ownership.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum ConnectedNode {
    Active(NodeId),
    ClusterMember(NodeId),
}

impl ConnectedNode {
    pub(super) fn arena_node(self) -> NodeId {
        match self {
            Self::Active(n) | Self::ClusterMember(n) => n,
        }
    }
}

#[derive(Clone, Copy, Default)]
enum ConnectedVessel {
    #[default]
    Ordinary,
    Sequence,
    Cluster(usize),
}

// A walk has no callbacks or writes. Read each live ownership pointer once,
// retaining the distinction between a vessel and its first retained member.
#[derive(Default)]
struct ConnectedWalkNode {
    owner: std::cell::OnceCell<NodeId>,
    retained: std::cell::OnceCell<ConnectedNode>,
    parents: [std::cell::OnceCell<Option<ConnectedNode>>; 2],
}

struct ConnectedWalkView<'a> {
    graph: &'a ArenaGraph,
    nodes: &'a [ConnectedWalkNode],
}

impl ConnectedWalkView<'_> {
    fn owner(&self, n: NodeId) -> NodeId {
        *self.nodes[n.0 as usize]
            .owner
            .get_or_init(|| self.graph.active_aggregate_owner(n))
    }

    fn retained(&self, n: NodeId) -> ConnectedNode {
        *self.nodes[n.0 as usize]
            .retained
            .get_or_init(|| self.graph.retained_container_ref(n))
    }

    fn canonical(&self, node: ConnectedNode) -> ConnectedNode {
        match node {
            ConnectedNode::Active(n) => ConnectedNode::Active(self.owner(n)),
            retained => retained,
        }
    }

    fn index(node: ConnectedNode) -> usize {
        match node {
            ConnectedNode::Active(n) => 2 * n.0 as usize,
            ConnectedNode::ClusterMember(n) => 2 * n.0 as usize + 1,
        }
    }

    fn parent(&self, node: ConnectedNode) -> Option<ConnectedNode> {
        let index = Self::index(node);
        *self.nodes[index / 2].parents[index % 2].get_or_init(|| match node {
            ConnectedNode::ClusterMember(n) => Some(ConnectedNode::Active(self.owner(n))),
            ConnectedNode::Active(n) => self
                .graph
                .active_node_container(n)
                .map(|p| self.retained(p)),
        })
    }

    fn is_descendant(&self, mut node: ConnectedNode, ancestor: ConnectedNode) -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            let Some(parent) = self.parent(node) else {
                return false;
            };
            node = parent;
        }
    }
}

#[derive(Default)]
struct ConnectedLinks {
    offsets: Vec<usize>,
    neighbors: Vec<ConnectedNode>,
}

impl ConnectedLinks {
    fn rebuild(
        &mut self,
        slots: usize,
        links: impl DoubleEndedIterator<Item = (ConnectedNode, ConnectedNode)> + Clone,
    ) {
        self.offsets.clear();
        self.neighbors.clear();
        if links.clone().next().is_none() {
            return;
        }

        self.offsets.resize(slots + 1, 0);
        for (from, _) in links.clone() {
            self.offsets[ConnectedWalkView::index(from)] += 1;
        }
        let mut total = 0;
        for offset in &mut self.offsets {
            total += *offset;
            *offset = total;
        }

        self.neighbors
            .resize(total, ConnectedNode::Active(NodeId(0)));
        // Fill back to front, leaving each offset at the start of its row.
        // Forward and inverse links retain their original interleaving.
        for (from, to) in links.clone().rev() {
            let offset = &mut self.offsets[ConnectedWalkView::index(from)];
            *offset -= 1;
            self.neighbors[*offset] = to;
        }

        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_CONNECTED_LINKS") {
            let mut rows = vec![Vec::new(); slots];
            for (from, to) in links {
                rows[ConnectedWalkView::index(from)].push(to);
            }
            for (index, row) in rows.iter().enumerate() {
                assert_eq!(self.row(index), row);
            }
        }
    }

    fn row(&self, index: usize) -> &[ConnectedNode] {
        if self.offsets.is_empty() {
            return &[];
        }
        &self.neighbors[self.offsets[index]..self.offsets[index + 1]]
    }
}

/// Topology rows can be reused while the graph is borrowed. The queue and
/// reverse links still depend on each walk's exclusions.
#[derive(Default)]
struct ConnectedWalkScratch {
    nodes: Vec<ConnectedWalkNode>,
    excluded: Vec<ConnectedNode>,
    by_tala_id: IdHashMap<i64, NodeId>,
    child_marks: Vec<u32>,
    child_order: Vec<NodeId>,
    aggregate_scopes: Vec<bool>,
    children: Vec<ConnectedNode>,
    containers: Vec<(ConnectedNode, Range<usize>)>,
    cluster_rows: Vec<Range<usize>>,
    clusters: Vec<(ConnectedNode, Range<usize>)>,
    vessels: Vec<ConnectedVessel>,
    included_containers: Vec<usize>,
    excluded_flags: Vec<bool>,
    seen: Vec<bool>,
    container_links: ConnectedLinks,
    cluster_parents: ConnectedLinks,
    queue: VecDeque<ConnectedNode>,
}

impl ConnectedWalkScratch {
    fn retainable(&self) -> bool {
        const MAX_POOLED_NODES: usize = 4096;
        const MAX_POOLED_LINKS: usize = 4 * MAX_POOLED_NODES;
        self.nodes.capacity() <= MAX_POOLED_NODES
            && self.excluded.capacity() <= MAX_POOLED_LINKS
            && self.child_order.capacity() <= MAX_POOLED_LINKS
            && self.children.capacity() <= MAX_POOLED_LINKS
            && self.cluster_rows.capacity() <= MAX_POOLED_LINKS
            && self.included_containers.capacity() <= MAX_POOLED_NODES
            && self.container_links.neighbors.capacity() <= MAX_POOLED_LINKS
            && self.cluster_parents.neighbors.capacity() <= MAX_POOLED_LINKS
            // Flat walks can grow these without preparing per-node rows.
            && self.seen.capacity() <= 2 * MAX_POOLED_NODES
            && self.queue.capacity() <= MAX_POOLED_LINKS
    }
}

thread_local! {
    static CONNECTED_WALK_SCRATCH: std::cell::Cell<Option<Box<ConnectedWalkScratch>>> =
        const { std::cell::Cell::new(None) };
}

/// Several connected traversals over the same read-only graph segment.
pub(super) struct ConnectedWalks<'a> {
    graph: &'a ArenaGraph,
    scratch: Option<Box<ConnectedWalkScratch>>,
    flat: bool,
    #[cfg(feature = "diagnostic-traces")]
    used: bool,
}

impl ConnectedWalks<'_> {
    pub(super) fn collect(
        &mut self,
        start: ConnectedNode,
        excluded: &[ConnectedNode],
    ) -> Vec<ConnectedNode> {
        let scratch = self.scratch.as_mut().expect("connected walk scratch");
        if self.flat {
            if let ConnectedNode::Active(start) = start
                && excluded
                    .iter()
                    .all(|node| matches!(node, ConnectedNode::Active(_)))
            {
                let result = self
                    .graph
                    .connected_node_views_flat(start, excluded, scratch);
                #[cfg(feature = "diagnostic-traces")]
                if crate::internal::trace_env_enabled("D2RS_VERIFY_SCOPE_TOPOLOGY") {
                    self.graph.prepare_connected_rows(scratch);
                    assert_eq!(
                        result,
                        self.graph.connected_node_views_with_scratch(
                            ConnectedNode::Active(start),
                            excluded,
                            scratch,
                        )
                    );
                }
                return result;
            }
            self.graph.prepare_connected_rows(scratch);
        }
        let result = self
            .graph
            .connected_node_views_with_scratch(start, excluded, scratch);
        #[cfg(feature = "diagnostic-traces")]
        if std::mem::replace(&mut self.used, true)
            && crate::internal::trace_env_enabled("D2RS_VERIFY_CONNECTED_ROWS")
        {
            assert_eq!(result, self.graph.connected_node_views(start, excluded));
        }
        result
    }
}

impl Drop for ConnectedWalks<'_> {
    fn drop(&mut self) {
        let scratch = self.scratch.take().expect("connected walk scratch");
        if scratch.retainable() {
            let _ = CONNECTED_WALK_SCRATCH.try_with(|slot| slot.set(Some(scratch)));
        }
    }
}

impl ArenaGraph {
    pub(super) fn connected_node_id(&self, node: ConnectedNode) -> i64 {
        match node {
            ConnectedNode::Active(n) => self.active_node_tala_id(n),
            ConnectedNode::ClusterMember(n) => self.nodes[n.0 as usize].tala_id,
        }
    }

    #[inline]
    pub(super) fn connected_node_box(&self, node: ConnectedNode) -> Option<(Point, Size)> {
        match node {
            ConnectedNode::Active(n) => {
                Some((self.active_node_position(n)?, self.active_node_size(n)))
            }
            ConnectedNode::ClusterMember(n) => {
                Some((self.position(n)?, self.nodes[n.0 as usize].rect.size))
            }
        }
    }

    pub(super) fn connected_owning_container(&self, node: ConnectedNode) -> Option<NodeId> {
        self.active_node_container(node.arena_node())
    }

    pub(super) fn connected_spacing_delta(&self, node: ConnectedNode, other: ConnectedNode) -> f64 {
        let (proposed, node_size) = self
            .connected_node_box(node)
            .expect("positioned connected node");
        if let (ConnectedNode::Active(n), ConnectedNode::Active(o)) = (node, other) {
            return self.spacing_delta_with_loops(n, o, proposed);
        }
        let (other_position, other_size) = self
            .connected_node_box(other)
            .expect("positioned connected node");
        let decorations = |view: ConnectedNode| {
            let n = view.arena_node();
            if matches!(view, ConnectedNode::Active(_)) && self.active_node_is_aggregate(n) {
                (false, Insets::uniform(0.0))
            } else {
                (
                    self.nodes[n.0 as usize].shape == ShapeKind::SqlTable,
                    self.nodes[n.0 as usize].layout_margins,
                )
            }
        };
        let (node_table, node_margins) = decorations(node);
        let (other_table, other_margins) = decorations(other);
        // Every retained member edge was reconnected to the vessel.
        let delta = self.spacing_delta_for_geometry(
            proposed,
            node_size,
            other_position,
            other_size,
            node_table || other_table,
            node_margins,
            other_margins,
            (false, f64::NEG_INFINITY, f64::NEG_INFINITY),
        );
        let loops = |view| match view {
            ConnectedNode::Active(n) if self.active_node_is_aggregate(n) => None,
            ConnectedNode::Active(n) | ConnectedNode::ClusterMember(n) => {
                self.nodes[n.0 as usize].loop_offsets.as_ref()
            }
        };
        Self::spacing_delta_with_loop_geometry(
            delta,
            proposed,
            node_size,
            other_position,
            other_size,
            loops(node),
            loops(other),
        )
    }

    pub(super) fn translate_connected_node_boxes(&mut self, nodes: &[ConnectedNode], delta: Point) {
        let retained = nodes
            .iter()
            .filter_map(|&view| match view {
                ConnectedNode::ClusterMember(n) => self.position(n).map(|p| (n, p)),
                _ => None,
            })
            .collect::<Vec<_>>();
        let active = nodes
            .iter()
            .filter_map(|&view| match view {
                ConnectedNode::Active(n) => Some(n),
                _ => None,
            })
            .collect::<Vec<_>>();
        self.translate_active_node_boxes(&active, delta);
        // Translate each retained box from its own baseline. Vessel fallback
        // representation may already have materialized a member translation.
        for (n, p) in retained {
            let target = Point {
                x: p.x + delta.x,
                y: p.y + delta.y,
            };
            if let Ok(point) = self.owner_node_point(n) {
                self.trial_geometry_writes.record_node(n);
                self.write_owner_point(&point, target)
                    .expect("translated member Point");
                self.nodes[n.0 as usize].rect.origin = target;
                self.nodes[n.0 as usize].unpositioned_scope_translation = None;
            } else {
                self.set_position(n, target);
            }
        }
    }

    pub(super) fn retained_container_ref(&self, node: NodeId) -> ConnectedNode {
        if self.active_cluster_index(node).is_some() {
            ConnectedNode::ClusterMember(node)
        } else {
            ConnectedNode::Active(node)
        }
    }

    /// Node.isDescendantOf follows Container first, then the Cluster vessel.
    /// AddCluster cleared the retained members' Container pointers.
    pub(super) fn connected_parent(&self, node: ConnectedNode) -> Option<ConnectedNode> {
        match node {
            ConnectedNode::ClusterMember(n) => {
                Some(ConnectedNode::Active(self.active_aggregate_owner(n)))
            }
            ConnectedNode::Active(n) => self
                .active_node_container(n)
                .map(|p| self.retained_container_ref(p)),
        }
    }

    pub(super) fn connected_is_descendant(
        &self,
        mut node: ConnectedNode,
        ancestor: ConnectedNode,
    ) -> bool {
        loop {
            if node == ancestor {
                return true;
            }
            let Some(parent) = self.connected_parent(node) else {
                return false;
            };
            node = parent;
        }
    }

    /// Ordered Node.connectedNodes traversal, retaining cluster member keys
    /// in Graph.Containers. Upstream does not define order when multiple
    /// ownership-map entries enqueue different parents at the same BFS step.
    pub(super) fn connected_node_views(
        &self,
        start: ConnectedNode,
        excluded: &[ConnectedNode],
    ) -> Vec<ConnectedNode> {
        self.connected_walks().collect(start, excluded)
    }

    pub(super) fn connected_walks(&self) -> ConnectedWalks<'_> {
        let mut scratch = CONNECTED_WALK_SCRATCH
            .try_with(std::cell::Cell::take)
            .ok()
            .flatten()
            .unwrap_or_default();
        let flat = self.scope_has_no_aggregate_rows()
            && !crate::internal::trace_env_enabled("D2RS_TRACE_CONNECTED_ORDER")
            && {
                let topology = self.scope_topology();
                !topology.has_containers && !topology.has_aggregates && !topology.has_abductions
            };
        if !flat {
            self.prepare_connected_rows(&mut scratch);
        }
        ConnectedWalks {
            graph: self,
            scratch: Some(scratch),
            flat,
            #[cfg(feature = "diagnostic-traces")]
            used: false,
        }
    }

    fn connected_node_views_flat(
        &self,
        start: NodeId,
        excluded: &[ConnectedNode],
        scratch: &mut ConnectedWalkScratch,
    ) -> Vec<ConnectedNode> {
        // Without an ownership chain an excluded node only excludes itself.
        // The retained Node.Edges slices still determine enqueue order.
        let seen = &mut scratch.seen;
        seen.clear();
        seen.resize(self.nodes.len(), false);
        for &node in excluded {
            seen[node.arena_node().0 as usize] = true;
        }
        if std::mem::replace(&mut seen[start.0 as usize], true) {
            return Vec::new();
        }
        let queue = &mut scratch.queue;
        queue.clear();
        queue.push_back(ConnectedNode::Active(start));
        let mut result = Vec::new();
        while let Some(current) = queue.pop_front() {
            result.push(current);
            let node = current.arena_node();
            self.nodes[node.0 as usize].edges.with_header(|edges| {
                edges.for_each_value(|edge| {
                    let edge = &self.edge_records[edge.0 as usize];
                    let adjacent = if node == edge.from {
                        edge.to
                    } else {
                        edge.from
                    };
                    if !std::mem::replace(&mut seen[adjacent.0 as usize], true) {
                        queue.push_back(ConnectedNode::Active(adjacent));
                    }
                });
            });
        }
        result
    }

    fn prepare_connected_rows(&self, scratch: &mut ConnectedWalkScratch) {
        let ConnectedWalkScratch {
            nodes,
            by_tala_id,
            child_marks,
            child_order,
            aggregate_scopes,
            children,
            containers,
            cluster_rows,
            clusters,
            vessels,
            ..
        } = scratch;
        let node_count = self.nodes.len();
        nodes.clear();
        nodes.resize_with(node_count, ConnectedWalkNode::default);
        let view = ConnectedWalkView { graph: self, nodes };
        self.mark_container_order_aggregates(aggregate_scopes);
        // Both child orders use active owners. Stamp each owner once per
        // source slice for duplicate suppression and the subset test.
        let mut child_stamp = 0u32;
        children.clear();
        containers.clear();
        // The ordinary container and cluster-vessel walks both read the
        // same child row. Resolve it once and store all rows contiguously.
        for node in self.nodes.iter().filter(|n| n.is_container) {
            let n = node.input_id;
            let container = view.retained(n);
            let start = children.len();
            let has_aggregates = aggregate_scopes[n.0 as usize];
            let mut append_active = |children: &mut Vec<_>| {
                self.container_node_order_into_with_aggregates(
                    Some(n),
                    has_aggregates,
                    child_order,
                );
                #[cfg(feature = "diagnostic-traces")]
                if crate::internal::trace_env_enabled("D2RS_VERIFY_CONNECTED_ROWS") {
                    assert_eq!(*child_order, self.container_node_order(Some(n)));
                }
                children.extend(
                    child_order
                        .iter()
                        .map(|&child| ConnectedNode::Active(view.owner(child))),
                );
            };
            if let Some(source) = self
                .connected_container_child_order
                .get(&self.connected_node_id(container))
                .filter(|source| !source.is_empty())
            {
                // Use the retained order when it includes every live child.
                // Only walks with a retained header need the Tala-ID index.
                if child_stamp == 0 {
                    child_marks.clear();
                    child_marks.resize(node_count, 0u32);
                    by_tala_id.clear();
                    by_tala_id.reserve(node_count);
                    for node in &self.nodes {
                        by_tala_id.entry(node.tala_id).or_insert(node.input_id);
                    }
                }
                child_stamp += 1;
                children.reserve(source.len());
                for child_id in source {
                    let Some(&child) = by_tala_id.get(child_id) else {
                        continue;
                    };
                    let child = view.owner(child);
                    let mark = &mut child_marks[child.0 as usize];
                    if *mark != child_stamp {
                        *mark = child_stamp;
                        children.push(ConnectedNode::Active(child));
                    }
                }
                if !self.container_node_order_all_with_aggregates(
                    Some(n),
                    has_aggregates,
                    |child| child_marks[view.owner(child).0 as usize] == child_stamp,
                ) {
                    children.truncate(start);
                    append_active(children);
                }
            } else {
                append_active(children);
            }

            containers.push((container, start..children.len()));
        }
        // Rows are still in arena order, so cluster members can locate
        // their container ranges without a second per-node index.
        cluster_rows.clear();
        clusters.clear();
        vessels.clear();
        vessels.resize(node_count, ConnectedVessel::Ordinary);
        for cluster in self.clusters.iter().filter(|c| self.cluster_is_active(c)) {
            let start = cluster_rows.len();
            for &member in &cluster.members {
                if self.nodes[member.0 as usize].is_container {
                    let index = containers
                        .binary_search_by_key(&member, |(container, _)| container.arena_node())
                        .expect("cluster member container has a child row");
                    cluster_rows.push(containers[index].1.clone());
                }
            }
            let owner = cluster.members[0];
            if let Some(vessel @ ConnectedVessel::Ordinary) = vessels.get_mut(owner.0 as usize) {
                // Forward expansion used the first cluster row for this owner.
                *vessel = ConnectedVessel::Cluster(clusters.len());
            }
            clusters.push((ConnectedNode::Active(owner), start..cluster_rows.len()));
        }
        for sequence in self.sequences.iter().filter(|s| self.sequence_is_active(s)) {
            let owner = sequence.members[0];
            if let Some(vessel @ ConnectedVessel::Ordinary) = vessels.get_mut(owner.0 as usize)
                && self.active_cluster_owner(owner) == owner
            {
                *vessel = ConnectedVessel::Sequence;
            }
        }
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_CONNECTED_ROWS") {
            for (index, &vessel) in vessels.iter().enumerate() {
                let node = NodeId(index as u32);
                assert_eq!(
                    !matches!(vessel, ConnectedVessel::Ordinary),
                    self.active_aggregate_members(node).is_some()
                );
                let cluster = match vessel {
                    ConnectedVessel::Cluster(row) => Some(row),
                    _ => None,
                };
                assert_eq!(
                    cluster,
                    clusters
                        .iter()
                        .position(|(owner, _)| *owner == ConnectedNode::Active(node))
                );
            }
        }
        // Go's ConnectedNodeSet delegates to connectedNodes below 32 nodes,
        // which ranges over Graph.Containers and Graph.Clusters maps. Go 1.27
        // changes that visitation order across processes; the repeatability
        // report records the resulting trace-only divergence. In this small-
        // graph path, retain a stable Tala-ID order as Rust's deterministic
        // choice rather than claim one randomized Go run is canonical.
        if self.nodes.len() < 32 {
            containers.sort_by_key(|(container, _)| self.connected_node_id(*container));
        }
    }

    fn connected_node_views_with_scratch(
        &self,
        start: ConnectedNode,
        excluded_nodes: &[ConnectedNode],
        scratch: &mut ConnectedWalkScratch,
    ) -> Vec<ConnectedNode> {
        let ConnectedWalkScratch {
            nodes,
            excluded,
            children,
            containers,
            cluster_rows,
            clusters,
            vessels,
            included_containers,
            excluded_flags,
            seen,
            container_links,
            cluster_parents,
            queue,
            ..
        } = scratch;
        let view = ConnectedWalkView { graph: self, nodes };
        let start = view.canonical(start);
        excluded.clear();
        excluded.extend(excluded_nodes.iter().copied().map(|n| view.canonical(n)));
        #[cfg(feature = "diagnostic-traces")]
        let trace_connected = crate::internal::trace_env_value("D2RS_TRACE_CONNECTED_ORDER")
            .is_some_and(|target| {
                target == "all" || target == self.connected_node_id(start).to_string()
            });
        #[cfg(feature = "diagnostic-traces")]
        let (trace_cluster_order, trace_container_order) = if trace_connected {
            (
                clusters
                    .iter()
                    .map(|(vessel, _)| self.connected_node_id(*vessel))
                    .collect::<Vec<_>>(),
                containers
                    .iter()
                    .map(|(container, _)| self.connected_node_id(*container))
                    .collect::<Vec<_>>(),
            )
        } else {
            (Vec::new(), Vec::new())
        };
        #[cfg(feature = "diagnostic-traces")]
        if trace_connected {
            let source = containers
                .iter()
                .map(|(container, range)| {
                    (
                        self.connected_node_id(*container).to_string(),
                        children[range.clone()]
                            .iter()
                            .map(|child| self.connected_node_id(*child).to_string())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            let active = self
                .nodes
                .iter()
                .filter(|n| n.is_container)
                .map(|n| {
                    (
                        self.connected_node_id(view.retained(n.input_id))
                            .to_string(),
                        self.container_node_order(Some(n.input_id))
                            .into_iter()
                            .map(|child| {
                                self.connected_node_id(ConnectedNode::Active(view.owner(child)))
                                    .to_string()
                            })
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            let source_orders = self
                .nodes
                .iter()
                .filter(|n| n.is_container)
                .map(|n| {
                    let container = view.retained(n.input_id);
                    (
                        self.connected_node_id(container).to_string(),
                        self.connected_container_child_order
                            .get(&self.connected_node_id(container))
                            .cloned()
                            .unwrap_or_default(),
                    )
                })
                .collect::<Vec<_>>();
            let raw_containers = self
                .nodes
                .iter()
                .filter(|n| n.is_container)
                .map(|n| {
                    (
                        n.tala_id.to_string(),
                        self.containers
                            .get(&Some(n.input_id))
                            .into_iter()
                            .flatten()
                            .map(|child| self.nodes[child.0 as usize].tala_id.to_string())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>();
            eprintln!(
                "CONNECTED_MAP_RUST start={} containers={:?} active_containers={:?} source_orders={:?} raw_containers={:?}",
                self.connected_node_id(start),
                source,
                active,
                source_orders,
                raw_containers,
            );
        }
        // Flags are membership only: queue order still comes from the same
        // edge, cluster and container slices as the pointer walk.
        let slots = nodes.len() * 2;
        excluded_flags.clear();
        excluded_flags.resize(slots, false);
        for &node in excluded.iter() {
            excluded_flags[ConnectedWalkView::index(node)] = true;
        }
        let is_excluded = |node| excluded_flags[ConnectedWalkView::index(node)];
        // Exclusion and ownership cannot change during this walk. Build the
        // inverse links in container order once, rather than scan all entries
        // and their children again for every dequeued node. Forward and inverse
        // links share a list so nested-container enqueue order stays exact.
        included_containers.clear();
        included_containers.extend(containers.iter().enumerate().filter_map(
            |(index, (container, range))| {
                (!is_excluded(*container)
                    && !children[range.clone()].iter().copied().any(is_excluded))
                .then_some(index)
            },
        ));
        container_links.rebuild(
            slots,
            included_containers.iter().flat_map(|&index| {
                let (container, range) = &containers[index];
                let row = &children[range.clone()];
                let container = *container;
                row.iter()
                    .map(move |&child| (container, child))
                    .chain(row.iter().map(move |&child| (child, container)))
            }),
        );
        cluster_parents.rebuild(
            slots,
            clusters.iter().flat_map(|(vessel, rows)| {
                cluster_rows[rows.clone()]
                    .iter()
                    .map(|range| &children[range.clone()])
                    .filter(|children| !children.iter().copied().any(is_excluded))
                    .flatten()
                    .map(move |&child| (child, *vessel))
            }),
        );
        queue.clear();
        queue.push_back(start);
        seen.clear();
        seen.resize(slots, false);
        seen[ConnectedWalkView::index(start)] = true;
        let mut result = Vec::new();
        while let Some(current) = queue.pop_front() {
            if excluded.iter().any(|&e| {
                view.is_descendant(current, e)
                    || (view.is_descendant(e, current) && !view.is_descendant(start, current))
            }) {
                continue;
            }
            result.push(current);
            #[cfg(feature = "diagnostic-traces")]
            let mut trace_queue_adds = Vec::new();
            let mut add = |next| {
                if !std::mem::replace(&mut seen[ConnectedWalkView::index(next)], true) {
                    queue.push_back(next);
                    #[cfg(feature = "diagnostic-traces")]
                    if trace_connected {
                        trace_queue_adds.push(self.connected_node_id(next).to_string());
                    }
                }
            };
            // Reconnect moved every cluster member incident edge to its
            // vessel. Stable member edge slices are historical here.
            if let ConnectedNode::Active(n) = current {
                // Go's ConnectedNodeSet walks the pointer-visible Node.Edges
                // slice. ExtractTrees may remove an edge from Graph.Edges
                // while leaving that slice intact, so filtering through the
                // active edge order here would omit a tree connection and
                // change the BFS order (and the gap trace) for ordinary
                // descendants. Aggregate vessels still reconstruct their
                // abducted incidence below via active_edge_ids.
                let mut visit_edge = |edge| {
                    let next = ConnectedNode::Active(self.active_adjacent(n, edge));
                    if !is_excluded(next) {
                        add(next);
                    }
                };
                let vessel = vessels[n.0 as usize];
                #[cfg(feature = "diagnostic-traces")]
                if crate::internal::trace_env_enabled("TALA_TRACE_CLUSTER_ACTIVE_DETAIL") {
                    let _ = self.active_aggregate_members(n);
                }
                if matches!(vessel, ConnectedVessel::Ordinary) {
                    self.nodes[n.0 as usize].edges.with_header(|edges| {
                        edges.for_each_value(|&edge| visit_edge(edge));
                    });
                } else {
                    self.active_edge_ids(n).into_iter().for_each(visit_edge);
                }
                if let ConnectedVessel::Cluster(index) = vessel {
                    let (_, rows) = &clusters[index];
                    for range in &cluster_rows[rows.clone()] {
                        for &child in &children[range.clone()] {
                            add(child);
                        }
                    }
                }
            }
            let current_index = ConnectedWalkView::index(current);
            for &parent in cluster_parents.row(current_index) {
                add(parent);
            }
            for &next in container_links.row(current_index) {
                add(next);
            }
            #[cfg(feature = "diagnostic-traces")]
            if trace_connected {
                eprintln!(
                    "CONNECTED_STEP_RUST start={} current={} excluded={:?} enqueued={:?} clusters={:?} containers={:?}",
                    self.connected_node_id(start),
                    self.connected_node_id(current),
                    excluded
                        .iter()
                        .map(|node| self.connected_node_id(*node).to_string())
                        .collect::<Vec<_>>(),
                    trace_queue_adds,
                    trace_cluster_order,
                    trace_container_order
                );
            }
        }
        #[cfg(feature = "diagnostic-traces")]
        if trace_connected {
            eprintln!(
                "CONNECTED_WALK_RUST start={} result={:?}",
                self.connected_node_id(start),
                result
                    .iter()
                    .map(|node| self.connected_node_id(*node).to_string())
                    .collect::<Vec<_>>()
            );
        }
        result
    }
}

#[cfg(test)]
mod walk_view_tests {
    use super::*;

    fn nested() -> ArenaGraph {
        let input = crate::internal::graphjson::graphjson_to_graph(
            br#"{"nodes":[{"id":1},{"id":2},{"id":3},{"id":4},{"id":5}],"containers":{"0":[1],"1":[2,5],"2":[3,4]}}"#,
        )
        .unwrap();
        ArenaGraph::from_input(&input)
    }

    fn active(ids: &[u32]) -> Vec<ConnectedNode> {
        ids.iter()
            .map(|&id| ConnectedNode::Active(NodeId(id - 1)))
            .collect()
    }

    #[test]
    fn flat_walk_reuses_the_view_across_changes_to_exclusions() {
        let mut input = crate::Graph::default();
        let [start, first, second, end] = ["start", "first", "second", "end"].map(|name| {
            input.add_node(crate::Node::new(
                name,
                crate::Size {
                    width: 20.0,
                    height: 20.0,
                },
            ))
        });
        for (source, target) in [(start, second), (start, first), (second, end), (first, end)] {
            input.add_edge(crate::Edge { source, target });
        }
        let mut graph = ArenaGraph::from_input(&input);
        graph.refresh_node_order_membership();
        assert!(!graph.scope_topology().has_nears);
        graph
            .owner_node_near_map(start)
            .unwrap()
            .insert(Some(first))
            .unwrap();
        assert!(graph.scope_topology().has_nears);
        let mut walks = graph.connected_walks();
        assert!(walks.flat || crate::internal::trace_env_enabled("D2RS_TRACE_CONNECTED_ORDER"));
        let excluded = [ConnectedNode::Active(second)];
        assert_eq!(
            walks.collect(ConnectedNode::Active(start), &excluded),
            active(&[1, 2, 4]),
        );
        assert_eq!(
            walks.collect(ConnectedNode::Active(start), &[]),
            active(&[1, 3, 2, 4]),
        );
        assert!(
            walks
                .collect(ConnectedNode::Active(second), &excluded)
                .is_empty()
        );
    }

    #[test]
    fn nested_links_interleave_forward_and_inverse_entries_in_source_order() {
        let graph = nested();
        let mut walks = graph.connected_walks();
        assert_eq!(
            walks.collect(active(&[2])[0], &[]),
            active(&[2, 1, 3, 4, 5])
        );
        assert_eq!(walks.collect(active(&[3])[0], &active(&[4])), active(&[3]));
        // An excluded descendant blocks that container's links, but does not
        // block the ancestors of the starting container or their other children.
        assert_eq!(
            walks.collect(active(&[2])[0], &active(&[4])),
            active(&[2, 1, 5])
        );
        assert_eq!(
            walks.collect(active(&[2])[0], &[]),
            active(&[2, 1, 3, 4, 5])
        );
    }

    #[test]
    fn overlapping_duplicate_links_and_live_replacement_do_not_leave_stale_views() {
        let mut graph = nested();
        graph.nodes[4].is_container = true;
        graph
            .containers
            .insert(Some(NodeId(4)), vec![NodeId(2), NodeId(2)]);
        graph.connected_container_child_order.clear();
        // The ordinary child projection follows Node.Container. An overlapping
        // retained ownership view comes from the complete source-order slice.
        graph.connected_container_child_order.insert(5, vec![3, 3]);
        graph
            .containers
            .insert(Some(NodeId(1)), vec![NodeId(2), NodeId(3), NodeId(2)]);
        assert_eq!(
            graph.connected_node_views(active(&[3])[0], &[]),
            active(&[3, 2, 5, 1, 4])
        );
        graph.containers.insert(Some(NodeId(4)), vec![]);
        graph.connected_container_child_order.insert(5, vec![]);
        assert_eq!(
            graph.connected_node_views(active(&[3])[0], &[]),
            active(&[3, 2, 1, 4, 5])
        );
        assert_eq!(
            graph.connected_node_views(active(&[3])[0], &active(&[5])),
            active(&[3, 2, 4])
        );
    }
}
