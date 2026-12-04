// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Geometry and adapter projection journal shared by speculative trials.
//! Original GraphState.updateContext and geometry Transaction.Rollback restore
//! selected objects and fields; unrelated storage and node metadata stay live.

use super::shared_topology::OwnerNodePointSnapshot;
use super::*;

/// Reused write set for a trial whose rollback point is its entry geometry.
#[derive(Default)]
pub(super) struct TrialGeometryWrites {
    active: bool,
    nodes: Vec<NodeId>,
    recorded: Vec<bool>,
    pub(super) external_containers: bool,
    pub(super) external_container_children: bool,
    pub(super) external_aggregate_children: bool,
    pub(super) pending_vessel_positions: bool,
    pub(super) vessel_sizes: bool,
}

impl std::fmt::Debug for TrialGeometryWrites {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The scratch buffers can stay allocated across rollbacks without
        // changing the graph state.
        formatter
            .debug_struct("TrialGeometryWrites")
            .field("active", &self.active)
            .finish_non_exhaustive()
    }
}

impl TrialGeometryWrites {
    #[inline]
    pub(super) fn record_node(&mut self, node: NodeId) {
        if self.active && !self.recorded[node.0 as usize] {
            self.recorded[node.0 as usize] = true;
            self.nodes.push(node);
        }
    }

    fn finish(&mut self) {
        self.active = false;
        for node in self.nodes.drain(..) {
            self.recorded[node.0 as usize] = false;
        }
    }
}

// Source node geometry, plus the adapter fields that encode its phase frame.
// Topology, constraints, styles and map headers remain live through rollback.
#[derive(Clone, Copy)]
pub(super) struct TrialNodeGeometry {
    position: Option<Point>,
    rect: Rect,
    unpositioned_scope_translation: Option<Point>,
    scope_translation_materialized: bool,
    transaction_anchor_tala_id: Option<i64>,
    transaction_anchor_offset: Option<Point>,
    transaction_position_was_nil: bool,
}
impl TrialNodeGeometry {
    fn capture(node: &ArenaNode) -> Self {
        Self {
            position: node.position,
            rect: node.rect,
            unpositioned_scope_translation: node.unpositioned_scope_translation,
            scope_translation_materialized: node.scope_translation_materialized,
            transaction_anchor_tala_id: node.transaction_anchor_tala_id,
            transaction_anchor_offset: node.transaction_anchor_offset,
            transaction_position_was_nil: node.transaction_position_was_nil,
        }
    }
    fn restore(self, node: &mut ArenaNode) {
        node.position = self.position;
        node.rect = self.rect;
        node.unpositioned_scope_translation = self.unpositioned_scope_translation;
        node.scope_translation_materialized = self.scope_translation_materialized;
        node.transaction_anchor_tala_id = self.transaction_anchor_tala_id;
        node.transaction_anchor_offset = self.transaction_anchor_offset;
        node.transaction_position_was_nil = self.transaction_position_was_nil;
    }
}
pub(super) fn trial_external_geometry(nodes: &[ArenaNode]) -> Vec<TrialNodeGeometry> {
    nodes.iter().map(TrialNodeGeometry::capture).collect()
}
pub(super) fn restore_trial_external_geometry(
    nodes: &mut [ArenaNode],
    saved: &[TrialNodeGeometry],
) {
    restore_external_geometry::<false>(nodes, saved);
}
fn restore_external_geometry<const SKIP_UNCHANGED: bool>(
    nodes: &mut [ArenaNode],
    saved: &[TrialNodeGeometry],
) {
    for (node, geometry) in nodes.iter_mut().zip(saved) {
        if !SKIP_UNCHANGED || !geometry.matches_node(node) {
            geometry.restore(node);
        }
    }
}
/// Dense geometry slots for the external child lists. Keys and ranges locate
/// the saved boxes without copying the live map or allocating per child list.
#[derive(Clone, Default)]
pub(super) struct TrialExternalMapGeometry {
    groups: Vec<(i64, std::ops::Range<usize>)>,
    geometry: Vec<TrialNodeGeometry>,
}

impl TrialExternalMapGeometry {
    fn capture(&mut self, nodes: &BTreeMap<i64, Vec<ArenaNode>>) {
        self.groups.clear();
        self.geometry.clear();
        self.groups.reserve(nodes.len());
        self.geometry.reserve(nodes.values().map(Vec::len).sum());
        for (&key, children) in nodes {
            let start = self.geometry.len();
            self.geometry
                .extend(children.iter().map(TrialNodeGeometry::capture));
            self.groups.push((key, start..self.geometry.len()));
        }
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            assert!(
                self.matches_live(nodes),
                "external trial capture differs from live geometry"
            );
        }
    }

    fn matches_live(&self, live: &BTreeMap<i64, Vec<ArenaNode>>) -> bool {
        self.groups.len() == live.len()
            && self
                .groups
                .iter()
                .zip(live)
                .all(|((saved_key, range), (key, nodes))| {
                    saved_key == key
                        && same_live_geometry_list(&self.geometry[range.clone()], nodes)
                })
    }

    fn same(&self, other: &Self) -> bool {
        self.groups == other.groups && same_geometry_list(&self.geometry, &other.geometry)
    }
}

pub(super) fn trial_external_map_geometry(
    nodes: &BTreeMap<i64, Vec<ArenaNode>>,
) -> TrialExternalMapGeometry {
    let mut snapshot = TrialExternalMapGeometry::default();
    snapshot.capture(nodes);
    snapshot
}
pub(super) fn restore_trial_external_map_geometry(
    nodes: &mut BTreeMap<i64, Vec<ArenaNode>>,
    saved: &TrialExternalMapGeometry,
) {
    restore_external_map_geometry::<false>(nodes, saved);
}
fn restore_external_map_geometry<const SKIP_UNCHANGED: bool>(
    nodes: &mut BTreeMap<i64, Vec<ArenaNode>>,
    saved: &TrialExternalMapGeometry,
) {
    // Geometry rollback does not restore graph map membership/header fields.
    for (key, range) in &saved.groups {
        if let Some(nodes) = nodes.get_mut(key) {
            restore_external_geometry::<SKIP_UNCHANGED>(nodes, &saved.geometry[range.clone()]);
        }
    }
}

