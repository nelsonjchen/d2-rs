// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recognition and assignment of components to layered hierarchy layout.
//!
//! Eligibility, source/sink flow, density, degree, and rank-quality predicates
//! conservatively decide whether a component leaves general placement.

use super::hierarchy_network_simplex::{HierarchyDag, HierarchyRank, rank_hierarchy_dag_with};
use super::*;
use std::cell::Cell;

/// hierarchy/discovery.go maxAutomaticWorkflowNodes and maxAutomaticWorkflowEdges.
const MAX_AUTOMATIC_WORKFLOW_NODES: usize = 128;
const MAX_AUTOMATIC_WORKFLOW_EDGES: usize = 256;
const MIN_PORT_CLEARANCE: f64 = 20.0;

thread_local! {
    /// The pipeline's `hierarchy.Discovery`: (SkipDirectedSplitJoins,
    /// UsedDirectedSplitJoin) for the layout attempt running on this thread.
    static DIRECTED_SPLIT_JOINS: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}
thread_local! {
    /// engine.LayoutOptions for this thread: LatestHierarchyRanks,
    /// ReorderLayers (`ReorderHierarchyLayers || LatestHierarchyRanks`),
    /// and SweepFromBottom (`ReorderHierarchyLayers` only).
    static FLEXIBLE_RANKS: Cell<(bool, bool, bool)> = const { Cell::new((false, false, false)) };
}

pub(super) fn set_flexible_ranks(latest: bool, reorder_hierarchy_layers: bool) {
    FLEXIBLE_RANKS.with(|state| {
        state.set((
            latest,
            reorder_hierarchy_layers || latest,
            reorder_hierarchy_layers,
        ))
    });
}

pub(super) fn flexible_latest() -> bool {
    FLEXIBLE_RANKS.with(|state| state.get().0)
}

pub(super) fn flexible_reorder_layers() -> bool {
    FLEXIBLE_RANKS.with(|state| state.get().1)
}

pub(super) fn flexible_sweep_from_bottom() -> bool {
    FLEXIBLE_RANKS.with(|state| state.get().2)
}

/// engine.runLayout sets `SkipDirectedSplitJoins` from the attempt options.
pub(super) fn set_skip_directed_split_joins(skip: bool) {
    DIRECTED_SPLIT_JOINS.with(|state| state.set((skip, false)));
}

/// `Discovery.UsedDirectedSplitJoin` after the attempt's PreprocessHierarchies.
pub(super) fn used_directed_split_join() -> bool {
    DIRECTED_SPLIT_JOINS.with(|state| state.get().1)
}

impl ArenaGraph {
    /// Recover TALA's `hierarchicalNodes` predicate.  Assignment builds its
    /// temporary graph from *all* direct children, then rejects a component
    /// containing even one node absent from this set; do not silently drop
    /// ineligible siblings here.
    fn is_hierarchy_simple_node(&self, node: NodeId) -> bool {
        // hierarchy/eligibility.go isSimpleCandidate also rejects retained
        // `Graph.Trees` sentinels: their branching trees are placed by
        // trees.Place after ordinary placement, never by hierarchy placement.
        if self.is_tree_sentinel(node) {
            return false;
        }
        // isSimpleCandidate also rejects Graph.IsSequenceVessel: AddSequences
        // runs before hierarchy assignment, so a container holding a step
        // sequence has the vessel as its child and is never eligible.
        if self.is_active_sequence_vessel(node) {
            return false;
        }
        let node = &self.nodes[node.0 as usize];
        !node.is_container
            && !self.tree_routing_nodes.contains_key(&node.input_id)
            && node.cluster.is_none()
            && node.sequence.is_none()
            && node.hierarchy.is_none()
    }

    /// layoutgraph/structure_api.go IsSequenceVessel: the node is the vessel
    /// of an active Graph.Sequences entry (not one of its steps).
    fn is_active_sequence_vessel(&self, node: NodeId) -> bool {
        let tala_id = self.nodes[node.0 as usize].tala_id;
        self.sequences
            .iter()
            .any(|sequence| sequence.vessel_tala_id == tala_id && self.sequence_is_active(sequence))
    }

    fn has_hierarchy_container_shape(&self, node: NodeId) -> bool {
        matches!(
            self.nodes[node.0 as usize].shape,
            ShapeKind::Rectangle
                | ShapeKind::Step
                | ShapeKind::Queue
                | ShapeKind::Square
                | ShapeKind::Package
                | ShapeKind::StoredData
        )
    }

    /// hierarchy/eligibility.go `isEligibleContainer` (v0.10.0). A container
    /// is eligible only when no descendant, at any depth, is fixed, part of a
    /// tree, sequence or cluster, or connected to another descendant of the
    /// container (or the container itself). Assignment then descends into an
    /// ineligible container and considers its children as a separate
    /// prospective hierarchy scope.
    pub(super) fn is_hierarchical_container(&self, node: NodeId) -> bool {
        if !self.nodes[node.0 as usize].is_container || !self.has_hierarchy_container_shape(node) {
            return false;
        }
        // Candidates skips NodeToTree members and tree sentinels before
        // considering a container. A container whose descendant retains a
        // branching tree (for example `c: {a -> b; a -> d}`) therefore stays
        // out of the parent hierarchy, so the ordinary placeNodes recursion
        // reaches trees.Place for that child.
        if self.tree_routing_nodes.contains_key(&node) || self.is_tree_sentinel(node) {
            return false;
        }
        let descendants = self.descendants(node).into_iter().collect::<BTreeSet<_>>();
        for &child in &descendants {
            let value = &self.nodes[child.0 as usize];
            if value.fixed_top_left.is_some()
                || self.tree_routing_nodes.contains_key(&child)
                || self.is_tree_sentinel(child)
                || value.sequence.is_some()
            {
                return false;
            }
            if !value.is_container && !self.is_hierarchy_simple_node(child) {
                return false;
            }
            if value.edges.read().iter().any(|edge_id| {
                let edge = &self.edge_records[edge_id.0 as usize];
                // isHierarchyStructuralEdge ignores self-loops: they reserve
                // routing space but do not connect hierarchy ranks.
                if edge.from == edge.to {
                    return false;
                }
                let adjacent = if edge.from == child {
                    edge.to
                } else {
                    edge.from
                };
                // Node.IsDescendantOf includes the container itself.
                adjacent == node || descendants.contains(&adjacent)
            }) {
                return false;
            }
        }
        true
    }

    fn is_hierarchy_candidate_node(&self, node: NodeId) -> bool {
        self.is_hierarchy_simple_node(node) || self.is_hierarchical_container(node)
    }

    /// Enumerate only automatic hierarchy candidates that TALA's
    /// `AssignNodeHierarchy` could publish.  This is intentionally read-only
    /// until the full `PlaceHierarchies` transaction owns copyback: publishing
    /// membership without its placement would make downstream ordinary layout
    /// skip the nodes.
    pub(super) fn automatic_hierarchy_candidates(&self) -> Vec<(Vec<NodeId>, HierarchyRank)> {
        if self.nodes.iter().any(|node| node.fixed_top_left.is_some()) {
            return Vec::new();
        }
        let mut result = Vec::new();
        self.collect_automatic_hierarchy_candidates(None, &mut result);
        result
    }

    fn collect_automatic_hierarchy_candidates(
        &self,
        scope: Option<NodeId>,
        result: &mut Vec<(Vec<NodeId>, HierarchyRank)>,
    ) {
        let children = self.container_node_order(scope);
        let candidates = children
            .iter()
            .copied()
            .filter(|child| self.is_hierarchy_candidate_node(*child))
            .collect::<BTreeSet<_>>();
        // This mirrors the recovered recursion boundary: an eligible
        // container becomes an atomic prospective hierarchy member; only an
        // ineligible container is recursively inspected.
        for child in &children {
            if self.nodes[child.0 as usize].is_container && !candidates.contains(child) {
                self.collect_automatic_hierarchy_candidates(Some(*child), result);
            }
        }

        let scope_edges = self.hierarchy_scope_edges(scope);
        if crate::internal::trace_env_enabled("TALA_TRACE_HIERARCHY_ASSIGNMENT") {
            eprintln!(
                "HIER_ASSIGN_RUST scope={:?} children={:?} candidates={:?} edges={:?}",
                scope.map(|node| self.nodes[node.0 as usize].tala_id),
                children
                    .iter()
                    .map(|node| self.nodes[node.0 as usize].tala_id)
                    .collect::<Vec<_>>(),
                candidates
                    .iter()
                    .map(|node| self.nodes[node.0 as usize].tala_id)
                    .collect::<Vec<_>>(),
                scope_edges
                    .iter()
                    .map(|(from, to, directed)| (
                        self.nodes[from.0 as usize].tala_id,
                        self.nodes[to.0 as usize].tala_id,
                        *directed
                    ))
                    .collect::<Vec<_>>()
            );
        }
        for component in self.hierarchy_components(&children, &scope_edges) {
            if component.iter().all(|node| candidates.contains(node))
                && let Some(rank) = self.rank_hierarchy_component(&component, &scope_edges, false)
            {
                result.push((component, rank));
            }
        }
    }

    pub(super) fn hierarchy_scope_edges(
        &self,
        scope: Option<NodeId>,
    ) -> Vec<(NodeId, NodeId, bool)> {
        self.member_edges()
            .filter_map(|edge| {
                let from = self.direct_child_in_hierarchy_scope(edge.from, scope)?;
                let to = self.direct_child_in_hierarchy_scope(edge.to, scope)?;
                // makeSimpleDAG, isSource/isSink and countEdgeDirection read a
                // directed edge through DirectedEndpoints, which points a
                // source-arrow-only edge To -> From (layoutgraph/edge.go).
                // The adapter canonicalizes only `<-`; an undirected `--`
                // with an explicit source arrowhead still reaches here.
                let (from, to) = if edge.source_arrow && !edge.target_arrow {
                    (to, from)
                } else {
                    (from, to)
                };
                (from != to).then_some((from, to, edge.source_arrow != edge.target_arrow))
            })
            .collect()
    }

    pub(super) fn hierarchy_components(
        &self,
        children: &[NodeId],
        scope_edges: &[(NodeId, NodeId, bool)],
    ) -> Vec<Vec<NodeId>> {
        // SplitSubgraphs walks each node's endpoint-local edge slice. The
        // slice is rebuilt by tree extraction and can differ from the global
        // Graph.Edges order, so using the latter changes component BFS order
        // (and consequently hierarchy placement shuffles). Reconstruct the
        // same adjacency order from the live node edge slices, with a small
        // fallback for projected/test edges that have no arena endpoint.
        let allowed = scope_edges
            .iter()
            .map(|(from, to, _)| {
                if from <= to {
                    (*from, *to)
                } else {
                    (*to, *from)
                }
            })
            .collect::<BTreeSet<_>>();
        let child_set = children.iter().copied().collect::<BTreeSet<_>>();
        let direct_child = |mut node: NodeId| {
            loop {
                node = self.numerical_aggregate_node(node);
                if child_set.contains(&node) {
                    return Some(node);
                }
                node = self.active_node_container(node)?;
            }
        };
        let mut adjacent = children
            .iter()
            .copied()
            .map(|node| (node, Vec::new()))
            .collect::<BTreeMap<_, _>>();
        let mut ordered_edge_ids = self
            .edge_order
            .read()
            .iter()
            .copied()
            .filter(|edge_id| {
                let edge = &self.edge_records[edge_id.0 as usize];
                !self.tree_routing_nodes.contains_key(&edge.from)
                    && !self.tree_routing_nodes.contains_key(&edge.to)
            })
            .collect::<Vec<_>>();
        let mut seen_edges = ordered_edge_ids.iter().copied().collect::<BTreeSet<_>>();
        for node in self.tree_nodes_in_extraction_order() {
            let edge_id = self.tree_routing_nodes[&node].sentinel_edge;
            if seen_edges.insert(edge_id) {
                ordered_edge_ids.push(edge_id);
            }
        }
        for edge_id in self.edge_order.read().iter().copied() {
            if seen_edges.insert(edge_id) {
                ordered_edge_ids.push(edge_id);
            }
        }
        // layoutgraph.abductEdges reconnects a descendant endpoint to its
        // direct-scope ancestor. reconnect appends to that ancestor's Edges;
        // its existing incidences stay ahead of every promoted endpoint even
        // when the promoted edge precedes them in Graph.Edges.
        let mut promoted_incidents = Vec::new();
        for edge_id in ordered_edge_ids {
            let edge = &self.edge_records[edge_id.0 as usize];
            let Some(from) = direct_child(edge.from) else {
                continue;
            };
            let Some(to) = direct_child(edge.to) else {
                continue;
            };
            if !child_set.contains(&from) || !child_set.contains(&to) || from == to {
                continue;
            }
            let key = if from <= to { (from, to) } else { (to, from) };
            if allowed.contains(&key) {
                if self.numerical_aggregate_node(edge.from) == from {
                    adjacent.get_mut(&from).unwrap().push(to);
                } else {
                    promoted_incidents.push((from, to));
                }
                if self.numerical_aggregate_node(edge.to) == to {
                    adjacent.get_mut(&to).unwrap().push(from);
                } else {
                    promoted_incidents.push((to, from));
                }
            }
        }
        for (node, neighbor) in promoted_incidents {
            adjacent.get_mut(&node).unwrap().push(neighbor);
        }
        let mut unseen = children.iter().copied().collect::<BTreeSet<_>>();
        let mut components = Vec::new();
        while let Some(first) = children.iter().copied().find(|node| unseen.contains(node)) {
            let mut queue = VecDeque::from([first]);
            let mut component = Vec::new();
            unseen.remove(&first);
            while let Some(node) = queue.pop_front() {
                component.push(node);
                for neighbor in &adjacent[&node] {
                    if unseen.remove(neighbor) {
                        queue.push_back(*neighbor);
                    }
                }
            }
            components.push(component);
        }
        components
    }