#[derive(Clone)]
pub(super) struct TrialGeometrySnapshot {
    commit_state: super::binpack_guard::GeometryCommitState,
    // False for a rollback-only snapshot, whose commit image is empty.
    commit_recorded: bool,
    members: Option<super::shared_topology::OwnerGeometryMembersSnapshot>,
    legacy_node_order: Vec<NodeId>,
    tree_orientations: Vec<(super::owner_tree_map::OwnerTreeId, i64)>,
    nodes: Vec<(NodeId, TrialNodeGeometry)>,
    owner_points: Vec<(NodeId, OwnerNodePointSnapshot)>,
    cluster_policies: Vec<(ClusterArrangement, ClusterArrangement, f64)>,
    owner_cluster_policies: Vec<(super::owner_groups::OwnerGroupId, String, String, f64)>,
    cluster_vessel_sizes: Vec<Size>,
    transaction_external_containers: Vec<TrialNodeGeometry>,
    transaction_external_container_children: TrialExternalMapGeometry,
    transaction_external_aggregate_children: TrialExternalMapGeometry,
    // Tracked clones keep their generations, so a restored snapshot also
    // restores the stamps its contents had.
    sized_adjacent_overrides: Tracked<BTreeMap<(NodeId, EdgeId), ProjectedAdjacent>>,
    sized_cluster_distance_boxes: Tracked<BTreeMap<(NodeId, i64), ProjectedClusterDistance>>,
    sized_edge_abductions: Tracked<Vec<SizedEdgeAbduction>>,
    sized_edge_abductions_present: bool,
    sized_projected_obstructions: Tracked<BTreeMap<(NodeId, EdgeId), SharedProjections>>,
    sized_projected_obstruction_sets:
        Tracked<BTreeMap<(NodeId, EdgeId), OrderedObstructionInventory>>,
    sized_collapsed_symmetry_neighbors: Tracked<BTreeMap<i64, Vec<ProjectedAdjacent>>>,
    pending_cluster_vessel_positions: BTreeMap<usize, Point>,
}

impl TrialGeometrySnapshot {
    pub(super) fn validate_commit(
        &self,
        graph: &ArenaGraph,
        overlaps: &BTreeSet<(NodeId, NodeId)>,
        exact_overlaps: &BTreeSet<(NodeId, NodeId)>,
        context: &dyn limits::Context,
        guard: &mut limits::WorkGuard<'_>,
        scratch: &mut super::binpack_guard::CommitCandidateScratch,
    ) -> Result<bool, limits::Error> {
        assert!(
            self.commit_recorded,
            "rollback-only geometry snapshot cannot validate a commit"
        );
        self.commit_state.validate_with_context_options(
            graph,
            overlaps,
            exact_overlaps,
            false,
            Some(context),
            guard,
            scratch,
        )
    }
    pub(super) fn original_size(&self, node: NodeId) -> Option<Size> {
        self.nodes
            .iter()
            .find(|(id, _)| *id == node)
            .map(|(_, geometry)| geometry.rect.size)
    }
    pub(super) fn original_position(&self, node: NodeId) -> Option<Point> {
        if let Some((_, point)) = self.owner_points.iter().find(|(id, _)| *id == node) {
            return point.captured_value();
        }
        self.nodes
            .iter()
            .find(|(id, _)| *id == node)
            .and_then(|(_, geometry)| geometry.position)
    }
}

impl ArenaGraph {
    /// Start after the caller has established the trial's entry checkpoint.
    /// Tracking is scoped to its movement and validation.
    pub(super) fn begin_trial_geometry_writes(&mut self) {
        let writes = &mut self.trial_geometry_writes;
        debug_assert!(!writes.active && writes.nodes.is_empty());
        writes.recorded.resize(self.nodes.len(), false);
        writes.external_containers = false;
        writes.external_container_children = false;
        writes.external_aggregate_children = false;
        writes.pending_vessel_positions = false;
        writes.vessel_sizes = false;
        writes.active = true;
    }

    /// A committed trial discards the write set. Projected aggregate
    /// synchronization also discards it before publishing alias sets that
    /// use the full geometry rollback.
    #[inline]
    pub(super) fn invalidate_trial_geometry_writes(&mut self) {
        if self.trial_geometry_writes.active {
            self.trial_geometry_writes.finish();
        }
    }

    /// transaction.go recordDescendants: actual canonical identities, every
    /// Containers key/value, and retained group Vessel/Container/Nodes. Never
    /// follow Node.Graph/Container links or deduplicate by the numeric Tala ID.
    fn trial_geometry_node_ids(&self) -> Vec<NodeId> {
        use super::owner_groups::OwnerGroupKind;
        use super::shared_topology::OwnerGraphId;
        // Only the selected set matters: it is returned in ascending id
        // order. Roots and Containers values are read in place from the
        // shared headers, as Go ranges over them, instead of being copied
        // into one owned Vec each. The descendant step that follows each
        // selected node's Containers entry adds nothing beyond this: every
        // Containers value is itself a root here, and an entry's visible
        // slots are exactly that value. So no per-node map lookup remains.
        let count = self.nodes.len();
        let mut selected = vec![false; count];
        let mut select = |node: NodeId| {
            assert!(
                (node.0 as usize) < count,
                "geometry snapshot canonical node"
            );
            selected[node.0 as usize] = true;
        };
        match self.owner_graph_member_header(OwnerGraphId(0)) {
            Ok(header) => header.iter_slots().flatten().for_each(&mut select),
            Err(_) => self.graph_node_order().into_iter().for_each(&mut select),
        }
        self.containers.for_each_entry(|container, children| {
            container.iter().copied().for_each(&mut select);
            children.for_each_node(&mut select);
        });
        for (index, cluster) in self.clusters.iter().enumerate() {
            cluster.members.iter().copied().for_each(&mut select);
            self.topology_vessel_node(TopologyVessel::Cluster(index))
                .into_iter()
                .for_each(&mut select);
            cluster
                .members
                .first()
                .and_then(|node| self.nodes[node.0 as usize].container)
                .into_iter()
                .for_each(&mut select);
        }
        for (index, sequence) in self.sequences.iter().enumerate() {
            sequence.members.iter().copied().for_each(&mut select);
            sequence.container.into_iter().for_each(&mut select);
            self.topology_vessel_node(TopologyVessel::Sequence(index))
                .into_iter()
                .for_each(&mut select);
        }
        for kind in [OwnerGroupKind::Cluster, OwnerGroupKind::Sequence] {
            if let Ok(map) = self.owner_graph_group_map(OwnerGraphId(0), kind) {
                for group in self
                    .owner_group_map_values(&map)
                    .expect("geometry group map")
                    .flatten()
                {
                    let fields = self
                        .owner_group_fields(group)
                        .expect("geometry group fields");
                    fields.vessel.into_iter().for_each(&mut select);
                    fields.container.into_iter().for_each(&mut select);
                    fields.nodes.iter_slots().flatten().for_each(&mut select);
                }
            }
        }
        // Ascending canonical ids, as the ordered set produced.
        selected
            .iter()
            .enumerate()
            .filter(|&(_, &seen)| seen)
            .map(|(index, _)| NodeId(index as u32))
            .collect()
    }

    pub(super) fn trial_geometry_snapshot(&self) -> TrialGeometrySnapshot {
        self.trial_geometry_snapshot_recording(true)
    }

    /// `trial_geometry_snapshot` for a trial that only rolls back: swap,
    /// alignment and symmetry trials validate their own way and never read
    /// the packing commit image, so it is not recorded. Go's Rollback
    /// likewise restores only the slots, cluster states and trees.
    pub(super) fn trial_geometry_rollback_snapshot(&self) -> TrialGeometrySnapshot {
        self.trial_geometry_snapshot_recording(false)
    }