    /// The TALA source/sink predicates over one temporary hierarchy graph.
    fn hierarchy_has_source_and_sink(
        &self,
        component: &[NodeId],
        edges: &[(NodeId, NodeId, bool)],
    ) -> bool {
        // hierarchy.assign abducts edges before descending into a child
        // scope (layoutgraph/layout.go). Cross-scope incidences have already
        // been reconnected to ancestors, so isSource/isSink see only this
        // scope's structural edges, not the arena's retained endpoints.
        let mut has_source = false;
        let mut has_sink = false;
        for &node in component {
            let incident = || {
                edges
                    .iter()
                    .filter(|(from, to, _)| *from == node || *to == node)
            };
            let is_source = incident().all(|(from, _, directed)| *directed && *from == node);
            let is_sink = incident().all(|(_, to, directed)| *directed && *to == node);
            if is_source {
                has_source = true;
            } else if is_sink {
                has_sink = true;
            }
        }
        has_source && has_sink
    }

    /// Build the recovered DAG and run the recovered network simplex. This is
    /// intentionally an internal candidate until `PlaceHierarchies` lands;
    /// publishing membership early would make downstream placement skip these
    /// nodes without giving them TALA's level layout.
    pub(super) fn rank_hierarchy_component(
        &self,
        component: &[NodeId],
        scope_edges: &[(NodeId, NodeId, bool)],
        force: bool,
    ) -> Option<HierarchyRank> {
        if component.len() <= 1
            || (!force && !self.hierarchy_has_source_and_sink(component, scope_edges))
        {
            return None;
        }
        // Go's buildHierarchy deliberately leaves an all-SQL-table component
        // on the ordinary placement path. Tables create routing dummy nodes
        // for their columns; assigning a layered hierarchy here changes the
        // table-column crossing optimization and can move an otherwise
        // identical graph to a different local minimum. Explicit
        // `forceHierarchy` still bypasses this automatic-only guard.
        if !force
            && component
                .iter()
                .all(|node| self.nodes[node.0 as usize].shape == ShapeKind::SqlTable)
        {
            return None;
        }
        let members = component.iter().copied().collect::<BTreeSet<_>>();
        let edges = scope_edges
            .iter()
            .copied()
            .filter(|(from, to, _)| members.contains(from) && members.contains(to))
            .collect::<Vec<_>>();
        let mut tie_keys = component
            .iter()
            .copied()
            .map(|node| (node, self.nodes[node.0 as usize].tala_id))
            .collect::<BTreeMap<_, _>>();
        for degree_only in [false, true] {
            let (dag, boundary_tie) = HierarchyDag::from_scope_with_ties(
                component.to_vec(),
                &edges,
                tie_keys,
                degree_only,
            )?;
            let rank = rank_hierarchy_dag_with(&dag, flexible_latest())?;
            let valid = force || self.hierarchy_is_valid(component, &edges, &rank);
            if crate::internal::trace_env_enabled("TALA_TRACE_HIERARCHY_ASSIGNMENT") {
                eprintln!(
                    "HIER_RANK_RUST component={:?} level_count={} levels={:?} edges={:?} valid={}",
                    component
                        .iter()
                        .map(|node| self.nodes[node.0 as usize].tala_id)
                        .collect::<Vec<_>>(),
                    rank.level_count,
                    rank.level
                        .iter()
                        .map(|(node, level)| (self.nodes[node.0 as usize].tala_id, *level))
                        .collect::<Vec<_>>(),
                    edges
                        .iter()
                        .map(|(from, to, directed)| (
                            self.nodes[from.0 as usize].tala_id,
                            self.nodes[to.0 as usize].tala_id,
                            *directed
                        ))
                        .collect::<Vec<_>>(),
                    valid
                );
            }
            if valid {
                return Some(rank);
            }
            // Entry-aware ranks can make an automatic hierarchy too tall.
            // Go retries without boundary flow only after encountering a tie.
            if !boundary_tie {
                break;
            }
            tie_keys = dag.tie_keys;
        }
        None
    }

    /// Recovered `Hierarchy.isValid`, evaluated against the original arena's
    /// descendant ownership and the temporary children's-edge projection.
    fn hierarchy_is_valid(
        &self,
        component: &[NodeId],
        edges: &[(NodeId, NodeId, bool)],
        rank: &HierarchyRank,
    ) -> bool {
        if rank.level_count < 3 {
            return false;
        }
        let mut nodes = component.iter().copied().collect::<BTreeSet<_>>();
        for &node in component {
            nodes.extend(self.descendants(node));
        }
        let aspect = nodes.len() as f64 / (rank.level_count * rank.level_count) as f64;
        let forward = edges
            .iter()
            .filter(|(from, to, directed)| *directed && rank.level[to] > rank.level[from])
            .count();
        let back_or_neutral = edges.len() - forward;
        let all_edges_forward = back_or_neutral == 0;
        let mut incoming = BTreeSet::new();
        let mut outgoing = BTreeSet::new();
        for &(from, to, directed) in edges {
            if directed {
                outgoing.insert(from);
                incoming.insert(to);
            }
        }
        let source_count = component
            .iter()
            .filter(|node| !incoming.contains(node))
            .count();
        let sink_count = component
            .iter()
            .filter(|node| !outgoing.contains(node))
            .count();
        // The workflow exception is about parallel top-level blocks. Nested
        // descendants contribute to the aspect-ratio and size checks above,
        // but cannot turn a one-node-per-rank chain into a branched workflow.
        let too_tall = aspect < 0.5;
        let mut branched_workflow = component.len() > rank.level_count
            && source_count == 1
            && sink_count == 1
            && all_edges_forward
            && nodes.len() <= MAX_AUTOMATIC_WORKFLOW_NODES
            && edges.len() <= MAX_AUTOMATIC_WORKFLOW_EDGES;
        if too_tall && branched_workflow && !self.minimum_workflow_extent_fits(component, rank) {
            branched_workflow = false;
        }
        if aspect > 2.0 || (too_tall && !branched_workflow) {
            return false;
        }
        if !branched_workflow && (forward as f64) < 1.5 * back_or_neutral as f64 {
            return false;
        }
        let max_edges = (2.0 * (nodes.len() as f64).sqrt().ceil()) as usize;
        let scope = self.active_node_container(component[0]);
        // Go counts structural incidences after scope projection, then subtracts
        // the redirected ends. The arena keeps the original endpoints, so only
        // a direct end of an edge between distinct scope members counts. An
        // eligible container's descendants have no structural internal edges.
        if component.iter().any(|&node| {
            self.nodes[node.0 as usize]
                .edges
                .read()
                .iter()
                .filter(|id| {
                    let edge = &self.edge_records[id.0 as usize];
                    if edge.from == edge.to {
                        return false;
                    }
                    let other = if edge.from == node {
                        edge.to
                    } else {
                        edge.from
                    };
                    self.direct_child_in_hierarchy_scope(other, scope)
                        .is_some_and(|other| other != node)
                })
                .nth(max_edges)
                .is_some()
        }) {
            return false;
        }
        if !self.hierarchy_is_1_n_1(component, edges, rank) {
            return true;
        }
        // hierarchy/discovery.go (v0.10.0): a cluster can rotate a split and
        // rejoin onto a different axis. When the author specifies a direction
        // in this scope, preserve the flow of its directed branches. Ordinary,
        // unconstrained diamonds stay flexible.
        let explicit_direction = !self.container_direction_is_unset(component[0]);
        let (skip, _) = DIRECTED_SPLIT_JOINS.with(Cell::get);
        if skip
            || !explicit_direction
            || !branched_workflow
            || !self.minimum_workflow_extent_fits(component, rank)
        {
            return false;
        }
        DIRECTED_SPLIT_JOINS.with(|state| state.set((skip, true)));
        true
    }

    /// minimumWorkflowExtentFits: screen the current rank dimensions with the
    /// minimum placement gaps (hierarchy siblingSpacing 60, crossingSpacing 50
    /// and MinPortClearance 20) against limits.MaxGraphSize.
    fn minimum_workflow_extent_fits(&self, component: &[NodeId], rank: &HierarchyRank) -> bool {
        const SIBLING_SPACING: f64 = 60.0;
        const CROSSING_SPACING: f64 = 50.0;
        const MAX_GRAPH_SIZE: f64 = 30_000.0;
        // hierarchy.IsHorizontal(g.Nodes).
        let horizontal = component.first().is_some_and(|first| {
            matches!(
                self.directions.get(&self.nodes[first.0 as usize].container),
                Some(crate::Direction::Left | crate::Direction::Right)
            )
        }) || component
            .iter()
            .any(|node| self.nodes[node.0 as usize].shape == ShapeKind::SqlTable);
        let mut level_size = vec![0.0_f64; rank.level_count];
        let mut level_breadth = vec![0.0_f64; rank.level_count];
        for (&node, &level) in &rank.level {
            let size = self.nodes[node.0 as usize].rect.size;
            let (extent, breadth) = if horizontal {
                (size.width, size.height)
            } else {
                (size.height, size.width)
            };
            level_size[level] = routing::channel_solver::maximum(level_size[level], extent);
            level_breadth[level] += breadth.ceil() + SIBLING_SPACING;
            if level_breadth[level] - SIBLING_SPACING > MAX_GRAPH_SIZE {
                return false;
            }
        }
        let mut extent =
            (rank.level_count as f64 - 1.0) * (CROSSING_SPACING + 2.0 * MIN_PORT_CLEARANCE);
        for size in level_size {
            extent += size.ceil();
        }
        extent <= MAX_GRAPH_SIZE
    }