    fn trial_geometry_snapshot_recording(&self, record_commit: bool) -> TrialGeometrySnapshot {
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(GeometrySnapshotUnchecked);
        let selected = self.trial_geometry_node_ids();
        let mut owner_cluster_policies = Vec::new();
        if let Ok(map) = self.owner_graph_group_map(
            super::shared_topology::OwnerGraphId(0),
            super::owner_groups::OwnerGroupKind::Cluster,
        ) {
            let mut seen = BTreeSet::new();
            for group in self
                .owner_group_map_values(&map)
                .expect("geometry cluster map")
                .flatten()
            {
                if !seen.insert(group) {
                    continue;
                }
                let policy = self
                    .owner_cluster_policy(group)
                    .expect("geometry cluster policy");
                owner_cluster_policies.push((
                    group,
                    policy.arrangement,
                    policy.desired_arrangement,
                    policy.padding,
                ));
            }
        }
        // Source captures only nonnil NodeToTree values, retaining the actual
        // Tree allocation across later map replacement. Graph.Trees is unrelated.
        let receiver = super::shared_topology::OwnerGraphId(0);
        let mut tree_orientations = BTreeMap::new();
        if let Ok(map) = self.owner_graph_node_to_tree_map(receiver) {
            for key in map.live_keys() {
                if let Some(Some(tree)) = self
                    .owner_graph_node_to_tree_entry(receiver, key)
                    .expect("geometry NodeToTree entry")
                {
                    tree_orientations.insert(
                        tree,
                        self.owner_tree(tree)
                            .expect("geometry Tree allocation")
                            .fields()
                            .orientation,
                    );
                }
            }
        }
        let mut snapshot = self.trial_geometry_adapter_snapshot(record_commit);
        snapshot.nodes = selected
            .iter()
            .map(|&node| {
                (
                    node,
                    TrialNodeGeometry::capture(&self.nodes[node.0 as usize]),
                )
            })
            .collect();
        if record_commit {
            for &node in &selected {
                snapshot
                    .commit_state
                    .record_geometry(self, super::binpack_traversal::PackingNodeRef::Node(node));
            }
        }
        // Inline positions are already captured in the node slots. Only
        // bound points have allocation and value state to save separately.
        if self.has_bound_points() {
            snapshot.owner_points = selected
                .iter()
                .copied()
                .filter_map(|node| {
                    self.owner_node_point(node)
                        .ok()
                        .map(|point| (node, point.snapshot()))
                })
                .collect();
        }
        snapshot.owner_cluster_policies = owner_cluster_policies;
        snapshot.tree_orientations = tree_orientations.into_iter().collect();
        snapshot
    }

    fn trial_geometry_adapter_snapshot(&self, record_commit: bool) -> TrialGeometrySnapshot {
        TrialGeometrySnapshot {
            commit_state: if record_commit {
                super::binpack_guard::GeometryCommitState::begin_capture(self)
            } else {
                super::binpack_guard::GeometryCommitState::unrecorded()
            },
            commit_recorded: record_commit,
            members: self
                .geometry_members_snapshot(super::shared_topology::OwnerGraphId(0))
                .ok(),
            legacy_node_order: self.node_order.clone(),
            tree_orientations: Vec::new(),
            nodes: Vec::new(),
            // transaction.go Rollback restores TopLeft's allocation as well
            // as its value. Inline ArenaNode copies cannot restore aliases.
            owner_points: Vec::new(),
            // Geometry rollback saves these three policy fields, not the
            // complete Cluster object (in particular, not FixedSize).
            cluster_policies: self
                .clusters
                .iter()
                .map(|cluster| {
                    (
                        cluster.arrangement,
                        cluster.desired_arrangement,
                        cluster.padding,
                    )
                })
                .collect(),
            owner_cluster_policies: Vec::new(),
            cluster_vessel_sizes: self.cluster_vessel_sizes.clone(),
            transaction_external_containers: trial_external_geometry(
                &self.transaction_external_containers,
            ),
            transaction_external_container_children: trial_external_map_geometry(
                &self.transaction_external_container_children,
            ),
            transaction_external_aggregate_children: trial_external_map_geometry(
                &self.transaction_external_aggregate_children,
            ),
            sized_adjacent_overrides: self.sized_adjacent_overrides.clone(),
            sized_cluster_distance_boxes: self.sized_cluster_distance_boxes.clone(),
            sized_edge_abductions: self.sized_edge_abductions.clone(),
            sized_edge_abductions_present: self.sized_edge_abductions_present,
            sized_projected_obstructions: self.sized_projected_obstructions.clone(),
            sized_projected_obstruction_sets: self.sized_projected_obstruction_sets.clone(),
            sized_collapsed_symmetry_neighbors: self.sized_collapsed_symmetry_neighbors.clone(),
            pending_cluster_vessel_positions: self.pending_cluster_vessel_positions.clone(),
        }
    }