    fn hierarchy_is_1_n_1(
        &self,
        component: &[NodeId],
        edges: &[(NodeId, NodeId, bool)],
        rank: &HierarchyRank,
    ) -> bool {
        if rank.level_count != 3 {
            return false;
        }
        let levels = (0..3)
            .map(|level| {
                component
                    .iter()
                    .copied()
                    .filter(|node| rank.level[node] == level)
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        if levels[0].len() != 1 || levels[2].len() != 1 {
            return false;
        }

        // hierarchy/discovery.go:is1N1: a terminal represents a single real
        // endpoint on every branch. An abducted edge contributes its original
        // descendant endpoint; an edge attached directly to the container
        // contributes the container itself and counts alongside redirected ones.
        let scope = self.nodes[component[0].0 as usize].container;
        for terminal in [levels[0][0], levels[2][0]] {
            let mut first = None;
            for edge in self.member_edges() {
                let Some(from) = self.direct_child_in_hierarchy_scope(edge.from, scope) else {
                    continue;
                };
                let Some(to) = self.direct_child_in_hierarchy_scope(edge.to, scope) else {
                    continue;
                };
                if from == to {
                    continue;
                }
                let endpoint = if from == terminal {
                    edge.from
                } else if to == terminal {
                    edge.to
                } else {
                    continue;
                };
                if first.is_some_and(|first| first != endpoint) {
                    return false;
                }
                first = Some(endpoint);
            }
        }
        let source = levels[0][0];
        levels[1].iter().all(|middle| {
            let above = edges.iter().any(|(from, to, _)| {
                (*from == *middle && rank.level[to] == 0)
                    || (*to == *middle && rank.level[from] == 0)
            });
            let below = edges.iter().any(|(from, to, _)| {
                (*from == *middle && rank.level[to] == 2)
                    || (*to == *middle && rank.level[from] == 2)
            });
            above && below
        }) && edges
            .iter()
            .filter(|(from, to, _)| *from == source || *to == source)
            .all(|(from, to, _)| {
                let adjacent = if *from == source { *to } else { *from };
                rank.level[&adjacent] == 1
            })
    }

    fn direct_child_in_hierarchy_scope(
        &self,
        mut node: NodeId,
        scope: Option<NodeId>,
    ) -> Option<NodeId> {
        // Containers uses the numerical carrier of a live sequence/cluster,
        // while AddSequences reconnects canonical edges to its allocated
        // vessel. Keep both views in the same identity space for Assign's
        // AbductEdges/SplitSubgraphs projection (hierarchy/discovery.go).
        node = self.numerical_aggregate_node(node);
        match scope {
            None => {
                while let Some(parent) = self.active_node_container(node) {
                    node = self.numerical_aggregate_node(parent);
                }
                Some(node)
            }
            Some(scope) => loop {
                let parent = self.active_node_container(node)?;
                if parent == scope {
                    return Some(node);
                }
                node = self.numerical_aggregate_node(parent);
            },
        }
    }

    /// Materialize the explicit half of recovered `AssignNodeHierarchy`.
    ///
    /// D2's `shape: hierarchy` does not change the rendered shape. The adapter
    /// sets `Graph.IsRootHierarchy` or `Node.ForceHierarchy`; TALA then assigns
    /// one hierarchy object per connected component of the forced scope and
    /// publishes that same pointer to every descendant of a component node.
    ///
    /// Automatic `Hierarchy.isValid` selection is deliberately separate: it
    /// requires the recovered DAG/network-simplex levels and must not be
    /// approximated with container-count or fixture-shape predicates.
    pub(super) fn assign_forced_hierarchies(&mut self) {
        self.clear_hierarchy_memberships();

        let mut scopes = Vec::new();
        if self.root_hierarchy {
            scopes.push(None);
        }
        scopes.extend(
            self.nodes
                .iter()
                .filter(|node| node.force_hierarchy)
                .map(|node| Some(node.input_id)),
        );

        let mut next_hierarchy = 0usize;
        for scope in scopes {
            let children = self.container_node_order(scope);
            if children.len() <= 1 {
                continue;
            }
            let scope_edges = self.hierarchy_scope_edges(scope);
            for component in self.hierarchy_components(&children, &scope_edges) {
                if component.len() <= 1 {
                    continue;
                }

                // `buildHierarchy(..., force=true)` still constructs the
                // simple DAG and runs network simplex; force only bypasses
                // the source/sink and `isValid` rejection gates.
                let Some(rank) = self.rank_hierarchy_component(&component, &scope_edges, true)
                else {
                    continue;
                };

                let hierarchy_id = next_hierarchy;
                next_hierarchy += 1;
                for node in component {
                    if self.nodes[node.0 as usize].hierarchy.is_none() {
                        self.assign_hierarchy_member(
                            node,
                            hierarchy_id,
                            scope,
                            rank.level[&node],
                            rank.level_count,
                        );
                    }
                    for descendant in self.descendants(node) {
                        if self.nodes[descendant.0 as usize].hierarchy.is_none() {
                            self.assign_hierarchy_member(
                                descendant,
                                hierarchy_id,
                                scope,
                                rank.level[&node],
                                rank.level_count,
                            );
                        }
                    }
                }
            }
        }
    }

    /// Materialize the non-forced half of recovered `AssignNodeHierarchy`.
    ///
    /// The recursive scope walk deliberately mirrors candidate discovery:
    /// an atomic eligible container is one member of its parent's hierarchy;
    /// only a non-atomic container opens a nested assignment scope.  This is
    /// important because assigning both levels would let an outer hierarchy
    /// steal descendants which TALA keeps owned by the inner transaction.
    pub(super) fn assign_automatic_hierarchies(&mut self) {
        let _ = self.assign_automatic_hierarchies_traced();
    }

    pub(super) fn assign_automatic_hierarchies_traced(&mut self) -> Vec<HierarchyAssignmentTrace> {
        // Discovery.Assign clears UsedDirectedSplitJoin before every run.
        DIRECTED_SPLIT_JOINS.with(|state| state.set((state.get().0, false)));
        if self.nodes.iter().any(|node| node.fixed_top_left.is_some()) {
            return Vec::new();
        }
        let mut next_hierarchy = self
            .nodes
            .iter()
            .filter_map(|node| node.hierarchy.clone().map(|membership| membership.id + 1))
            .max()
            .unwrap_or(0);
        let mut traces = Vec::new();
        self.assign_automatic_hierarchies_in_scope(None, &mut next_hierarchy, &mut traces);
        traces
    }

    fn assign_automatic_hierarchies_in_scope(
        &mut self,
        scope: Option<NodeId>,
        next_hierarchy: &mut usize,
        traces: &mut Vec<HierarchyAssignmentTrace>,
    ) {
        let children = self.container_node_order(scope);
        let candidates = children
            .iter()
            .copied()
            .filter(|child| self.is_hierarchy_candidate_node(*child))
            .collect::<BTreeSet<_>>();

        // Descend before materializing this scope, as the recovered source
        // does. An accepted atomic container has no nested assignment pass.
        for child in &children {
            if self.nodes[child.0 as usize].is_container && !candidates.contains(child) {
                self.assign_automatic_hierarchies_in_scope(Some(*child), next_hierarchy, traces);
            }
        }

        let scope_edges = self.hierarchy_scope_edges(scope);
        for component in self.hierarchy_components(&children, &scope_edges) {
            let eligible = component.iter().all(|node| candidates.contains(node));
            let rank_attempted = eligible
                && component.len() > 1
                && self.hierarchy_has_source_and_sink(&component, &scope_edges);
            if !eligible {
                traces.push(HierarchyAssignmentTrace {
                    scope,
                    component,
                    candidate_nodes: candidates.iter().copied().collect(),
                    eligible,
                    rank_attempted,
                    accepted: false,
                    rng_draws_before: 0,
                    rng_draws_after: 0,
                });
                continue;
            }
            let rank = self.rank_hierarchy_component(&component, &scope_edges, false);
            if crate::internal::trace_env_enabled("TALA_TRACE_HIERARCHY_ASSIGNMENT") {
                eprintln!(
                    "HIER_COMPONENT_RUST scope={:?} component={:?} eligible={} rank={:?}",
                    scope.map(|node| self.nodes[node.0 as usize].tala_id),
                    component
                        .iter()
                        .map(|node| self.nodes[node.0 as usize].tala_id)
                        .collect::<Vec<_>>(),
                    eligible,
                    rank.as_ref().map(|rank| (
                        rank.level_count,
                        rank.level
                            .iter()
                            .map(|(node, level)| (self.nodes[node.0 as usize].tala_id, *level))
                            .collect::<Vec<_>>()
                    )),
                );
            }
            let Some(rank) = rank else {
                traces.push(HierarchyAssignmentTrace {
                    scope,
                    component,
                    candidate_nodes: candidates.iter().copied().collect(),
                    eligible,
                    rank_attempted,
                    accepted: false,
                    rng_draws_before: 0,
                    rng_draws_after: 0,
                });
                continue;
            };
            traces.push(HierarchyAssignmentTrace {
                scope,
                component: component.clone(),
                candidate_nodes: candidates.iter().copied().collect(),
                eligible,
                rank_attempted,
                accepted: true,
                rng_draws_before: 0,
                rng_draws_after: 0,
            });
            let hierarchy_id = *next_hierarchy;
            *next_hierarchy += 1;
            for node in component {
                if self.nodes[node.0 as usize].hierarchy.is_none() {
                    self.assign_hierarchy_member(
                        node,
                        hierarchy_id,
                        scope,
                        rank.level[&node],
                        rank.level_count,
                    );
                }
                for descendant in self.descendants(node) {
                    if self.nodes[descendant.0 as usize].hierarchy.is_none() {
                        self.assign_hierarchy_member(
                            descendant,
                            hierarchy_id,
                            scope,
                            rank.level[&node],
                            rank.level_count,
                        );
                    }
                }
            }
        }
    }

    pub(super) fn first_node_owns_hierarchy(&self) -> bool {
        self.nodes
            .first()
            .is_some_and(|node| node.hierarchy.is_some())
    }

    /// Mirrors TALA's `RemoveIsolatedMemberships` cleanup after hierarchy
    /// placement. A leaf that inherited its container's hierarchy but owns no
    /// edge is an ordinary routing/packing obstacle; retaining the membership
    /// incorrectly classifies its enclosing BinPack component as hierarchical.
    pub(super) fn remove_isolated_hierarchy_memberships(&mut self) {
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            if node.hierarchy.is_some()
                && self.owner_node_incident_count(NodeId(index as u32)) == 0
                && !node.is_container
            {
                self.remove_hierarchy_member(NodeId(index as u32));
            }
        }
    }

    /// Build the ranked placement graph for one materialized hierarchy. This
    /// is the direct bridge between `AssignNodeHierarchy`'s level map and
    /// recovered `placeNodesInHierarchy`; copyback remains owned by the outer
    /// hierarchy transaction.
    fn build_hierarchy_placement(
        &self,
        hierarchy_id: usize,
        rng: &mut go_rng::GoRng,
    ) -> Option<(Vec<NodeId>, super::hierarchy_placement::HierarchyPlacement)> {
        let membership = self.nodes.iter().find_map(|node| {
            node.hierarchy
                .clone()
                .filter(|membership| membership.id == hierarchy_id)
        })?;
        // The Go placement stage first builds an induced subgraph with
        // SplitSubgraphs. Its node slice follows the graph's live traversal
        // order after tree preprocessing, rather than the declaration-order
        // container slice. Preserve that order before the BFS component walk.
        let scope_children = self
            .preprocessed_tree_children
            .get(&membership.scope)
            .cloned()
            .unwrap_or_else(|| self.container_node_order(membership.scope));
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") {
            eprintln!(
                "HIER_SCOPE_CHILDREN_RUST {:?}",
                scope_children
                    .iter()
                    .map(|node| self.nodes[node.0 as usize].tala_id)
                    .collect::<Vec<_>>()
            );
        }
        // `PlaceHierarchies` does not rebuild a hierarchy subgraph in
        // container declaration order. It calls `SplitSubgraphs`, whose BFS
        // preserves graph-node start order and each node's edge order. Reuse
        // the same recovered component traversal used during assignment.
        let direct_members = self
            .hierarchy_components(
                &scope_children,
                &self.hierarchy_scope_edges(membership.scope),
            )
            .into_iter()
            .find(|component| {
                component.iter().any(|node| {
                    self.nodes[node.0 as usize]
                        .hierarchy
                        .clone()
                        .is_some_and(|candidate| candidate.id == hierarchy_id)
                })
            })?
            .into_iter()
            .filter(|node| {
                self.nodes[node.0 as usize]
                    .hierarchy
                    .clone()
                    .is_some_and(|candidate| candidate.id == hierarchy_id)
            })
            .collect::<Vec<_>>();
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") {
            eprintln!(
                "HIER_DIRECT_MEMBERS_RUST {:?}",
                direct_members
                    .iter()
                    .map(|node| self.nodes[node.0 as usize].tala_id)
                    .collect::<Vec<_>>()
            );
        }
        if direct_members.len() <= 1 {
            return None;
        }
        let rank = HierarchyRank {
            level: direct_members
                .iter()
                .map(|node| {
                    (
                        *node,
                        usize::try_from(
                            self.nodes[node.0 as usize]
                                .hierarchy
                                .as_ref()
                                .unwrap()
                                .level(),
                        )
                        .expect("nonnegative placed level"),
                    )
                })
                .collect(),
            level_count: usize::try_from(membership.level_count())
                .expect("nonnegative placed level count"),
        };
        let placement = super::hierarchy_placement::HierarchyPlacement::build(
            self,
            &direct_members,
            &rank,
            rng,
        );
        Some((direct_members, placement))
    }

    pub(super) fn hierarchy_placement_preview(
        &self,
        hierarchy_id: usize,
        rng: &mut go_rng::GoRng,
    ) -> Option<BTreeMap<NodeId, Point>> {
        let (_, mut placement) = self.build_hierarchy_placement(hierarchy_id, rng)?;
        let mut graph = self.clone();
        Some(placement.place_ranked_nodes(&mut graph))
    }

    /// Apply the recovered ranked placement and its immediate
    /// `syncContainers` copyback for one hierarchy object. The caller owns
    /// the surrounding `PlaceHierarchies` traversal and direction transforms.
    pub(super) fn apply_hierarchy_placement(
        &mut self,
        hierarchy_id: usize,
        rng: &mut go_rng::GoRng,
    ) -> bool {
        let Some((roots, mut placement)) = self.build_hierarchy_placement(hierarchy_id, rng) else {
            return false;
        };
        let horizontal = self.begin_hierarchy_direction(&roots);
        let points = if horizontal {
            placement.place_ranked_nodes_horizontal(self)
        } else {
            placement.place_ranked_nodes(self)
        };
        for (node, point) in points {
            self.set_position(node, point);
        }
        self.sync_hierarchy_containers(&roots);
        self.finish_hierarchy_direction(&roots, horizontal);
        true
    }

    pub(super) fn apply_hierarchy_placement_traced(
        &mut self,
        hierarchy_id: usize,
        rng: &mut go_rng::GoRng,
        spacing: hierarchy_placement::HierarchySpacing,
        clear_loop_ranks: bool,
    ) -> Result<Option<HierarchyPlacementTrace>, limits::Error> {
        let rng_draws_before_build = rng.draw_count();
        let Some((roots, mut placement)) = self.build_hierarchy_placement(hierarchy_id, rng) else {
            return Ok(None);
        };
        let rng_draws_after_build = rng.draw_count();
        let horizontal = self.begin_hierarchy_direction(&roots);
        let (points, orders, alignments) =
            placement.place_ranked_nodes_traced(self, horizontal, spacing);
        for (node, point) in points {
            self.set_position(node, point);
        }
        self.sync_hierarchy_containers(&roots);
        self.finish_hierarchy_direction(&roots, horizontal);
        if clear_loop_ranks {
            self.clear_hierarchy_loop_ranks(&roots, horizontal)?;
        }
        Ok(Some(HierarchyPlacementTrace {
            hierarchy_id,
            roots,
            rng_draws_before_build,
            rng_draws_after_build,
            rng_draws_after_placement: rng.draw_count(),
            orders,
            alignments,
        }))
    }

    /// hierarchy/loop_clearance.go advances occupied ranks in drawing order
    /// after the normal direction transforms. The envelope includes loop
    /// offsets and body modifiers, as in Go's Node.BoundingBox(nil).
    fn clear_hierarchy_loop_ranks(
        &mut self,
        roots: &[NodeId],
        horizontal: bool,
    ) -> Result<(), limits::Error> {
        let context = gap_guard::ActiveContext::new();
        let mut guard =
            limits::WorkGuard::transaction(Some(&context), "PlaceHierarchiesTransactions")?;
        let first = &self.nodes[roots[0].0 as usize];
        let direction = self.directions.get(&first.container);
        let reverse = if horizontal {
            direction == Some(&crate::Direction::Left)
        } else {
            direction == Some(&crate::Direction::Up)
        };
        let mut levels = BTreeMap::<_, Vec<_>>::new();
        for &node in roots {
            guard.step()?;
            let level = self.nodes[node.0 as usize]
                .hierarchy
                .as_ref()
                .unwrap()
                .level();
            levels.entry(level).or_default().push(node);
        }
        let mut previous_end = f64::NEG_INFINITY;
        let mut previous_had_loops = false;
        let mut shift = 0.0_f64;
        for nodes in levels.values() {
            let mut start = f64::INFINITY;
            let mut end = f64::NEG_INFINITY;
            let mut has_loops = false;
            for &node in nodes {
                guard.step()?;
                let item = &self.nodes[node.0 as usize];
                let (low, high) =
                    Self::positioned_node_body_bounds(item, self.position(node).unwrap(), true);
                let (lo, hi) = if horizontal {
                    (low.x, high.x)
                } else {
                    (low.y, high.y)
                };
                let (lo, hi) = if reverse { (-hi, -lo) } else { (lo, hi) };
                start = start.min(lo);
                end = end.max(hi);
                has_loops |= item
                    .loop_offsets
                    .as_ref()
                    .is_some_and(|offsets| !offsets.is_empty());
            }
            if has_loops || previous_had_loops {
                shift = shift.max(previous_end + MIN_PORT_CLEARANCE - start);
            }
            previous_end = end + shift;
            previous_had_loops = has_loops;
            if shift == 0.0 {
                continue;
            }
            let amount = if reverse { -shift } else { shift };
            let (dx, dy) = if horizontal {
                (amount, 0.0)
            } else {
                (0.0, amount)
            };
            for &node in nodes {
                guard.step()?;
                self.translate_owner_point(node, dx, dy);
                if self.nodes[node.0 as usize].is_container {
                    for child in self.descendants(node) {
                        guard.step()?;
                        self.translate_owner_point(child, dx, dy);
                    }
                }
            }
        }
        guard.finish()
    }

    /// `iterContainersBFS` (hierarchy/placement.go:518–529): the hierarchy's
    /// direct nodes, then every container's children, breadth first.
    fn hierarchy_nodes_bfs(&self, roots: &[NodeId]) -> Vec<NodeId> {
        let mut queue = roots.to_vec();
        let mut index = 0;
        while index < queue.len() {
            let node = queue[index];
            index += 1;
            if self.nodes[node.0 as usize].is_container {
                queue.extend(self.containers.get(&Some(node)).unwrap_or_default());
            }
        }
        queue
    }

    /// `placeNodesInHierarchy` (hierarchy/placement.go:225–249) lays levels
    /// out top to bottom. A horizontal hierarchy (`IsHorizontal`,
    /// orientation.go:8–21) is transposed before placement and container
    /// wrapping; container padding is recomputed from labels, untransposed.
    fn begin_hierarchy_direction(&mut self, roots: &[NodeId]) -> bool {
        let horizontal = roots.first().is_some_and(|first| {
            matches!(
                self.directions.get(&self.nodes[first.0 as usize].container),
                Some(crate::Direction::Left | crate::Direction::Right)
            )
        }) || roots
            .iter()
            .any(|node| self.nodes[node.0 as usize].shape == ShapeKind::SqlTable);
        if horizontal {
            self.transpose_hierarchy_nodes(roots);
        }
        horizontal
    }

    fn finish_hierarchy_direction(&mut self, roots: &[NodeId], horizontal: bool) {
        if horizontal {
            self.transpose_hierarchy_nodes(roots);
        }
        let direction = roots.first().and_then(|first| {
            self.directions
                .get(&self.nodes[first.0 as usize].container)
                .copied()
        });
        match direction {
            Some(crate::Direction::Left) => self.mirror_hierarchy_nodes(roots, true, false),
            Some(crate::Direction::Up) => self.mirror_hierarchy_nodes(roots, false, true),
            _ => {}
        }
    }

    /// Node.transpose (layoutgraph/node.go:2409–2416).
    fn transpose_hierarchy_nodes(&mut self, roots: &[NodeId]) {
        for node in self.hierarchy_nodes_bfs(roots) {
            let item = &mut self.nodes[node.0 as usize];
            std::mem::swap(&mut item.rect.size.width, &mut item.rect.size.height);
            std::mem::swap(&mut item.node_padding.left, &mut item.node_padding.top);
            std::mem::swap(&mut item.node_padding.right, &mut item.node_padding.bottom);
            std::mem::swap(&mut item.layout_margins.left, &mut item.layout_margins.top);
            std::mem::swap(
                &mut item.layout_margins.right,
                &mut item.layout_margins.bottom,
            );
            // v0.10.0 hierarchy/placement.go transpose: container fitting runs
            // in the transposed frame, so desired sizes, label dimensions and
            // label/icon sides transpose with the box.
            std::mem::swap(&mut item.desired_width, &mut item.desired_height);
            if let Some(label) = item.label_size.as_mut() {
                std::mem::swap(&mut label.width, &mut label.height);
                item.label_position = transposed_label_position(item.label_position);
            }
            if item.has_icon {
                item.icon_position = item.icon_position.map(transposed_label_position);
            }
            if let Some(mut point) = self.position(node) {
                std::mem::swap(&mut point.x, &mut point.y);
                self.set_position(node, point);
            }
        }
    }

    /// v0.10.0 `mirrorRankBlocks` (hierarchy/placement.go): reversing rank
    /// order mirrors each direct block (Node.mirror, including loop offsets)
    /// and moves its contents with it, so a container keeps its interior
    /// arrangement.
    fn mirror_hierarchy_nodes(&mut self, roots: &[NodeId], x: bool, y: bool) {
        for &node in roots {
            let Some(mut point) = self.position(node) else {
                continue;
            };
            let before = point;
            let item = &self.nodes[node.0 as usize];
            let offset = |side: i64| {
                item.loop_offsets
                    .as_ref()
                    .and_then(|offsets| offsets.get(&side))
                    .copied()
                    .unwrap_or(0.0)
            };
            if x {
                point.x = -point.x - item.rect.size.width + offset(7) - offset(5);
            }
            if y {
                point.y = -point.y - item.rect.size.height + offset(4) - offset(6);
            }
            self.set_position(node, point);
            let (dx, dy) = (point.x - before.x, point.y - before.y);
            if (dx == 0.0 && dy == 0.0) || !self.nodes[node.0 as usize].is_container {
                continue;
            }
            // Node.MoveWithChildren on each child: the child and every
            // descendant translate by the block's displacement.
            let mut stack = self
                .containers
                .get(&Some(node))
                .unwrap_or_default()
                .to_vec();
            while let Some(descendant) = stack.pop() {
                if let Some(mut position) = self.position(descendant) {
                    position.x += dx;
                    position.y += dy;
                    self.set_position(descendant, position);
                }
                if self.nodes[descendant.0 as usize].is_container {
                    stack.extend(self.containers.get(&Some(descendant)).unwrap_or_default());
                }
            }
        }
    }

    /// Recovered `syncContainers`: breadth-first discover containers from a
    /// hierarchy's direct placement nodes, then wrap them deepest-first. A
    /// container is translated to its fitted inside origin; its children keep
    /// their already-established absolute coordinates.
    pub(super) fn sync_hierarchy_containers(&mut self, roots: &[NodeId]) {
        let mut queue = roots.to_vec();
        let mut containers = Vec::new();
        while let Some(node) = queue.first().copied() {
            queue.remove(0);
            if !self.nodes[node.0 as usize].is_container {
                continue;
            }
            containers.push(node);
            queue.extend(self.containers.get(&Some(node)).unwrap_or_default());
        }
        for container in containers.into_iter().rev() {
            let children = self.containers.get(&Some(container)).unwrap_or_default();
            let Some((mut top_left, mut bottom_right)) = self.fixed_node_bounds(&children) else {
                continue;
            };
            // hierarchy/brandes_kopf.go syncContainers calls Node.WrapChildren,
            // whose fixed-bounds pass is followed by expandForLabels.  This is
            // observable after a horizontal hierarchy transpose: a boundary
            // child's centered label can overhang its now-narrow body by a
            // fraction, extending the fitted container by one pixel.
            Self::expand_for_child_labels(
                &mut top_left,
                &mut bottom_right,
                Some(&self.nodes[container.0 as usize]),
                children.iter().map(|child| &self.nodes[child.0 as usize]),
            );
            let content = Size {
                width: bottom_right.x - top_left.x,
                height: bottom_right.y - top_left.y,
            };
            let padding = self.shape_fit_padding(container);
            if crate::internal::trace_env_enabled("TALA_TRACE_FIT_ALL") {
                let item = &self.nodes[container.0 as usize];
                eprintln!(
                    "SYNC_FIT_RUST id={} before={:?} bounds={:?}->{:?} padding={:?} content={:?}",
                    item.tala_id, item.rect.size, top_left, bottom_right, padding, content
                );
            }
            self.nodes[container.0 as usize].rect.size =
                self.bin_pack_shape_dimensions_to_fit(container, content, padding);
            if crate::internal::trace_env_enabled("TALA_TRACE_FIT_ALL") {
                let item = &self.nodes[container.0 as usize];
                eprintln!(
                    "SYNC_FIT_RUST_AFTER id={} width={:.17} height={:.17}",
                    item.tala_id, item.rect.size.width, item.rect.size.height
                );
            }
            let inside = self.bin_pack_shape_inside_placement(container, content, padding);
            self.set_position(
                container,
                Point {
                    x: top_left.x - inside.x,
                    y: top_left.y - inside.y,
                },
            );
        }
    }
}