    fn recapture_trial_geometry_adapter(&self, snapshot: &mut TrialGeometrySnapshot) {
        snapshot.commit_state.recapture(self);
        snapshot.commit_recorded = true;
        snapshot.members = self
            .geometry_members_snapshot(super::shared_topology::OwnerGraphId(0))
            .ok();
        snapshot.legacy_node_order.clone_from(&self.node_order);
        snapshot.tree_orientations.clear();
        snapshot.nodes.clear();
        snapshot.owner_points.clear();
        snapshot.cluster_policies.clear();
        snapshot
            .cluster_policies
            .extend(self.clusters.iter().map(|cluster| {
                (
                    cluster.arrangement,
                    cluster.desired_arrangement,
                    cluster.padding,
                )
            }));
        snapshot.owner_cluster_policies.clear();
        snapshot
            .cluster_vessel_sizes
            .clone_from(&self.cluster_vessel_sizes);
        snapshot.transaction_external_containers.clear();
        snapshot.transaction_external_containers.extend(
            self.transaction_external_containers
                .iter()
                .map(TrialNodeGeometry::capture),
        );
        snapshot
            .transaction_external_container_children
            .capture(&self.transaction_external_container_children);
        snapshot
            .transaction_external_aggregate_children
            .capture(&self.transaction_external_aggregate_children);
        snapshot
            .sized_adjacent_overrides
            .clone_from(&self.sized_adjacent_overrides);
        snapshot
            .sized_cluster_distance_boxes
            .clone_from(&self.sized_cluster_distance_boxes);
        snapshot
            .sized_edge_abductions
            .clone_from(&self.sized_edge_abductions);
        snapshot.sized_edge_abductions_present = self.sized_edge_abductions_present;
        snapshot
            .sized_projected_obstructions
            .clone_from(&self.sized_projected_obstructions);
        snapshot
            .sized_projected_obstruction_sets
            .clone_from(&self.sized_projected_obstruction_sets);
        snapshot
            .sized_collapsed_symmetry_neighbors
            .clone_from(&self.sized_collapsed_symmetry_neighbors);
        snapshot
            .pending_cluster_vessel_positions
            .clone_from(&self.pending_cluster_vessel_positions);

        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            let fresh = self.trial_geometry_adapter_snapshot(true);
            assert_eq!(snapshot.legacy_node_order, fresh.legacy_node_order);
            assert!(match (&snapshot.members, &fresh.members) {
                (Some(saved), Some(fresh)) => saved.same_state(fresh),
                (None, None) => true,
                _ => false,
            });
            assert!(snapshot.nodes.is_empty() && snapshot.owner_points.is_empty());
            assert!(
                snapshot.tree_orientations.is_empty() && snapshot.owner_cluster_policies.is_empty()
            );
            assert!(
                snapshot
                    .cluster_policies
                    .iter()
                    .zip(&fresh.cluster_policies)
                    .all(|(a, b)| a.0 == b.0 && a.1 == b.1 && same_f64(a.2, b.2))
            );
            assert_eq!(
                snapshot.cluster_policies.len(),
                fresh.cluster_policies.len()
            );
            assert!(same_vessel_sizes(
                &snapshot.cluster_vessel_sizes,
                &fresh.cluster_vessel_sizes
            ));
            assert!(same_vessel_positions(
                &snapshot.pending_cluster_vessel_positions,
                &fresh.pending_cluster_vessel_positions
            ));
            assert!(same_geometry_list(
                &snapshot.transaction_external_containers,
                &fresh.transaction_external_containers
            ));
            crate::internal::call_counts::count!(TrialCheckpointReuseVerified);
        }
    }

    /// Capture into private storage while the source traversal charges it.
    /// The image can be partial on error. The caller owns prior-state rollback.
    pub(super) fn capture_trial_geometry_with_guard(
        &self,
        guard: &mut limits::WorkGuard<'_>,
        captured: &mut Option<Arc<TrialGeometrySnapshot>>,
    ) -> Result<(), limits::Error> {
        use super::gap_transaction_work::{GeometryCaptureEvent, GeometrySnapshotObject};
        let mut storage = captured.take();
        let mut snapshot = storage
            .as_mut()
            .map(|image| Arc::get_mut(image).expect("geometry capture storage is private"));
        let mut fresh = None;
        let result = self.geometry_transaction_capture_walk(guard, &mut |graph, event| {
            if let GeometryCaptureEvent::Begin = event {
                // originalNodesRef and its visible copy precede the first poll.
                if let Some(snapshot) = snapshot.as_deref_mut() {
                    graph.recapture_trial_geometry_adapter(snapshot);
                } else {
                    fresh = Some(graph.trial_geometry_adapter_snapshot(true));
                }
                return;
            }
            let snapshot = snapshot
                .as_deref_mut()
                .or(fresh.as_mut())
                .expect("capture begins after preflight");
            if let GeometryCaptureEvent::Node(object) = event {
                use super::binpack_traversal::PackingNodeRef;
                let node = match object {
                    GeometrySnapshotObject::Node(node) => PackingNodeRef::Node(node),
                    GeometrySnapshotObject::Cluster(index) => PackingNodeRef::Cluster(index),
                    GeometrySnapshotObject::Sequence(index) => PackingNodeRef::Sequence(index),
                };
                snapshot.commit_state.record_geometry(graph, node);
            }
            match event {
                GeometryCaptureEvent::Node(GeometrySnapshotObject::Node(node)) => {
                    snapshot.nodes.push((
                        node,
                        TrialNodeGeometry::capture(&graph.nodes[node.0 as usize]),
                    ));
                    if let Ok(point) = graph.owner_node_point(node) {
                        snapshot.owner_points.push((node, point.snapshot()));
                    }
                }
                GeometryCaptureEvent::Cluster(group) => {
                    let policy = graph
                        .owner_cluster_policy(group)
                        .expect("captured cluster policy");
                    snapshot.owner_cluster_policies.push((
                        group,
                        policy.arrangement,
                        policy.desired_arrangement,
                        policy.padding,
                    ));
                }
                GeometryCaptureEvent::Tree(tree) => {
                    snapshot.tree_orientations.push((
                        tree,
                        graph
                            .owner_tree(tree)
                            .expect("captured Tree")
                            .fields()
                            .orientation,
                    ));
                }
                GeometryCaptureEvent::Node(_) => {} // compact-only projection fields are retained by the adapter base
                GeometryCaptureEvent::Begin => unreachable!(),
                GeometryCaptureEvent::End => {}
            }
        });
        *captured = storage.or_else(|| fresh.map(Arc::new));
        result
    }

    /// A cluster optimization transaction changes geometry on existing source
    /// pointers. A numerical candidate must not replace the owning arena and
    /// detach geo.Point handles retained by the caller.
    pub(super) fn publish_cluster_optimization_candidate(&mut self, candidate: Self) {
        assert_eq!(
            self.nodes.len(),
            candidate.nodes.len(),
            "cluster geometry cannot allocate source nodes"
        );
        let mut geometry = candidate.trial_geometry_rollback_snapshot();
        for (node, _) in &geometry.nodes {
            Pipeline::publish_induced_owner_point(self, *node, candidate.position(*node));
        }
        // Keep the actual owner point bindings and Graph.Nodes/Containers
        // headers. The clone's snapshots refer to detached allocations.
        geometry.owner_points.clear();
        geometry.members = None;
        self.restore_trial_geometry_snapshot(geometry);
        self.cell_size = candidate.cell_size;
    }

    pub(super) fn restore_trial_geometry_snapshot(&mut self, snapshot: TrialGeometrySnapshot) {
        self.trial_geometry_writes.finish();
        for (node, geometry) in snapshot.nodes {
            geometry.restore(&mut self.nodes[node.0 as usize]);
        }
        for (node, point) in &snapshot.owner_points {
            self.restore_owner_node_point(*node, point)
                .expect("gap point rollback");
        }
        for (cluster, (arrangement, desired_arrangement, padding)) in
            self.clusters.iter_mut().zip(snapshot.cluster_policies)
        {
            cluster.arrangement = arrangement;
            cluster.desired_arrangement = desired_arrangement;
            cluster.padding = padding;
        }
        for (group, arrangement, desired, padding) in snapshot.owner_cluster_policies {
            self.set_owner_cluster_orientation_policy(group, arrangement, desired, padding)
                .expect("geometry cluster policy rollback");
        }
        for (tree, orientation) in snapshot.tree_orientations {
            self.set_owner_tree_orientation(tree, orientation)
                .expect("geometry Tree rollback");
        }
        if let Some(members) = &snapshot.members {
            self.restore_geometry_members(members)
                .expect("geometry member rollback");
        }
        // Ordinary geometry trials leave member order unchanged. Preserve the
        // valid derived cache in that common path; invalidating it unconditionally
        // sends every scoring read through repeated aggregate scans.
        if self.node_order != snapshot.legacy_node_order {
            self.node_order = snapshot.legacy_node_order;
            self.invalidate_node_order_membership();
            self.refresh_node_order_membership();
        }
        self.cluster_vessel_sizes = snapshot.cluster_vessel_sizes;
        restore_trial_external_geometry(
            &mut self.transaction_external_containers,
            &snapshot.transaction_external_containers,
        );
        restore_trial_external_map_geometry(
            &mut self.transaction_external_container_children,
            &snapshot.transaction_external_container_children,
        );
        restore_trial_external_map_geometry(
            &mut self.transaction_external_aggregate_children,
            &snapshot.transaction_external_aggregate_children,
        );
        self.sized_adjacent_overrides = snapshot.sized_adjacent_overrides;
        self.sized_cluster_distance_boxes = snapshot.sized_cluster_distance_boxes;
        self.sized_edge_abductions = snapshot.sized_edge_abductions;
        self.sized_edge_abductions_present = snapshot.sized_edge_abductions_present;
        self.sized_projected_obstructions = snapshot.sized_projected_obstructions;
        self.sized_projected_obstruction_sets = snapshot.sized_projected_obstruction_sets;
        self.sized_collapsed_symmetry_neighbors = snapshot.sized_collapsed_symmetry_neighbors;
        self.pending_cluster_vessel_positions = snapshot.pending_cluster_vessel_positions;
    }
}

impl ArenaGraph {
    /// `restore_trial_geometry_snapshot(snapshot.clone())` without cloning
    /// the snapshot, so one rollback point serves many trials, as Go's
    /// Transaction.Rollback restores from its retained GraphState. A
    /// `Tracked` field whose generation equals the snapshot's already holds
    /// its contents (every mutable borrow draws a fresh generation) and is
    /// left in place. Geometry already on the saved bits needs no rewrite.
    pub(super) fn restore_trial_geometry_snapshot_ref(&mut self, snapshot: &TrialGeometrySnapshot) {
        fn restore_tracked<T: Clone>(live: &mut Tracked<T>, saved: &Tracked<T>) {
            if live.generation() != saved.generation() {
                live.clone_from(saved);
            }
        }
        let writes = &mut self.trial_geometry_writes;
        let tracked = writes.active;
        let indexed_snapshot = snapshot.nodes.len() == self.nodes.len();
        let mut restore_node = |node: NodeId, geometry: TrialNodeGeometry| {
            let live = &mut self.nodes[node.0 as usize];
            if !geometry.matches_node(live) {
                geometry.restore(live);
            }
        };
        if tracked && !snapshot.commit_recorded {
            let saved = &snapshot.nodes;
            for &node in &writes.nodes {
                // Captures use ascending stable ids and omit nodes outside the
                // source transaction's retained set.
                if indexed_snapshot {
                    restore_node(node, saved[node.0 as usize].1);
                } else if let Ok(index) = saved.binary_search_by_key(&node, |entry| entry.0) {
                    restore_node(node, saved[index].1);
                }
            }
        } else {
            // Checked captures keep the source transaction's traversal
            // order. Their slots are not indexed by stable NodeId.
            for &(node, geometry) in &snapshot.nodes {
                if !tracked || writes.recorded[node.0 as usize] {
                    restore_node(node, geometry);
                }
            }
        }
        writes.finish();
        let restore_vessel_sizes = !tracked || writes.vessel_sizes;
        let restore_containers = !tracked || writes.external_containers;
        let restore_container_children = !tracked || writes.external_container_children;
        let restore_aggregate_children = !tracked || writes.external_aggregate_children;
        let restore_vessel_positions = !tracked || writes.pending_vessel_positions;
        for (node, point) in &snapshot.owner_points {
            self.restore_owner_node_point(*node, point)
                .expect("gap point rollback");
        }
        for (cluster, &(arrangement, desired_arrangement, padding)) in
            self.clusters.iter_mut().zip(&snapshot.cluster_policies)
        {
            cluster.arrangement = arrangement;
            cluster.desired_arrangement = desired_arrangement;
            cluster.padding = padding;
        }
        for (group, arrangement, desired, padding) in &snapshot.owner_cluster_policies {
            self.set_owner_cluster_orientation_policy(
                *group,
                arrangement.clone(),
                desired.clone(),
                *padding,
            )
            .expect("geometry cluster policy rollback");
        }
        for &(tree, orientation) in &snapshot.tree_orientations {
            self.set_owner_tree_orientation(tree, orientation)
                .expect("geometry Tree rollback");
        }
        if let Some(members) = &snapshot.members {
            self.restore_geometry_members(members)
                .expect("geometry member rollback");
        }
        if self.node_order != snapshot.legacy_node_order {
            self.node_order.clone_from(&snapshot.legacy_node_order);
            self.invalidate_node_order_membership();
            self.refresh_node_order_membership();
        }
        if restore_vessel_sizes
            && !same_vessel_sizes(&self.cluster_vessel_sizes, &snapshot.cluster_vessel_sizes)
        {
            self.cluster_vessel_sizes
                .clone_from(&snapshot.cluster_vessel_sizes);
        }
        if restore_containers {
            restore_external_geometry::<true>(
                &mut self.transaction_external_containers,
                &snapshot.transaction_external_containers,
            );
        }
        if restore_container_children {
            restore_external_map_geometry::<true>(
                &mut self.transaction_external_container_children,
                &snapshot.transaction_external_container_children,
            );
        }
        if restore_aggregate_children {
            restore_external_map_geometry::<true>(
                &mut self.transaction_external_aggregate_children,
                &snapshot.transaction_external_aggregate_children,
            );
        }
        restore_tracked(
            &mut self.sized_adjacent_overrides,
            &snapshot.sized_adjacent_overrides,
        );
        restore_tracked(
            &mut self.sized_cluster_distance_boxes,
            &snapshot.sized_cluster_distance_boxes,
        );
        restore_tracked(
            &mut self.sized_edge_abductions,
            &snapshot.sized_edge_abductions,
        );
        self.sized_edge_abductions_present = snapshot.sized_edge_abductions_present;
        restore_tracked(
            &mut self.sized_projected_obstructions,
            &snapshot.sized_projected_obstructions,
        );
        restore_tracked(
            &mut self.sized_projected_obstruction_sets,
            &snapshot.sized_projected_obstruction_sets,
        );
        restore_tracked(
            &mut self.sized_collapsed_symmetry_neighbors,
            &snapshot.sized_collapsed_symmetry_neighbors,
        );
        if restore_vessel_positions
            && !same_vessel_positions(
                &self.pending_cluster_vessel_positions,
                &snapshot.pending_cluster_vessel_positions,
            )
        {
            self.pending_cluster_vessel_positions
                .clone_from(&snapshot.pending_cluster_vessel_positions);
        }
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            let by_reference = self.geometry_fingerprint();
            self.restore_trial_geometry_snapshot(snapshot.clone());
            if let Some(field) = by_reference.difference(&self.geometry_fingerprint()) {
                panic!("trial restore by reference differs in {field}");
            }
            crate::internal::call_counts::count!(TrialRestoreVerified);
            if tracked {
                crate::internal::call_counts::count!(TrialDirtyRestoreVerified);
            }
        }
    }
}

fn same_f64(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}
fn same_point(a: Point, b: Point) -> bool {
    same_f64(a.x, b.x) && same_f64(a.y, b.y)
}
fn same_optional_point(a: Option<Point>, b: Option<Point>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => same_point(a, b),
        (None, None) => true,
        _ => false,
    }
}
fn same_size(a: Size, b: Size) -> bool {
    same_f64(a.width, b.width) && same_f64(a.height, b.height)
}
fn same_vessel_sizes(a: &[Size], b: &[Size]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(&a, &b)| same_size(a, b))
}
fn same_vessel_positions(a: &BTreeMap<usize, Point>, b: &BTreeMap<usize, Point>) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|((ka, &a), (kb, &b))| ka == kb && same_point(a, b))
}
impl TrialNodeGeometry {
    /// Bit-for-bit equality of every field `restore` writes.
    fn same_bits(&self, other: &Self) -> bool {
        same_optional_point(self.position, other.position)
            && same_point(self.rect.origin, other.rect.origin)
            && same_size(self.rect.size, other.rect.size)
            && same_optional_point(
                self.unpositioned_scope_translation,
                other.unpositioned_scope_translation,
            )
            && self.scope_translation_materialized == other.scope_translation_materialized
            && self.transaction_anchor_tala_id == other.transaction_anchor_tala_id
            && same_optional_point(
                self.transaction_anchor_offset,
                other.transaction_anchor_offset,
            )
            && self.transaction_position_was_nil == other.transaction_position_was_nil
    }