/// lib/label `Position.Transposed`: reflection across the main diagonal.
fn transposed_label_position(position: d2_rs_core::LabelPosition) -> d2_rs_core::LabelPosition {
    use d2_rs_core::LabelPosition::*;
    match position {
        OutsideTopLeft => OutsideLeftTop,
        OutsideLeftTop => OutsideTopLeft,
        OutsideTopCenter => OutsideLeftMiddle,
        OutsideLeftMiddle => OutsideTopCenter,
        OutsideTopRight => OutsideLeftBottom,
        OutsideLeftBottom => OutsideTopRight,
        OutsideBottomLeft => OutsideRightTop,
        OutsideRightTop => OutsideBottomLeft,
        OutsideBottomCenter => OutsideRightMiddle,
        OutsideRightMiddle => OutsideBottomCenter,
        OutsideBottomRight => OutsideRightBottom,
        OutsideRightBottom => OutsideBottomRight,
        BorderTopLeft => BorderLeftTop,
        BorderLeftTop => BorderTopLeft,
        BorderTopCenter => BorderLeftMiddle,
        BorderLeftMiddle => BorderTopCenter,
        BorderTopRight => BorderLeftBottom,
        BorderLeftBottom => BorderTopRight,
        BorderBottomLeft => BorderRightTop,
        BorderRightTop => BorderBottomLeft,
        BorderBottomCenter => BorderRightMiddle,
        BorderRightMiddle => BorderBottomCenter,
        BorderBottomRight => BorderRightBottom,
        BorderRightBottom => BorderBottomRight,
        InsideTopCenter => InsideMiddleLeft,
        InsideMiddleLeft => InsideTopCenter,
        InsideTopRight => InsideBottomLeft,
        InsideBottomLeft => InsideTopRight,
        InsideMiddleRight => InsideBottomCenter,
        InsideBottomCenter => InsideMiddleRight,
        other => other,
    }
}