    /// Compare the live rollback fields in place and stop at the first difference.
    fn matches_node(&self, node: &ArenaNode) -> bool {
        let Self {
            position,
            rect,
            unpositioned_scope_translation,
            scope_translation_materialized,
            transaction_anchor_tala_id,
            transaction_anchor_offset,
            transaction_position_was_nil,
        } = *self;
        let matches = same_optional_point(position, node.position)
            && same_point(rect.origin, node.rect.origin)
            && same_size(rect.size, node.rect.size)
            && same_optional_point(
                unpositioned_scope_translation,
                node.unpositioned_scope_translation,
            )
            && scope_translation_materialized == node.scope_translation_materialized
            && transaction_anchor_tala_id == node.transaction_anchor_tala_id
            && same_optional_point(transaction_anchor_offset, node.transaction_anchor_offset)
            && transaction_position_was_nil == node.transaction_position_was_nil;
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            assert_eq!(matches, self.same_bits(&Self::capture(node)));
        }
        matches
    }
}
fn same_geometry_list(a: &[TrialNodeGeometry], b: &[TrialNodeGeometry]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.same_bits(b))
}
/// gap_noop_replay.go graphGeometryFingerprint: what a geometry checkpoint
/// captures and restores, for exact before/after comparison. Floats compare
/// bit for bit, top-left bindings and member headers by allocation, and the
/// projection maps by their generation stamps (equal stamps, equal
/// contents). Cluster and sequence vessel bounds are compared as packing
/// reads them, which also covers serialized vessels of inactive groups.
#[derive(Default)]
pub(super) struct GeometryFingerprint {
    nodes: Vec<(NodeId, TrialNodeGeometry)>,
    owner_points: Vec<(NodeId, OwnerNodePointSnapshot)>,
    members: Option<super::shared_topology::OwnerGeometryMembersSnapshot>,
    node_order: Vec<NodeId>,
    tree_orientations: Vec<(super::owner_tree_map::OwnerTreeId, i64)>,
    cluster_policies: Vec<(ClusterArrangement, ClusterArrangement, f64)>,
    owner_cluster_policies: Vec<(super::owner_groups::OwnerGroupId, String, String, f64)>,
    cluster_vessel_sizes: Vec<Size>,
    group_bounds: Vec<(Option<Point>, Size)>,
    external_containers: Vec<TrialNodeGeometry>,
    external_container_children: TrialExternalMapGeometry,
    external_aggregate_children: TrialExternalMapGeometry,
    generations: [u64; 6],
    sized_edge_abductions_present: bool,
    pending_cluster_vessel_positions: BTreeMap<usize, Point>,
}

impl GeometryFingerprint {
    /// Diagnostic: the first field group that differs.
    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn difference(&self, other: &Self) -> Option<&'static str> {
        let nodes = self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|((a, ga), (b, gb))| a == b && ga.same_bits(gb));
        if !nodes {
            return Some("nodes");
        }
        if !self.same_owner_points(other) {
            return Some("owner_points");
        }
        let members = match (&self.members, &other.members) {
            (Some(a), Some(b)) => a.same_state(b),
            (None, None) => true,
            _ => false,
        };
        if !members {
            return Some("members");
        }
        if self.node_order != other.node_order {
            return Some("node_order");
        }
        if self.tree_orientations != other.tree_orientations {
            return Some("tree_orientations");
        }
        if !same_geometry_list(&self.external_containers, &other.external_containers) {
            return Some("external_containers");
        }
        if !self
            .external_container_children
            .same(&other.external_container_children)
        {
            return Some("external_container_children");
        }
        if !self
            .external_aggregate_children
            .same(&other.external_aggregate_children)
        {
            return Some("external_aggregate_children");
        }
        if self.generations != other.generations {
            return Some("generations");
        }
        if !self.same(other) {
            return Some("policies/bounds/pending");
        }
        None
    }

    pub(super) fn same(&self, other: &Self) -> bool {
        self.nodes.len() == other.nodes.len()
            && self
                .nodes
                .iter()
                .zip(&other.nodes)
                .all(|((a, ga), (b, gb))| a == b && ga.same_bits(gb))
            && self.same_owner_points(other)
            && match (&self.members, &other.members) {
                (Some(a), Some(b)) => a.same_state(b),
                (None, None) => true,
                _ => false,
            }
            && self.node_order == other.node_order
            && self.tree_orientations == other.tree_orientations
            && self.cluster_policies.len() == other.cluster_policies.len()
            && self
                .cluster_policies
                .iter()
                .zip(&other.cluster_policies)
                .all(|(a, b)| a.0 == b.0 && a.1 == b.1 && same_f64(a.2, b.2))
            && self.owner_cluster_policies.len() == other.owner_cluster_policies.len()
            && self
                .owner_cluster_policies
                .iter()
                .zip(&other.owner_cluster_policies)
                .all(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && same_f64(a.3, b.3))
            && self.cluster_vessel_sizes.len() == other.cluster_vessel_sizes.len()
            && self
                .cluster_vessel_sizes
                .iter()
                .zip(&other.cluster_vessel_sizes)
                .all(|(&a, &b)| same_size(a, b))
            && self.group_bounds.len() == other.group_bounds.len()
            && self
                .group_bounds
                .iter()
                .zip(&other.group_bounds)
                .all(|(&(pa, sa), &(pb, sb))| same_optional_point(pa, pb) && same_size(sa, sb))
            && same_geometry_list(&self.external_containers, &other.external_containers)
            && self
                .external_container_children
                .same(&other.external_container_children)
            && self
                .external_aggregate_children
                .same(&other.external_aggregate_children)
            && self.generations == other.generations
            && self.sized_edge_abductions_present == other.sized_edge_abductions_present
            && self.pending_cluster_vessel_positions.len()
                == other.pending_cluster_vessel_positions.len()
            && self
                .pending_cluster_vessel_positions
                .iter()
                .zip(&other.pending_cluster_vessel_positions)
                .all(|((ka, &a), (kb, &b))| ka == kb && same_point(a, b))
    }

    fn same_owner_points(&self, other: &Self) -> bool {
        self.owner_points.len() == other.owner_points.len()
            && self
                .owner_points
                .iter()
                .zip(&other.owner_points)
                .all(|((left, a), (right, b))| left == right && a.same_state(b))
    }
}

impl ArenaGraph {
    /// GeometryImage.Capture over the fields `trial_geometry_snapshot`
    /// captures. Read-only and uncharged, like the Go image.
    pub(super) fn geometry_fingerprint(&self) -> GeometryFingerprint {
        let mut fingerprint = GeometryFingerprint::default();
        fingerprint.capture(self, self.trial_geometry_node_ids().iter().copied());
        fingerprint
    }

    /// The node ids a geometry fingerprint covers.
    pub(super) fn geometry_fingerprint_ids(&self) -> Vec<NodeId> {
        self.trial_geometry_node_ids()
    }

    fn fingerprint_owner_cluster_policies(
        &self,
    ) -> Vec<(super::owner_groups::OwnerGroupId, String, String, f64)> {
        let mut owner_cluster_policies = Vec::new();
        if let Ok(map) = self.owner_graph_group_map(
            super::shared_topology::OwnerGraphId(0),
            super::owner_groups::OwnerGroupKind::Cluster,
        ) {
            let mut seen = BTreeSet::new();
            for group in self
                .owner_group_map_values(&map)
                .expect("geometry cluster map")
                .flatten()
            {
                if !seen.insert(group) {
                    continue;
                }
                let policy = self
                    .owner_cluster_policy(group)
                    .expect("geometry cluster policy");
                owner_cluster_policies.push((
                    group,
                    policy.arrangement,
                    policy.desired_arrangement,
                    policy.padding,
                ));
            }
        }
        owner_cluster_policies
    }

    fn fingerprint_tree_orientations(&self) -> Vec<(super::owner_tree_map::OwnerTreeId, i64)> {
        let receiver = super::shared_topology::OwnerGraphId(0);
        let mut tree_orientations = BTreeMap::new();
        if let Ok(map) = self.owner_graph_node_to_tree_map(receiver) {
            for key in map.live_keys() {
                if let Some(Some(tree)) = self
                    .owner_graph_node_to_tree_entry(receiver, key)
                    .expect("geometry NodeToTree entry")
                {
                    tree_orientations.insert(
                        tree,
                        self.owner_tree(tree)
                            .expect("geometry Tree allocation")
                            .fields()
                            .orientation,
                    );
                }
            }
        }
        tree_orientations.into_iter().collect()
    }

    fn fingerprint_group_bounds(&self) -> impl Iterator<Item = (Option<Point>, Size)> + '_ {
        use super::binpack_traversal::PackingNodeRef;
        (0..self.clusters.len())
            .map(PackingNodeRef::Cluster)
            .chain((0..self.sequences.len()).map(PackingNodeRef::Sequence))
            .map(|group| {
                let (point, size, _) = self.packing_bounds_geometry(group);
                (point, size)
            })
    }

    fn fingerprint_generations(&self) -> [u64; 6] {
        [
            self.sized_adjacent_overrides.generation(),
            self.sized_cluster_distance_boxes.generation(),
            self.sized_edge_abductions.generation(),
            self.sized_projected_obstructions.generation(),
            self.sized_projected_obstruction_sets.generation(),
            self.sized_collapsed_symmetry_neighbors.generation(),
        ]
    }
}

impl GeometryFingerprint {
    /// Refresh the image over the selected nodes, reusing the capture buffers.
    pub(super) fn capture(
        &mut self,
        graph: &ArenaGraph,
        selected: impl ExactSizeIterator<Item = NodeId> + Clone,
    ) {
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(GeometryFingerprint);
        self.owner_cluster_policies = graph.fingerprint_owner_cluster_policies();
        self.tree_orientations = graph.fingerprint_tree_orientations();
        self.group_bounds.clear();
        self.group_bounds.extend(graph.fingerprint_group_bounds());
        self.owner_points.clear();
        // Inline coordinates are already in the geometry slots. Retain
        // only bindings, including bindings to a nil TopLeft.
        if graph.has_bound_points() {
            self.owner_points
                .extend(selected.clone().filter_map(|node| {
                    graph
                        .owner_node_point(node)
                        .ok()
                        .map(|point| (node, point.snapshot()))
                }));
        }
        self.nodes.clear();
        self.nodes.extend(selected.map(|node| {
            (
                node,
                TrialNodeGeometry::capture(&graph.nodes[node.0 as usize]),
            )
        }));
        self.members = graph
            .geometry_members_snapshot(super::shared_topology::OwnerGraphId(0))
            .ok();
        self.node_order.clone_from(&graph.node_order);
        self.cluster_policies.clear();
        self.cluster_policies
            .extend(graph.clusters.iter().map(|cluster| {
                (
                    cluster.arrangement,
                    cluster.desired_arrangement,
                    cluster.padding,
                )
            }));
        self.cluster_vessel_sizes
            .clone_from(&graph.cluster_vessel_sizes);
        self.external_containers.clear();
        self.external_containers.extend(
            graph
                .transaction_external_containers
                .iter()
                .map(TrialNodeGeometry::capture),
        );
        self.external_container_children
            .capture(&graph.transaction_external_container_children);
        self.external_aggregate_children
            .capture(&graph.transaction_external_aggregate_children);
        self.generations = graph.fingerprint_generations();
        self.sized_edge_abductions_present = graph.sized_edge_abductions_present;
        self.pending_cluster_vessel_positions
            .clone_from(&graph.pending_cluster_vessel_positions);
    }
}

fn same_live_geometry_list(saved: &[TrialNodeGeometry], live: &[ArenaNode]) -> bool {
    saved.len() == live.len()
        && saved
            .iter()
            .zip(live)
            .all(|(saved, node)| saved.matches_node(node))
}
impl GeometryFingerprint {
    fn owner_points_match_live(
        &self,
        graph: &ArenaGraph,
        selected: impl Iterator<Item = NodeId>,
    ) -> bool {
        if !graph.has_bound_points() {
            return self.owner_points.is_empty();
        }
        let mut saved = self.owner_points.iter();
        let mut live = selected
            .filter_map(|node| graph.owner_node_point(node).ok().map(|point| (node, point)));
        live.all(|(node, point)| {
            saved
                .next()
                .is_some_and(|(id, snapshot)| *id == node && snapshot.same_state(&point.snapshot()))
        }) && saved.next().is_none()
    }

    /// `self.same(&graph.geometry_fingerprint())`, read in place: nothing is
    /// captured, and the comparison stops at the first difference. `same`
    /// is a pure conjunction, so the cheap scalar fields go first.
    pub(super) fn matches_live(&self, graph: &ArenaGraph) -> bool {
        self.matches_live_with(graph, graph.trial_geometry_node_ids().iter().copied())
    }

    /// `matches_live` with the node ids `geometry_fingerprint_ids` chose.
    pub(super) fn matches_live_with(
        &self,
        graph: &ArenaGraph,
        selected: impl ExactSizeIterator<Item = NodeId> + Clone,
    ) -> bool {
        self.generations == graph.fingerprint_generations()
            && self.sized_edge_abductions_present == graph.sized_edge_abductions_present
            && self.node_order == graph.node_order
            && self.cluster_vessel_sizes.len() == graph.cluster_vessel_sizes.len()
            && self
                .cluster_vessel_sizes
                .iter()
                .zip(&graph.cluster_vessel_sizes)
                .all(|(&a, &b)| same_size(a, b))
            && self.cluster_policies.len() == graph.clusters.len()
            && self
                .cluster_policies
                .iter()
                .zip(&graph.clusters)
                .all(|(a, cluster)| {
                    a.0 == cluster.arrangement
                        && a.1 == cluster.desired_arrangement
                        && same_f64(a.2, cluster.padding)
                })
            && self.pending_cluster_vessel_positions.len()
                == graph.pending_cluster_vessel_positions.len()
            && self
                .pending_cluster_vessel_positions
                .iter()
                .zip(&graph.pending_cluster_vessel_positions)
                .all(|((ka, &a), (kb, &b))| ka == kb && same_point(a, b))
            && self.nodes.len() == selected.len()
            && self
                .nodes
                .iter()
                .zip(selected.clone())
                .all(|((a, ga), node)| *a == node && ga.matches_node(&graph.nodes[node.0 as usize]))
            && same_live_geometry_list(
                &self.external_containers,
                &graph.transaction_external_containers,
            )
            && self
                .external_container_children
                .matches_live(&graph.transaction_external_container_children)
            && self
                .external_aggregate_children
                .matches_live(&graph.transaction_external_aggregate_children)
            && self.owner_points_match_live(graph, selected)
            && match (
                &self.members,
                graph
                    .geometry_members_snapshot(super::shared_topology::OwnerGraphId(0))
                    .ok(),
            ) {
                (Some(a), Some(b)) => a.same_state(&b),
                (None, None) => true,
                _ => false,
            }
            && self.group_bounds.len() == graph.clusters.len() + graph.sequences.len()
            && self
                .group_bounds
                .iter()
                .zip(graph.fingerprint_group_bounds())
                .all(|(&(pa, sa), (pb, sb))| same_optional_point(pa, pb) && same_size(sa, sb))
            && self.tree_orientations == graph.fingerprint_tree_orientations()
            && {
                let live = graph.fingerprint_owner_cluster_policies();
                self.owner_cluster_policies.len() == live.len()
                    && self
                        .owner_cluster_policies
                        .iter()
                        .zip(&live)
                        .all(|(a, b)| a.0 == b.0 && a.1 == b.1 && a.2 == b.2 && same_f64(a.3, b.3))
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_rollback_restores_saved_slots_at_live_keys() {
        let mut input = crate::Graph::default();
        input.add_node(crate::Node::new(
            "box",
            Size {
                width: 30.,
                height: 20.,
            },
        ));
        let graph = ArenaGraph::from_input(&input);
        let mut node = graph.nodes[0].clone();
        node.position = Some(Point { x: -0., y: 5. });
        let mut live = BTreeMap::from([
            (1, vec![node.clone()]),
            (2, Vec::new()),
            (3, vec![node.clone(), node.clone()]),
        ]);
        let mut saved = trial_external_map_geometry(&live);
        assert!(saved.matches_live(&live));

        live.remove(&1);
        live.insert(0, vec![node.clone()]);
        live.get_mut(&2).unwrap().push(node.clone());
        live.get_mut(&3).unwrap()[0].position = Some(Point { x: 0., y: 5. });
        live.get_mut(&3).unwrap()[1].rect.size.width = 10.;
        live.get_mut(&3).unwrap().push(node.clone());
        live.get_mut(&3).unwrap()[2].rect.size.width = 15.;
        assert!(!saved.matches_live(&live));

        restore_external_map_geometry::<true>(&mut live, &saved);
        assert!(!live.contains_key(&1));
        assert_eq!(live[&0].len(), 1);
        assert_eq!(live[&2].len(), 1);
        assert_eq!(
            live[&3][0].position.unwrap().x.to_bits(),
            (-0.0_f64).to_bits()
        );
        assert_eq!(live[&3][1].rect.size.width, 30.);
        assert_eq!(live[&3][2].rect.size.width, 15.);

        saved.capture(&live);
        assert!(saved.matches_live(&live));
        assert!(saved.same(&trial_external_map_geometry(&live)));
    }

    #[test]
    fn fingerprint_compares_bindings_only_for_selected_nodes() {
        let mut input = crate::Graph::default();
        for name in ["selected", "other"] {
            input.add_node(crate::Node::new(
                name,
                Size {
                    width: 30.,
                    height: 20.,
                },
            ));
        }
        let mut graph = ArenaGraph::from_input(&input);
        let selected = [NodeId(0)].into_iter();
        let mut fingerprint = GeometryFingerprint::default();
        fingerprint.capture(&graph, selected.clone());

        let nil = graph.allocate_owner_node_point(None);
        graph.bind_owner_node_point(NodeId(1), nil.clone()).unwrap();
        assert!(fingerprint.matches_live_with(&graph, selected.clone()));
        graph.bind_owner_node_point(NodeId(0), nil).unwrap();
        assert!(!fingerprint.matches_live_with(&graph, selected.clone()));

        fingerprint.capture(&graph, selected.clone());
        assert!(fingerprint.matches_live_with(&graph, selected.clone()));
        graph.release_materialized_owner_node_point(NodeId(0));
        assert!(!fingerprint.matches_live_with(&graph, selected));
    }

    #[test]
    fn tracked_rollback_restores_shared_points_and_external_translation() {
        let mut input = crate::Graph::default();
        let size = Size {
            width: 30.,
            height: 20.,
        };
        for name in ["first", "alias", "untouched"] {
            input.add_node(crate::Node::new(name, size));
        }
        let mut graph = ArenaGraph::from_input(&input);
        let first = NodeId(0);
        let alias = NodeId(1);
        let untouched = NodeId(2);
        let origin = Point { x: -0.0, y: 5. };
        graph.set_position(first, origin);
        graph.set_position(alias, origin);
        let external = graph.nodes[first.0 as usize].clone();
        graph.transaction_external_containers.push(external.clone());
        graph
            .transaction_external_container_children
            .insert(42, vec![external.clone()]);
        graph
            .transaction_external_aggregate_children
            .insert(43, vec![external]);
        let shared = graph.allocate_owner_node_point(Some(origin));
        graph.bind_owner_node_point(first, shared.clone()).unwrap();
        graph.bind_owner_node_point(alias, shared.clone()).unwrap();
        graph.node_order.reverse();
        graph.synchronize_original_owner_graph_view();
        let before = graph.geometry_fingerprint();
        let checkpoint = graph.trial_geometry_rollback_snapshot();
        let checked = super::super::gap_guard::with_background_work(|work| {
            let mut captured = None;
            graph.capture_trial_geometry_with_guard(work.guard, &mut captured)?;
            Ok(captured.unwrap())
        });
        assert_eq!(checked.nodes[0].0, untouched);

        for (snapshot, x) in [(&checkpoint, 10.), (&*checked, 80.)] {
            graph.begin_trial_geometry_writes();
            graph.translate_node_with_children(first, Point { x, y: 0. });
            graph.set_position(untouched, Point { x, y: 4. });
            assert_eq!(graph.position(alias), Some(Point { x, y: 5. }));
            assert_eq!(
                graph.transaction_external_containers[0].position,
                graph.position(alias)
            );
            graph.restore_trial_geometry_snapshot_ref(snapshot);
            assert!(before.same(&graph.geometry_fingerprint()));
            assert!(
                graph
                    .owner_node_point(alias)
                    .unwrap()
                    .same_allocation(&shared)
            );
        }
    }
}
