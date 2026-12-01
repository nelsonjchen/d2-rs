// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Placement-node graph for recovered `layout_hierarchy.go`.
//!
//! This is deliberately separate from membership assignment: TALA first
//! materializes ranked placement nodes (including nested containers), connects
//! them, breaks long connections with dummies, then performs ranking/alignment.

use super::hierarchy_network_simplex::HierarchyRank;
use super::*;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum HierarchySpacing {
    #[default]
    Ordinary,
    CompactRanks,
    CompactChannels,
}

#[derive(Clone, Debug)]
pub(super) struct HierarchyPlacementNode {
    pub(super) graph_node: Option<NodeId>,
    pub(super) level: usize,
    pub(super) rank: usize,
    pub(super) aboves: BTreeSet<usize>,
    pub(super) belows: BTreeSet<usize>,
    pub(super) children: Vec<usize>,
    pub(super) container: Option<usize>,
    pub(super) optimize_children_crossings: bool,
    pub(super) is_container: bool,
    pub(super) is_dummy: bool,
    pub(super) is_chaining_connection: bool,
    pub(super) degree: usize,
    /// X coordinate assigned by `placeNodesByLevel`, including graph-less
    /// dummy nodes. Go sorts alignment neighbors by each dummy's temporary
    /// graph-node TopLeft; retaining it explicitly preserves that ordering.
    pub(super) level_x: f64,
}

impl HierarchyPlacementNode {
    fn from_graph_node(node: NodeId, level: usize, degree: usize) -> Self {
        Self {
            graph_node: Some(node),
            level,
            rank: 0,
            aboves: BTreeSet::new(),
            belows: BTreeSet::new(),
            children: Vec::new(),
            container: None,
            optimize_children_crossings: true,
            is_container: false,
            is_dummy: false,
            is_chaining_connection: false,
            degree,
            level_x: 0.0,
        }
    }

    fn dummy(level: usize) -> Self {
        Self {
            graph_node: None,
            level,
            rank: 0,
            aboves: BTreeSet::new(),
            belows: BTreeSet::new(),
            children: Vec::new(),
            container: None,
            optimize_children_crossings: false,
            is_container: false,
            is_dummy: true,
            is_chaining_connection: true,
            degree: 2,
            level_x: 0.0,
        }
    }

    fn table_column_dummy(level: usize, container: usize) -> Self {
        let mut node = Self::from_graph_node(NodeId(0), level, 0);
        node.graph_node = None;
        node.container = Some(container);
        node.is_dummy = true;
        node
    }
}

#[derive(Clone, Debug)]
pub(super) struct HierarchyPlacement {
    pub(super) nodes: Vec<HierarchyPlacementNode>,
    pub(super) roots: Vec<usize>,
    pub(super) by_level: BTreeMap<usize, Vec<usize>>,
    node_to_placement: BTreeMap<NodeId, usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AlignmentVertical {
    Top,
    Bottom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum AlignmentHorizontal {
    Left,
    Right,
}

/// Direct arena equivalent of TALA's `alignmentNode`.
#[derive(Clone, Debug)]
pub(super) struct HierarchyAlignmentNode {
    pub(super) placement: usize,
    pub(super) is_dummy: bool,
    compact_channel: bool,
    pub(super) previous_sibling: Option<usize>,
    pub(super) root: usize,
    pub(super) aligned_with: usize,
    pub(super) sink: usize,
    pub(super) median_neighbors: Vec<usize>,
    pub(super) shift: f64,
    pub(super) x: f64,
    pub(super) block_size: f64,
    pub(super) right_pad: f64,
    pub(super) left_pad: f64,
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;
    use crate::{ContentAlignment, Edge, Node};

    #[test]
    fn compact_channels_share_space_between_disjoint_rank_intervals() {
        // TestCompactChannelsShareOnlyDisjointIntervals in Go crossing_test.go.
        let mut segments = vec![(0, 2), (2, 4), (5, 4)];
        assert_eq!(HierarchyPlacement::compact_channel_space(&segments), 20.0);
        segments.push((3, 0));
        assert_eq!(HierarchyPlacement::compact_channel_space(&segments), 40.0);
        segments.push((1, 4));
        assert_eq!(HierarchyPlacement::compact_channel_space(&segments), 50.0);
    }

    #[test]
    fn crossing_length_uses_endpoint_rank_order() {
        let mut placement = HierarchyPlacement {
            nodes: (0..7)
                .map(|id| {
                    HierarchyPlacementNode::from_graph_node(NodeId(id), usize::from(id != 0), 0)
                })
                .collect(),
            roots: (0..7).collect(),
            by_level: [(0, vec![0]), (1, vec![1, 6, 5, 4, 3, 2])]
                .into_iter()
                .collect(),
            node_to_placement: BTreeMap::new(),
        };
        for neighbor in [2, 5, 6] {
            placement.connect(0, neighbor);
        }
        placement.compute_all_ranks();

        let (crossings, length) = placement.crossings_and_length(&[0]);

        assert_eq!(crossings, 0);
        // Go's addLengths adds sqrt(2), sqrt(5), sqrt(26) in that order.
        assert_eq!(length.to_bits(), 0x4021_7fa4_633e_fc9e);
    }

    #[test]
    fn count_rank_crossings_matches_geometry() {
        // 64288a936 crossing_test.go TestCountRankCrossingsMatchesGeometry.
        let mut placement = HierarchyPlacement {
            nodes: Vec::new(),
            roots: Vec::new(),
            by_level: BTreeMap::new(),
            node_to_placement: BTreeMap::new(),
        };
        for level in 0..3 {
            for rank in 0..24 {
                let mut n = HierarchyPlacementNode::dummy(level);
                n.rank = rank;
                placement.nodes.push(n);
            }
        }
        for sides in [(true, true), (false, true), (true, false)] {
            let mut segments = Vec::new();
            for rank in 0..24 {
                for offset in 0..5 {
                    if sides.0 {
                        segments.push((24 + rank, (rank * 7 + offset) % 24));
                    }
                    if sides.1 {
                        segments.push((24 + rank, 48 + (rank * 11 + offset) % 24));
                    }
                }
            }
            segments
                .sort_by_key(|&(from, to)| (placement.nodes[from].rank, placement.nodes[to].rank));
            let mut expected = 0;
            for (i, &(a, b)) in segments.iter().enumerate() {
                for &(c, d) in &segments[i + 1..] {
                    let (a, b, c, d) = (
                        placement.rank_point(a),
                        placement.rank_point(b),
                        placement.rank_point(c),
                        placement.rank_point(d),
                    );
                    if a != c && b != d && HierarchyPlacement::rank_segments_cross(a, b, c, d) {
                        expected += 1;
                    }
                }
            }
            assert_eq!(placement.count_rank_crossings(&segments), Some(expected));
        }
    }

    #[test]
    fn long_connection_gets_one_dummy_for_each_intermediate_level() {
        // The placement builder needs only container ownership for this
        // recovered long-edge invariant; populate two minimal arena nodes via
        // the existing input constructor instead of manufacturing geometry.
        let mut input = Graph::default();
        for name in ["source", "sink"] {
            input.add_node(Node {
                elk_layer_constraint: String::new(),
                d2_near_key: None,
                external_id: name.into(),
                size: Size {
                    width: 10.0,
                    height: 10.0,
                },
                declared_size: None,
                d2_authored_geometry: None,
                label_size: None,
                font_size: None,
                label_position: LabelPosition::Unset,
                parent: None,
                locked_position: None,
                constrained_x: None,
                constrained_y: None,
                near: None,
                fixed_width: false,
                fixed_height: false,
                direction: None,
                force_hierarchy: false,
                grid_rows: None,
                grid_columns: None,
                canvas_position: None,
                content_insets: Insets::uniform(0.0),
                layout_margins: Insets::uniform(0.0),
                external_label: None,
                icon_position: None,
                has_icon: false,
                label_aware_grid: false,
                packed_grid: false,
                content_alignment: ContentAlignment::Padding,
                port_spread: 0.0,
                person: false,
                is_3d: false,
                is_multiple: false,
                d2_tala_attributes: None,
                shape: ShapeKind::Rectangle,
            });
        }
        input.add_edge(Edge {
            source: NodeId(0),
            target: NodeId(1),
        });
        let mut graph = ArenaGraph::from_input(&input);
        let rank = HierarchyRank {
            level: [(NodeId(0), 0), (NodeId(1), 3)].into_iter().collect(),
            level_count: 4,
        };
        let mut rng = go_rng::GoRng::new(1);
        let mut placement =
            HierarchyPlacement::build(&graph, &[NodeId(0), NodeId(1)], &rank, &mut rng);
        assert_eq!(
            placement.nodes.iter().filter(|node| node.is_dummy).count(),
            2
        );
        assert_eq!(placement.by_level[&1].len(), 1);
        assert_eq!(placement.by_level[&2].len(), 1);
        let points = placement.place_ranked_nodes(&mut graph);
        assert!(points.contains_key(&NodeId(0)));
        assert!(points.contains_key(&NodeId(1)));
    }

    #[test]
    fn table_column_edges_connect_ordered_same_level_dummy_children() {
        let table = |name: &str, columns: usize| Node {
            elk_layer_constraint: String::new(),
            d2_near_key: None,
            external_id: name.into(),
            size: Size {
                width: 120.0,
                height: 36.0 * (columns as f64 + 1.0),
            },
            declared_size: None,
            d2_authored_geometry: None,
            label_size: None,
            font_size: None,
            label_position: LabelPosition::Unset,
            parent: None,
            locked_position: None,
            constrained_x: None,
            constrained_y: None,
            near: None,
            fixed_width: false,
            fixed_height: false,
            direction: None,
            force_hierarchy: false,
            grid_rows: None,
            grid_columns: None,
            canvas_position: None,
            content_insets: Insets::uniform(0.0),
            layout_margins: Insets::uniform(0.0),
            external_label: None,
            icon_position: None,
            has_icon: false,
            label_aware_grid: false,
            packed_grid: false,
            content_alignment: ContentAlignment::Padding,
            port_spread: 0.0,
            person: false,
            is_3d: false,
            is_multiple: false,
            d2_tala_attributes: None,
            shape: ShapeKind::SqlTable,
        };
        let mut input = Graph::default();
        let source = input.add_node(table("source", 3));
        let target = input.add_node(table("target", 2));
        input.set_table_column_count(source, Some(3));
        input.set_table_column_count(target, Some(2));
        let edge = input.add_edge(Edge { source, target });
        input.set_edge_table_columns(
            edge,
            crate::EdgeTableColumns {
                source: Some(1),
                target: Some(0),
            },
        );
        let graph = ArenaGraph::from_input(&input);
        let rank = HierarchyRank {
            level: [(source, 0), (target, 1)].into_iter().collect(),
            level_count: 2,
        };
        let mut rng = go_rng::GoRng::new(1);
        let placement = HierarchyPlacement::build(&graph, &[source, target], &rank, &mut rng);
        let source_placement = placement.node_to_placement[&source];
        let target_placement = placement.node_to_placement[&target];
        let source_columns = &placement.nodes[source_placement].children;
        let target_columns = &placement.nodes[target_placement].children;

        assert_eq!(source_columns.len(), 3);
        assert_eq!(target_columns.len(), 2);
        assert!(!placement.nodes[source_placement].is_container);
        assert!(!placement.nodes[source_placement].optimize_children_crossings);
        assert!(placement.nodes[source_columns[1]].is_dummy);
        assert!(!placement.nodes[source_columns[1]].is_chaining_connection);
        assert!(
            placement.nodes[source_columns[1]]
                .belows
                .contains(&target_columns[0])
        );
        assert!(
            placement.nodes[target_columns[0]]
                .aboves
                .contains(&source_columns[1])
        );
    }

    #[test]
    fn vertical_alignment_reinitializes_index_backed_links_after_directional_sort() {
        let placement = HierarchyPlacement {
            nodes: vec![
                HierarchyPlacementNode::from_graph_node(NodeId(0), 1, 0),
                HierarchyPlacementNode::from_graph_node(NodeId(1), 0, 0),
            ],
            roots: vec![0, 1],
            by_level: [(0, vec![1]), (1, vec![0])].into_iter().collect(),
            node_to_placement: BTreeMap::new(),
        };
        let alignment_node = |placement| HierarchyAlignmentNode {
            placement,
            is_dummy: false,
            compact_channel: false,
            previous_sibling: None,
            // Deliberately retain stale, pre-sort index values: this is the
            // state carried by a cloned four-direction alignment run.
            root: placement,
            aligned_with: placement,
            sink: placement,
            median_neighbors: Vec::new(),
            shift: 0.0,
            x: 0.0,
            block_size: 1.0,
            right_pad: 0.0,
            left_pad: 0.0,
        };
        let mut nodes = vec![alignment_node(0), alignment_node(1)];

        placement.vertical_align(
            &mut nodes,
            AlignmentVertical::Top,
            AlignmentHorizontal::Left,
            &BTreeSet::new(),
            None,
        );

        assert_eq!(nodes[0].placement, 1);
        assert_eq!(nodes[1].placement, 0);
        assert_eq!(nodes[0].root, 0);
        assert_eq!(nodes[1].root, 1);
        assert_eq!(nodes[0].aligned_with, 0);
        assert_eq!(nodes[1].aligned_with, 1);
        assert_eq!(nodes[0].sink, 0);
        assert_eq!(nodes[1].sink, 1);

        let mut bottom_up = vec![alignment_node(1), alignment_node(0)];
        placement.vertical_align(
            &mut bottom_up,
            AlignmentVertical::Bottom,
            AlignmentHorizontal::Left,
            &BTreeSet::new(),
            None,
        );
        assert_eq!(bottom_up[0].placement, 0);
        assert_eq!(bottom_up[1].placement, 1);
    }

    #[test]
    fn global_sifting_removes_a_crossing_by_visiting_all_sibling_positions() {
        let mut placement = HierarchyPlacement {
            nodes: vec![
                HierarchyPlacementNode::from_graph_node(NodeId(0), 0, 1),
                HierarchyPlacementNode::from_graph_node(NodeId(1), 0, 1),
                HierarchyPlacementNode::from_graph_node(NodeId(2), 1, 1),
                HierarchyPlacementNode::from_graph_node(NodeId(3), 1, 1),
            ],
            roots: vec![0, 1, 2, 3],
            by_level: [(0, vec![0, 1]), (1, vec![2, 3])].into_iter().collect(),
            node_to_placement: BTreeMap::new(),
        };
        placement.connect(0, 3);
        placement.connect(1, 2);
        placement.compute_all_ranks();
        assert_eq!(placement.crossings_for_level(0), 1);

        placement.global_sifting();

        assert_eq!(placement.crossings_for_level(0), 0);
    }
}

impl HierarchyPlacement {
    pub(super) fn build(
        graph: &ArenaGraph,
        roots: &[NodeId],
        rank: &HierarchyRank,
        rng: &mut go_rng::GoRng,
    ) -> Self {
        let mut placement = Self {
            nodes: Vec::new(),
            roots: Vec::new(),
            by_level: BTreeMap::new(),
            node_to_placement: BTreeMap::new(),
        };
        placement.roots = placement.create_nodes(graph, roots, rank, None, rng);
        // `connectPlacementNodes` indexes every recursively-created placement
        // node and connects the exact endpoints of each original graph edge.
        // Only hierarchy ranking uses the abducted direct-scope projection.
        for edge in graph.member_edges() {
            let (Some(&from), Some(&to)) = (
                placement.node_to_placement.get(&edge.from),
                placement.node_to_placement.get(&edge.to),
            ) else {
                continue;
            };
            placement.connect(from, to);
            if edge.is_between_table_columns() {
                let source_column = edge.source_table_column.expect("source table column");
                let target_column = edge.target_table_column.expect("target table column");
                let source = placement.nodes[from].children[source_column];
                let target = placement.nodes[to].children[target_column];
                placement.connect(source, target);
            }
        }
        placement.group_levels();
        placement.compute_all_ranks();
        placement.break_long_connections();
        placement
    }

    fn create_nodes(
        &mut self,
        graph: &ArenaGraph,
        nodes: &[NodeId],
        rank: &HierarchyRank,
        container: Option<usize>,
        rng: &mut go_rng::GoRng,
    ) -> Vec<usize> {
        let mut placements = nodes
            .iter()
            .map(|&node| self.create_node(graph, node, rank, container, rng))
            .collect::<Vec<_>>();
        // `createPlacementNodes` shuffles every returned sibling slice, not
        // only the top-level roots. Singleton slices consume no random value.
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") && placements.len() > 1 {
            eprintln!(
                "HIER_PRE_SHUFFLE_RUST ids={:?}",
                placements
                    .iter()
                    .map(|index| self.nodes[*index]
                        .graph_node
                        .map(|node| graph.nodes[node.0 as usize].tala_id))
                    .collect::<Vec<_>>()
            );
        }
        rng.shuffle(&mut placements);
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") && placements.len() > 1 {
            eprintln!(
                "HIER_SHUFFLE_RUST len={} ids={:?}",
                placements.len(),
                placements
                    .iter()
                    .map(|index| self.nodes[*index]
                        .graph_node
                        .map(|node| graph.nodes[node.0 as usize].tala_id))
                    .collect::<Vec<_>>()
            );
        }
        placements
    }

    fn create_node(
        &mut self,
        graph: &ArenaGraph,
        node: NodeId,
        rank: &HierarchyRank,
        container: Option<usize>,
        rng: &mut go_rng::GoRng,
    ) -> usize {
        let level = rank
            .level
            .get(&node)
            .copied()
            .or_else(|| {
                graph.nodes[node.0 as usize]
                    .hierarchy
                    .clone()
                    .map(|membership| {
                        usize::try_from(membership.level()).expect("nonnegative placed level")
                    })
            })
            .unwrap_or_default();
        let index = self.nodes.len();
        let mut placement = HierarchyPlacementNode::from_graph_node(
            node,
            level,
            graph.nodes[node.0 as usize].edges.len(),
        );
        placement.container = container;
        self.nodes.push(placement);
        self.node_to_placement.insert(node, index);

        // SQL tables are represented as one same-rank dummy placement node
        // per serialized column. The real table remains a leaf for container
        // purposes; the dummies exist only so table-to-table edges influence
        // hierarchy crossing order at their precise rows.
        if graph.nodes[node.0 as usize].shape == ShapeKind::SqlTable {
            let column_count = graph.nodes[node.0 as usize]
                .table_column_count
                .unwrap_or_default();
            self.nodes[index].optimize_children_crossings = false;
            self.nodes[index].is_container = false;
            self.nodes[index].children = (0..column_count)
                .map(|_| {
                    let child = self.nodes.len();
                    self.nodes
                        .push(HierarchyPlacementNode::table_column_dummy(level, index));
                    child
                })
                .collect();
            return index;
        }

        // Recovered createPlacementNodes recursively owns children of ordinary
        // containers. A hierarchy rank is copied to descendants by
        // AssignNodeHierarchy, so their level is already present above.
        let children = graph.containers.get(&Some(node)).unwrap_or_default();
        self.nodes[index].children = self.create_nodes(graph, &children, rank, Some(index), rng);
        self.nodes[index].is_container = !self.nodes[index].children.is_empty();
        index
    }

    fn connect(&mut self, first: usize, second: usize) {
        if self.nodes[first].level == self.nodes[second].level {
            return;
        }
        let (above, below) = if self.nodes[first].level < self.nodes[second].level {
            (first, second)
        } else {
            (second, first)
        };
        self.nodes[above].belows.insert(below);
        self.nodes[below].aboves.insert(above);
    }

    fn group_levels(&mut self) {
        self.by_level.clear();
        for &root in &self.roots {
            self.by_level
                .entry(self.nodes[root].level)
                .or_default()
                .push(root);
        }
    }

    pub(super) fn compute_all_ranks(&mut self) {
        let levels = self.by_level.keys().copied().collect::<Vec<_>>();
        for level in levels {
            self.compute_level_ranks(level);
        }
    }

    /// Recompute the DFS ranks for one global level, matching Go's
    /// `computeLevelRanks(byLevel[level])`.  Crossing minimization repeatedly
    /// mutates a sibling slice and refreshes only the level containing that
    /// slice. Recomputing every level changes ranks of unrelated hierarchies
    /// during candidate trials and can alter later stable sort decisions.
    fn compute_level_ranks(&mut self, level: usize) {
        let Some(nodes) = self.by_level.get(&level).cloned() else {
            return;
        };
        let mut stack = nodes.into_iter().rev().collect::<Vec<_>>();
        let mut rank = 0;
        while let Some(current) = stack.pop() {
            self.nodes[current].rank = rank;
            for child in self.nodes[current].children.iter().rev() {
                stack.push(*child);
            }
            rank += 1;
        }
    }
    /// pair_order.go untangleAdjacentLevels. Exchange parallel endpoints when
    /// that strictly reduces crossings across the three affected boundaries.
    fn untangle_adjacent_levels(&mut self) {
        const BUDGET: i64 = 200_000;
        let mut work = 0i64;
        loop {
            let mut changed = false;
            let level_count = self.by_level.len();
            for level in 0..level_count.saturating_sub(1) {
                let upper = self.by_level.get(&level).cloned().unwrap_or_default();
                let lower = self.by_level.get(&(level + 1)).cloned().unwrap_or_default();
                if upper.len() < 2 || lower.len() < 2 {
                    continue;
                }
                let mut best = 0i64;
                let mut ui = -1i64;
                let mut li = -1i64;
                let mut deltas = [Vec::new(), Vec::new()];
                for (side, row) in [upper.clone(), lower.clone()].into_iter().enumerate() {
                    deltas[side] = vec![0i64; row.len() - 1];
                    for i in 0..row.len() - 1 {
                        let (a, b) = (row[i], row[i + 1]);
                        if !self.nodes[a].children.is_empty() || !self.nodes[b].children.is_empty()
                        {
                            continue;
                        }
                        let cost = self.nodes[a].aboves.len() as i64
                            * self.nodes[b].aboves.len() as i64
                            + self.nodes[a].belows.len() as i64 * self.nodes[b].belows.len() as i64
                            + 1;
                        if cost > BUDGET - work {
                            return;
                        }
                        work += cost;
                        let delta = swap_crossing_delta(
                            &self.nodes,
                            &self.nodes[a].aboves,
                            &self.nodes[b].aboves,
                        ) + swap_crossing_delta(
                            &self.nodes,
                            &self.nodes[a].belows,
                            &self.nodes[b].belows,
                        );
                        deltas[side][i] = delta;
                        if delta < best {
                            best = delta;
                            ui = -1;
                            li = -1;
                            if side == 0 {
                                ui = i as i64;
                            } else {
                                li = i as i64;
                            }
                        }
                    }
                }
                for i in 0..upper.len() - 1 {
                    let (a, b) = (upper[i], upper[i + 1]);
                    if !self.nodes[a].children.is_empty() || !self.nodes[b].children.is_empty() {
                        continue;
                    }
                    for j in 0..lower.len() - 1 {
                        work += 1;
                        if work >= BUDGET {
                            return;
                        }
                        let (c, d) = (lower[j], lower[j + 1]);
                        if !self.nodes[c].children.is_empty() || !self.nodes[d].children.is_empty()
                        {
                            continue;
                        }
                        let ac = self.nodes[a].belows.contains(&c);
                        let bd = self.nodes[b].belows.contains(&d);
                        let ad = self.nodes[a].belows.contains(&d);
                        let bc = self.nodes[b].belows.contains(&c);
                        if !ac || !bd || (ad && bc) {
                            continue;
                        }
                        let delta = deltas[0][i] + deltas[1][j] - 2;
                        if delta < best {
                            best = delta;
                            ui = i as i64;
                            li = j as i64;
                        }
                    }
                }
                if best < 0 {
                    if ui >= 0 {
                        self.by_level
                            .get_mut(&level)
                            .unwrap()
                            .swap(ui as usize, ui as usize + 1);
                        self.compute_level_ranks(level);
                    }
                    if li >= 0 {
                        self.by_level
                            .get_mut(&(level + 1))
                            .unwrap()
                            .swap(li as usize, li as usize + 1);
                        self.compute_level_ranks(level + 1);
                    }
                    changed = true;
                }
            }
            if !changed {
                return;
            }
        }
    }

    /// Recovered `minimizeHierarchyCrossings` outer iteration.  The segment
    /// model is rank-only here because TALA runs this before level coordinates
    /// are assigned; each cross-level edge is therefore fully described by its
    /// endpoint ranks.
    pub(super) fn minimize_crossings(&mut self) {
        self.minimize_crossings_sweep(false);
    }

    /// `minimizeHierarchyCrossings`. `reverse` is `SweepFromBottom`: the
    /// bottom rank is ordered against the edges above it, then each rank
    /// above is ordered against the edges below.
    fn minimize_crossings_sweep(&mut self, reverse: bool) {
        let widest = self.by_level.values().map(Vec::len).max().unwrap_or(0);
        let levels = self.by_level.keys().copied().collect::<Vec<_>>();
        for _ in 0..widest {
            let count = levels.len();
            for i in 0..count {
                let (level, from_above) = if reverse {
                    (levels[count - 1 - i], i == 0)
                } else {
                    (levels[i], levels[i] > 0)
                };
                let nodes = self.by_level.get(&level).cloned().unwrap_or_default();
                self.minimize_level_crossings(&nodes, from_above);
            }
        }
    }

    /// Direct translation of TALA's `globalSifting`: visit placement nodes in
    /// stable descending-degree order, try each node at every sibling index,
    /// and repeat at most ten times.  The second stable pass is permitted to
    /// retain equal-crossing positions, exactly as the recovered predicate
    /// does.
    pub(super) fn global_sifting(&mut self) {
        let mut queue = Vec::new();
        for roots in self.by_level.values() {
            for &root in roots {
                self.collect_optimization_nodes(root, &mut queue);
            }
        }
        queue.sort_by_key(|node| {
            (
                std::cmp::Reverse(self.nodes[*node].degree),
                self.nodes[*node].level,
                self.nodes[*node].rank,
            )
        });
        let mut improve_if_equal_crossings = false;
        for _ in 0..10 {
            let mut improved = false;
            for node in queue.clone() {
                let old_rank = self.nodes[node].rank;
                self.sift(node, improve_if_equal_crossings);
                improved |= self.nodes[node].rank != old_rank;
            }
            if !improved && improve_if_equal_crossings {
                break;
            }
            improve_if_equal_crossings = !improved;
        }
    }

    fn collect_optimization_nodes(&self, node: usize, result: &mut Vec<usize>) {
        result.push(node);
        if !self.nodes[node].optimize_children_crossings {
            return;
        }
        for &child in &self.nodes[node].children {
            self.collect_optimization_nodes(child, result);
        }
    }

    fn sift(&mut self, node: usize, improve_if_equal_crossings: bool) {
        let mut siblings = self.current_order(node);
        if siblings.len() <= 1 {
            return;
        }
        let Some(mut node_index) = siblings.iter().position(|candidate| *candidate == node) else {
            return;
        };
        let (mut best_crossings, mut best_length) = self.crossings_and_length(&siblings);
        if best_crossings == 0 {
            return;
        }
        let mut best_index = node_index;

        // TALA first bubbles to the far right, sampling every position.
        while node_index + 1 < siblings.len() {
            siblings.swap(node_index, node_index + 1);
            node_index += 1;
            self.replace_order(node, siblings.clone());
            let (crossings, length) = self.crossings_and_length(&siblings);
            if Self::sifting_improved(
                crossings,
                best_crossings,
                length,
                best_length,
                improve_if_equal_crossings,
            ) {
                best_crossings = crossings;
                best_length = length;
                best_index = node_index;
            }
        }

        // Then bubble through every position to the far left.
        while node_index > 0 {
            siblings.swap(node_index - 1, node_index);
            node_index -= 1;
            self.replace_order(node, siblings.clone());
            let (crossings, length) = self.crossings_and_length(&siblings);
            if Self::sifting_improved(
                crossings,
                best_crossings,
                length,
                best_length,
                improve_if_equal_crossings,
            ) {
                best_crossings = crossings;
                best_length = length;
                best_index = node_index;
            }
        }

        while node_index < best_index {
            siblings.swap(node_index, node_index + 1);
            node_index += 1;
        }
        self.replace_order(node, siblings);
    }

    fn sifting_improved(
        crossings: usize,
        best_crossings: usize,
        length: f64,
        best_length: f64,
        improve_if_equal_crossings: bool,
    ) -> bool {
        // sifting.go improved (v0.10.0): equal crossings compare lengths,
        // exactly when escaping a local minimum, else beyond geo.PRECISION.
        if crossings != best_crossings {
            return crossings < best_crossings;
        }
        if improve_if_equal_crossings {
            return length <= best_length;
        }
        (length - best_length).abs() >= 0.0001 && length < best_length
    }

    fn crossings_and_length(&self, nodes: &[usize]) -> (usize, f64) {
        let mut segments = Vec::new();
        let mut descendants = Vec::new();
        for &node in nodes {
            self.collect_placement_descendants(node, &mut descendants);
        }
        for node in descendants {
            for &above in &self.nodes[node].aboves {
                // TALA emits every segment with the currently visited node as
                // its start, including edges to the preceding level. The
                // orientation is observable because the shared-endpoint
                // crossing contract ignores equal starts and equal ends.
                segments.push((node, above));
            }
            for &below in &self.nodes[node].belows {
                segments.push((node, below));
            }
        }
        // Go scores both crossings and length in endpoint-rank order. The
        // sum's rounding matters when sifting accepts equal-length moves.
        segments.sort_by_key(|&(from, to)| (self.nodes[from].rank, self.nodes[to].rank));
        let crossings = self.count_rank_crossings(&segments).unwrap_or_else(|| {
            let mut crossings = 0;
            for (index, &(from, to)) in segments.iter().enumerate() {
                for &(other_from, other_to) in &segments[index + 1..] {
                    let start = self.rank_point(from);
                    let end = self.rank_point(to);
                    let other_start = self.rank_point(other_from);
                    let other_end = self.rank_point(other_to);
                    if start == other_start || end == other_end {
                        continue;
                    }
                    if Self::rank_segments_cross(start, end, other_start, other_end) {
                        crossings += 1;
                    }
                }
            }
            crossings
        });
        let length = segments
            .iter()
            .map(|&(from, to)| {
                let (x1, y1) = self.rank_point(from);
                let (x2, y2) = self.rank_point(to);
                crate::internal::routing::euclidean_distance(
                    Point { x: x1, y: y1 },
                    Point { x: x2, y: y2 },
                )
            })
            .sum();
        (crossings, length)
    }

    // Upstream 64288a936 crossingScratch.countCrossings. On adjacent levels,
    // crossings are strict inversions, separately above and below the level.
    fn count_rank_crossings(&self, segments: &[(usize, usize)]) -> Option<usize> {
        if segments.len() < 32 {
            return None;
        }
        let level = self.nodes[segments[0].0].level;
        let mut max_rank = 0;
        for &(from, to) in segments {
            let (from, to) = (&self.nodes[from], &self.nodes[to]);
            if from.level != level || to.level.abs_diff(level) != 1 || to.rank / segments.len() > 4
            {
                return None;
            }
            max_rank = max_rank.max(to.rank);
        }
        let size = max_rank + 2;
        let mut rank_counts = vec![[0usize; 2]; size];
        let mut seen = [0usize; 2];
        let mut crossings = 0;
        for &(_, to) in segments {
            let to = &self.nodes[to];
            let side = usize::from(to.level > level);
            let index = to.rank + 1;
            let mut greater = seen[side];
            let mut i = index;
            while i > 0 {
                greater -= rank_counts[i][side];
                i -= i.isolate_lowest_one();
            }
            crossings += greater;
            let mut i = index;
            while i < size {
                rank_counts[i][side] += 1;
                i += i.isolate_lowest_one();
            }
            seen[side] += 1;
        }
        Some(crossings)
    }

    fn rank_point(&self, node: usize) -> (f64, f64) {
        (self.nodes[node].rank as f64, self.nodes[node].level as f64)
    }

    fn rank_segments_cross(u0: (f64, f64), u1: (f64, f64), v0: (f64, f64), v1: (f64, f64)) -> bool {
        let denominator = (u1.1 - u0.1) * (v1.0 - v0.0) - (u1.0 - u0.0) * (v1.1 - v0.1);
        if denominator == 0.0 {
            return false;
        }
        let s = ((v0.1 - u0.1) * (v1.0 - v0.0) - (v0.0 - u0.0) * (v1.1 - v0.1)) / denominator;
        if !(0.0..=1.0).contains(&s) {
            return false;
        }
        let t = ((u1.0 - u0.0) * (v0.1 - u0.1) - (u1.1 - u0.1) * (v0.0 - u0.0)) / denominator;
        (0.0..=1.0).contains(&t)
    }

    fn minimize_level_crossings(&mut self, nodes: &[usize], use_connections_above: bool) {
        const PRECISION: f64 = 0.0001;

        if nodes.is_empty() {
            return;
        }
        let mut ordered = nodes.to_vec();
        ordered.sort_by(|left, right| {
            self.adjacent_rank_average(*left, use_connections_above)
                .total_cmp(&self.adjacent_rank_average(*right, use_connections_above))
        });
        self.replace_order(nodes[0], ordered);
        let mut ordered = self.current_order(nodes[0]);
        let (mut crossings, mut length) = self.crossings_and_length(&ordered);
        for index in 0..nodes.len() {
            let current = ordered[index];
            let mut best_crossings = usize::MAX;
            let mut best_length = f64::INFINITY;
            let mut best_index = 0;
            // `getBestIndexBySwappingNeighbors` considers the next three
            // cyclic sibling positions, not every arbitrary location.
            for candidate in index + 1..index + 4 {
                let candidate = candidate % ordered.len();
                ordered.swap(index, candidate);
                self.replace_order(current, ordered.clone());
                let (candidate_crossings, candidate_length) = self.crossings_and_length(&ordered);
                if candidate_crossings < best_crossings
                    || (candidate_crossings == best_crossings
                        && candidate_length < best_length - PRECISION)
                {
                    best_crossings = candidate_crossings;
                    best_length = candidate_length;
                    best_index = candidate;
                }
                ordered.swap(index, candidate);
                // The recovered helper swaps the shared sibling slice back
                // after every trial. Keep the arena-backed order in lockstep;
                // leaving the last trial installed changes later nodes even
                // when the caller rejects every candidate.
                self.replace_order(current, ordered.clone());
            }
            if best_crossings < crossings
                || (best_crossings == crossings && best_length < length - PRECISION)
            {
                ordered.swap(index, best_index);
                self.replace_order(current, ordered.clone());
                crossings = best_crossings;
                length = best_length;
            }
        }
        for node in ordered {
            self.minimize_child_crossings(node, use_connections_above);
        }
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_MIN_ORDER") {
            eprint!("HIER_MIN_ORDER_RUST");
            for node in self.current_order(nodes[0]) {
                eprint!(" {node}");
            }
            eprintln!();
        }
    }

    fn minimize_child_crossings(&mut self, node: usize, use_connections_above: bool) {
        if !self.nodes[node].optimize_children_crossings || self.nodes[node].children.is_empty() {
            return;
        }
        let children = self.nodes[node].children.clone();
        self.minimize_level_crossings(&children, use_connections_above);
    }

    fn current_order(&self, any_node: usize) -> Vec<usize> {
        if let Some(parent) = self.nodes[any_node].container {
            self.nodes[parent].children.clone()
        } else {
            self.by_level[&self.nodes[any_node].level].clone()
        }
    }

    fn replace_order(&mut self, any_node: usize, nodes: Vec<usize>) {
        let level = self.nodes[any_node].level;
        if let Some(parent) = self.nodes[any_node].container {
            self.nodes[parent].children = nodes;
        } else {
            *self.by_level.get_mut(&level).unwrap() = nodes;
        }
        self.compute_level_ranks(level);
    }

    fn adjacent_rank_average(&self, node: usize, use_connections_above: bool) -> f64 {
        let adjacent = if use_connections_above {
            &self.nodes[node].aboves
        } else {
            &self.nodes[node].belows
        };
        if adjacent.is_empty() {
            return 0.0;
        }
        adjacent
            .iter()
            .map(|node| self.nodes[*node].rank as f64)
            .sum::<f64>()
            / adjacent.len() as f64
    }

    fn crossings_for_level(&self, level: usize) -> usize {
        self.crossing_segments_for_level(level).0
    }

    fn crossing_segments_for_level(&self, level: usize) -> (usize, Vec<(usize, usize)>) {
        let mut segments = Vec::new();
        let mut descendants = Vec::new();
        for &node in self.by_level.get(&level).into_iter().flatten() {
            self.collect_placement_descendants(node, &mut descendants);
        }
        for above in descendants {
            for &below in &self.nodes[above].belows {
                segments.push((self.nodes[above].rank, self.nodes[below].rank));
            }
        }
        let mut crossings = 0;
        for (index, &(from, to)) in segments.iter().enumerate() {
            for &(other_from, other_to) in &segments[index + 1..] {
                if (from < other_from && to > other_to) || (from > other_from && to < other_to) {
                    crossings += 1;
                }
            }
        }
        (crossings, segments)
    }

    // Each segment reserves the intervals between its endpoint rank slots.
    // Overlapping intervals have to fit simultaneously between the ranks.
    fn compact_channel_space(segments: &[(usize, usize)]) -> f64 {
        let last = segments
            .iter()
            .map(|&(from, to)| from.max(to))
            .max()
            .unwrap_or_default();
        let mut changes = vec![0_i32; last + 1];
        for &(from, to) in segments {
            changes[from.min(to)] += 1;
            changes[from.max(to)] -= 1;
        }
        let mut active = 0;
        let mut peak = 0;
        for change in changes {
            active += change;
            peak = peak.max(active);
        }
        (f64::from(peak) * 20.0).clamp(20.0, 50.0)
    }

    fn collect_placement_descendants(&self, node: usize, result: &mut Vec<usize>) {
        result.push(node);
        for &child in &self.nodes[node].children {
            self.collect_placement_descendants(child, result);
        }
    }

    fn break_long_connections(&mut self) {
        // Direct translation of breakLongConnections for root placement nodes;
        // recurse into container children afterwards.  Dummies are appended to
        // their intermediate level in creation order.
        let originals = self.roots.clone();
        for root in originals {
            self.break_long_connections_from(root);
        }
    }

    fn break_long_connections_from(&mut self, node: usize) {
        let mut long_belows = self.nodes[node]
            .belows
            .iter()
            .copied()
            .filter(|below| self.nodes[*below].level > self.nodes[node].level + 1)
            .collect::<Vec<_>>();
        // Go collects this map-backed set and then stably orders the long
        // connections by the destination's current rank before allocating
        // dummy nodes.  The rank order is observable because dummy IDs and
        // the later crossing passes depend on their creation order.
        long_belows.sort_by_key(|below| (self.nodes[*below].rank, self.nodes[*below].level));
        for below in long_belows {
            if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
                eprintln!(
                    "HIER_LONG_RUST from={} level={} to={} level={}",
                    node, self.nodes[node].level, below, self.nodes[below].level
                );
            }
            self.nodes[node].belows.remove(&below);
            self.nodes[below].aboves.remove(&node);
            let mut above = node;
            for level in self.nodes[node].level + 1..self.nodes[below].level {
                let dummy = self.nodes.len();
                let mut dummy_node = HierarchyPlacementNode::dummy(level);
                dummy_node.rank = self.by_level.get(&level).map_or(0, Vec::len);
                self.nodes.push(dummy_node);
                self.by_level.entry(level).or_default().push(dummy);
                if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
                    eprintln!(
                        "HIER_DUMMY_RUST id={} level={} from={}",
                        dummy, level, above
                    );
                }
                self.connect(above, dummy);
                above = dummy;
            }
            self.connect(above, below);
        }
        for child in self.nodes[node].children.clone() {
            self.break_long_connections_from(child);
        }
    }

    /// Recovered `getLeafNodes` / `createAlignmentNodes` structure. The
    /// returned indices are ordered by the caller's requested level traversal;
    /// directional sort and median neighbor selection follow in the dedicated
    /// vertical-alignment pass.
    fn alignment_leaves(
        &mut self,
        graph: &ArenaGraph,
        pad_outside: bool,
    ) -> Vec<HierarchyAlignmentNode> {
        let mut leaves = Vec::new();
        for nodes in self.by_level.values().cloned().collect::<Vec<_>>() {
            leaves.extend(self.collect_alignment_leaves(graph, &nodes, pad_outside));
        }
        for (index, node) in leaves.iter_mut().enumerate() {
            node.root = index;
            node.aligned_with = index;
            node.sink = index;
        }
        leaves
    }

    fn collect_alignment_leaves(
        &mut self,
        graph: &ArenaGraph,
        nodes: &[usize],
        pad_outside: bool,
    ) -> Vec<HierarchyAlignmentNode> {
        let mut leaves = Vec::new();
        for &node in nodes {
            if !self.nodes[node].is_container {
                leaves.push(HierarchyAlignmentNode {
                    placement: node,
                    is_dummy: self.nodes[node].is_dummy,
                    compact_channel: false,
                    previous_sibling: None,
                    root: 0,
                    aligned_with: 0,
                    sink: 0,
                    median_neighbors: Vec::new(),
                    shift: 0.0,
                    x: 0.0,
                    block_size: self.nodes[node]
                        .graph_node
                        .map(|node| graph.nodes[node.0 as usize].rect.size.width)
                        .unwrap_or(1.0),
                    right_pad: 0.0,
                    left_pad: 0.0,
                });
                continue;
            }
            let descendants =
                self.collect_alignment_leaves(graph, &self.nodes[node].children.clone(), true);
            if descendants.is_empty() {
                continue;
            }
            // `getLeafNodes` rewires each container edge to the leaf nearest
            // its rank. Preserve that exact ownership mutation before the
            // alignment graph is built.
            // v0.10.0 leafNodesContext also detaches the container's own
            // links, so later directional runs and markConflicts see only the
            // rewired leaf edges.
            for above in std::mem::take(&mut self.nodes[node].aboves) {
                self.nodes[above].belows.remove(&node);
                let child = Self::nearest_ranked_leaf(&self.nodes, above, &descendants);
                self.nodes[above].belows.insert(child);
                self.nodes[child].aboves.insert(above);
            }
            for below in std::mem::take(&mut self.nodes[node].belows) {
                self.nodes[below].aboves.remove(&node);
                let child = Self::nearest_ranked_leaf(&self.nodes, below, &descendants);
                self.nodes[below].aboves.insert(child);
                self.nodes[child].belows.insert(below);
            }
            leaves.extend(descendants);
        }
        if !pad_outside {
            return leaves;
        }
        if let Some(left) = leaves.first().map(|node| node.placement) {
            let padding = self.placement_container_padding(graph, left);
            leaves.first_mut().unwrap().left_pad += padding.left;
        }
        if let Some(right) = leaves.last().map(|node| node.placement) {
            let padding = self.placement_container_padding(graph, right);
            leaves.last_mut().unwrap().right_pad += padding.right;
        }
        leaves
    }

    fn placement_container_padding(&self, graph: &ArenaGraph, placement: usize) -> Insets {
        let node = &self.nodes[placement];
        if node.is_dummy {
            return Insets::uniform(60.0);
        }
        node.container
            .and_then(|container| self.nodes[container].graph_node)
            .map_or(Insets::uniform(60.0), |container| {
                graph.shape_fit_padding_with_children(container, true)
            })
    }

    fn nearest_ranked_leaf(
        nodes: &[HierarchyPlacementNode],
        endpoint: usize,
        leaves: &[HierarchyAlignmentNode],
    ) -> usize {
        leaves
            .iter()
            .min_by_key(|leaf| nodes[endpoint].rank.abs_diff(nodes[leaf.placement].rank))
            .expect("container has a leaf")
            .placement
    }

    /// Recovered median-neighbor selection and `verticalAlignment`. Conflicts
    /// are supplied by the separate `markConflicts` translation; keeping them
    /// explicit avoids silently treating an unproven edge as conflict-free.
    pub(super) fn vertical_align(
        &self,
        nodes: &mut [HierarchyAlignmentNode],
        vertical: AlignmentVertical,
        horizontal: AlignmentHorizontal,
        conflicts: &BTreeSet<(usize, usize)>,
        graph: Option<&ArenaGraph>,
    ) {
        nodes.sort_by_key(|node| {
            let level = self.nodes[node.placement].level;
            let rank = self.nodes[node.placement].rank;
            (
                match vertical {
                    AlignmentVertical::Top => level,
                    AlignmentVertical::Bottom => usize::MAX - level,
                },
                match horizontal {
                    AlignmentHorizontal::Left => rank,
                    AlignmentHorizontal::Right => usize::MAX - rank,
                },
            )
        });
        // TALA allocates fresh alignment nodes in this directional traversal
        // order.  Our four-run representation sorts a cloned leaf slice, so
        // reset every index-backed pointer after that sort: retaining the
        // pre-sort indices would wire blocks to unrelated nodes.
        for (index, node) in nodes.iter_mut().enumerate() {
            node.root = index;
            node.aligned_with = index;
            node.sink = index;
        }
        // Rebuild lookup and predecessor links in the recovered per-level
        // traversal order.
        let placement_to_alignment = nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.placement, index))
            .collect::<BTreeMap<_, _>>();
        let mut previous = None;
        for index in 0..nodes.len() {
            if previous.is_some_and(|previous: usize| {
                self.nodes[nodes[previous].placement].level
                    != self.nodes[nodes[index].placement].level
            }) {
                previous = None;
            }
            nodes[index].previous_sibling = previous;
            nodes[index].median_neighbors = self.median_neighbors(
                nodes[index].placement,
                vertical,
                horizontal,
                &placement_to_alignment,
                graph,
            );
            previous = Some(index);
        }
        let mut last_aligned_rank = i64::MAX;
        for index in 0..nodes.len() {
            if nodes[index].previous_sibling.is_none() {
                last_aligned_rank = match horizontal {
                    AlignmentHorizontal::Left => i64::MIN,
                    AlignmentHorizontal::Right => i64::MAX,
                };
            }
            for median in nodes[index].median_neighbors.clone() {
                let pair = (nodes[index].placement, nodes[median].placement);
                if conflicts.contains(&pair) || nodes[index].aligned_with != index {
                    continue;
                }
                let median_rank = self.nodes[nodes[median].placement].rank as i64;
                let crosses = match horizontal {
                    AlignmentHorizontal::Left => median_rank <= last_aligned_rank,
                    AlignmentHorizontal::Right => median_rank >= last_aligned_rank,
                };
                if crosses {
                    continue;
                }
                let root = nodes[median].root;
                nodes[median].aligned_with = index;
                nodes[index].root = root;
                nodes[index].aligned_with = root;
                nodes[root].block_size = nodes[root].block_size.max(nodes[index].block_size);
                nodes[root].left_pad = nodes[root].left_pad.max(nodes[index].left_pad);
                nodes[root].right_pad = nodes[root].right_pad.max(nodes[index].right_pad);
                last_aligned_rank = median_rank;
            }
        }
    }

    /// v0.10.0 `markConflicts` (brandes_kopf.go:508). An inner segment joins
    /// two dummies; a non-inner segment conflicts when its upper endpoint is
    /// on the wrong side of an inner segment. The forward sweep tracks the
    /// rightmost inner upper endpoint to the left, the reverse sweep the
    /// leftmost one to the right. `top_left` holds the rewired leaves in
    /// top-left order.
    fn mark_leaf_conflicts(&self, top_left: &[usize]) -> BTreeSet<(usize, usize)> {
        let mut conflicts = BTreeSet::new();
        for forward in [true, false] {
            let mut level = None;
            let mut bound = 0i64;
            for i in 0..top_left.len() {
                let j = if forward { i } else { top_left.len() - 1 - i };
                let node = top_left[j];
                if level != Some(self.nodes[node].level) {
                    level = Some(self.nodes[node].level);
                    bound = if forward { i64::MIN } else { i64::MAX };
                }
                for &above in &self.nodes[node].aboves {
                    let rank = self.nodes[above].rank as i64;
                    if self.nodes[node].is_dummy && self.nodes[above].is_dummy {
                        bound = if forward {
                            bound.max(rank)
                        } else {
                            bound.min(rank)
                        };
                    } else if (forward && rank < bound) || (!forward && rank > bound) {
                        conflicts.insert((node, above));
                        conflicts.insert((above, node));
                    }
                }
            }
        }
        conflicts
    }

    /// Recovered `alignHierarchy` coordinate selection, excluding only the
    /// final copy into `Node.Box.TopLeft`. It runs TALA's four directional
    /// alignments, normalizes each to the narrowest one, and takes the median
    /// X coordinate per concrete placement node.
    pub(super) fn aligned_x_coordinates(&mut self, graph: &ArenaGraph) -> BTreeMap<NodeId, f64> {
        self.aligned_x_coordinates_internal(graph, HierarchySpacing::Ordinary, None)
    }

    fn aligned_x_coordinates_internal(
        &mut self,
        graph: &ArenaGraph,
        spacing: HierarchySpacing,
        mut trace: Option<&mut Vec<HierarchyAlignmentState>>,
    ) -> BTreeMap<NodeId, f64> {
        let mut conflicts = BTreeSet::new();
        let directions = [
            (AlignmentVertical::Top, AlignmentHorizontal::Left),
            (AlignmentVertical::Top, AlignmentHorizontal::Right),
            (AlignmentVertical::Bottom, AlignmentHorizontal::Left),
            (AlignmentVertical::Bottom, AlignmentHorizontal::Right),
        ];
        let mut runs = Vec::new();
        let mut narrowest = (f64::INFINITY, 0usize, 0.0, 0.0);
        for (run, (vertical, horizontal)) in directions.into_iter().enumerate() {
            let mut nodes = self.alignment_leaves(graph, spacing == HierarchySpacing::Ordinary);
            if spacing == HierarchySpacing::CompactChannels {
                for node in &mut nodes {
                    node.compact_channel = self.nodes[node.placement].container.is_none();
                }
            }
            if run == 0 {
                // v0.10.0 alignHierarchy marks conflicts once, on the
                // flattened and rewired top-left leaves.
                let mut top_left = nodes.iter().map(|node| node.placement).collect::<Vec<_>>();
                top_left.sort_by_key(|&placement| {
                    (self.nodes[placement].level, self.nodes[placement].rank)
                });
                conflicts = self.mark_leaf_conflicts(&top_left);
            }
            self.vertical_align(&mut nodes, vertical, horizontal, &conflicts, Some(graph));
            self.horizontal_compact(&mut nodes, horizontal);
            let min = nodes
                .iter()
                .map(|node| node.x)
                .fold(f64::INFINITY, f64::min);
            let max = nodes
                .iter()
                .map(|node| node.x + node.block_size)
                .fold(f64::NEG_INFINITY, f64::max);
            let width = max - min;
            if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
                let direction = match (vertical, horizontal) {
                    (AlignmentVertical::Top, AlignmentHorizontal::Left) => "TL",
                    (AlignmentVertical::Top, AlignmentHorizontal::Right) => "TR",
                    (AlignmentVertical::Bottom, AlignmentHorizontal::Left) => "BL",
                    (AlignmentVertical::Bottom, AlignmentHorizontal::Right) => "BR",
                };
                eprint!("HIER_ALIGN_RUST {direction} min={min:.1} max={max:.1}");
                for node in &nodes {
                    let id = self.nodes[node.placement]
                        .graph_node
                        .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                        .unwrap_or(0);
                    let root_id = nodes
                        .get(node.root)
                        .and_then(|root| self.nodes[root.placement].graph_node)
                        .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                        .unwrap_or(0);
                    let prev_id = node
                        .previous_sibling
                        .and_then(|previous| self.nodes[nodes[previous].placement].graph_node)
                        .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                        .unwrap_or(0);
                    let sink_node = nodes[node.sink].placement;
                    let sink_id = self.nodes[sink_node]
                        .graph_node
                        .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                        .unwrap_or(0);
                    let aligned_node = nodes[node.aligned_with].placement;
                    let aligned_id = self.nodes[aligned_node]
                        .graph_node
                        .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                        .unwrap_or(0);
                    eprint!(
                        " {id}:{root_id}:p{prev_id}:s{sink_id}:a{aligned_id}:{:.1}:{:.1}:{:.1}:{:.1}:{:.1}",
                        node.x,
                        node.block_size,
                        node.left_pad,
                        node.right_pad,
                        nodes[node.sink].shift
                    );
                }
                eprintln!();
            }
            if width < narrowest.0 {
                narrowest = (width, run, min, max);
            }
            if let Some(trace) = trace.as_deref_mut() {
                let direction = match (vertical, horizontal) {
                    (AlignmentVertical::Top, AlignmentHorizontal::Left) => {
                        HierarchyAlignmentDirection::TopLeft
                    }
                    (AlignmentVertical::Top, AlignmentHorizontal::Right) => {
                        HierarchyAlignmentDirection::TopRight
                    }
                    (AlignmentVertical::Bottom, AlignmentHorizontal::Left) => {
                        HierarchyAlignmentDirection::BottomLeft
                    }
                    (AlignmentVertical::Bottom, AlignmentHorizontal::Right) => {
                        HierarchyAlignmentDirection::BottomRight
                    }
                };
                trace.push(HierarchyAlignmentState {
                    direction,
                    min_x: min,
                    max_x: max,
                    nodes: nodes
                        .iter()
                        .map(|node| {
                            let concrete_width = self.nodes[node.placement]
                                .graph_node
                                .map(|graph_node| {
                                    graph.nodes[graph_node.0 as usize].rect.size.width
                                })
                                .unwrap_or(node.block_size);
                            HierarchyAlignmentNodeState {
                                node: self.nodes[node.placement].graph_node,
                                root: self.nodes[nodes[node.root].placement].graph_node,
                                x: node.x + nodes[node.root].block_size / 2.0
                                    - concrete_width / 2.0,
                                block_x: node.x,
                                block_size: node.block_size,
                                left_pad: node.left_pad,
                                right_pad: node.right_pad,
                            }
                        })
                        .collect(),
                });
            }
            runs.push((horizontal, min, max, nodes));
        }
        let mut values = BTreeMap::<usize, Vec<f64>>::new();
        for (run, (horizontal, min, max, nodes)) in runs.iter().enumerate() {
            let shift = match horizontal {
                AlignmentHorizontal::Left => narrowest.2 - min,
                AlignmentHorizontal::Right => narrowest.3 - max,
            };
            for node in nodes {
                let concrete_width = self.nodes[node.placement]
                    .graph_node
                    .map(|graph_node| graph.nodes[graph_node.0 as usize].rect.size.width)
                    .unwrap_or(node.block_size);
                // `alignHierarchy` records a concrete node's left edge, not
                // its alignment-block origin. A vertically aligned block is
                // centered around its root's maximal width before the
                // individual node width is subtracted.
                let x = node.x + nodes[node.root].block_size / 2.0 - concrete_width / 2.0;
                values.entry(node.placement).or_default().push(x + shift);
            }
            debug_assert!(run < 4);
        }
        values
            .into_iter()
            .filter_map(|(placement, mut values)| {
                let node = self.nodes[placement].graph_node?;
                values.sort_by(f64::total_cmp);
                let middle = values.len() / 2;
                let median = if values.len() & 1 == 1 {
                    values[middle]
                } else {
                    // TALA averages the two middle coordinates. Keep the
                    // division on each operand to match Go's float64
                    // arithmetic before the final Math.Round.
                    values[middle - 1] / 2.0 + values[middle] / 2.0
                };
                Some((node, median.round()))
            })
            .collect()
    }

    /// Recovered `placeDescendants`. Child boxes are seeded from the parent's
    /// inside placement, recursively fitted, and then used to fit the parent.
    /// `fitToBoundingBox` changes dimensions only; `syncContainers` owns the
    /// later top-left reconstruction.
    /// v0.10.0 `placeDescendants`: the first child starts at the parent's
    /// own inside placement, computed with the parent's padding.
    fn place_descendants(&self, graph: &mut ArenaGraph, parent: usize) {
        if !self.nodes[parent].is_container {
            return;
        }
        let Some(parent_node) = self.nodes[parent].graph_node else {
            return;
        };
        let padding = graph.shape_fit_padding_with_children(parent_node, true);
        let origin = graph.position(parent_node).unwrap_or_default();
        let inside = graph.bin_pack_shape_inside_placement(
            parent_node,
            Size {
                width: 1.0,
                height: 1.0,
            },
            padding,
        );
        let top_left = Point {
            x: origin.x + inside.x,
            y: origin.y + inside.y,
        };
        let mut x = top_left.x;
        for &child in &self.nodes[parent].children {
            let Some(child_node) = self.nodes[child].graph_node else {
                continue;
            };
            graph.set_position(child_node, Point { x, y: top_left.y });
            self.place_descendants(graph, child);
            x += graph.nodes[child_node.0 as usize].rect.size.width.ceil() + 60.0;
        }
        let children = self.nodes[parent]
            .children
            .iter()
            .filter_map(|child| self.nodes[*child].graph_node)
            .collect::<Vec<_>>();
        let Some((children_top_left, children_bottom_right)) = graph.fixed_node_bounds(&children)
        else {
            return;
        };
        let content = Size {
            width: children_bottom_right.x - children_top_left.x,
            height: children_bottom_right.y - children_top_left.y,
        };
        if crate::internal::trace_env_enabled("TALA_TRACE_FIT_ALL") {
            let item = &graph.nodes[parent_node.0 as usize];
            eprintln!(
                "FIT_ALL_RUST id={} before={:?} bounds={:?}->{:?} padding={:?} content={:?}",
                item.tala_id,
                item.rect.size,
                children_top_left,
                children_bottom_right,
                padding,
                content
            );
        }
        graph.nodes[parent_node.0 as usize].rect.size =
            graph.bin_pack_shape_dimensions_to_fit(parent_node, content, padding);
        if crate::internal::trace_env_enabled("TALA_TRACE_FIT_ALL") {
            let item = &graph.nodes[parent_node.0 as usize];
            eprintln!(
                "FIT_ALL_RUST_AFTER id={} width={:.17} height={:.17}",
                item.tala_id, item.rect.size.width, item.rect.size.height
            );
        }
    }

    /// Recovered `placeNodesByLevel` mutation order. Containers must be fitted
    /// by `placeDescendants` before level height and center are measured.
    fn place_nodes_by_level(
        &mut self,
        graph: &mut ArenaGraph,
        is_horizontal: bool,
        spacing: HierarchySpacing,
    ) {
        let compact_spacing = spacing != HierarchySpacing::Ordinary;
        let mut y_offset = 0.0;
        for (&level, nodes) in &self.by_level {
            let mut level_height: f64 = 0.0;
            let mut x_offset = 0.0;
            let mut concrete = Vec::new();
            for &placement in nodes {
                self.nodes[placement].level_x = x_offset;
                let Some(node) = self.nodes[placement].graph_node else {
                    x_offset += 60.0;
                    continue;
                };
                graph.set_position(
                    node,
                    Point {
                        x: x_offset,
                        y: y_offset,
                    },
                );
                concrete.push(node);
                if self.nodes[placement].is_dummy {
                    x_offset += 60.0;
                    continue;
                }
                self.place_descendants(graph, placement);
                let size = graph.nodes[node.0 as usize].rect.size;
                level_height = level_height.max(size.height);
                x_offset += size.width.ceil() + 60.0;
            }
            let (crossings, segments) = self.crossing_segments_for_level(level);
            let crossings_distance = crossings as f64 * 50.0;
            let mut max_label_height: f64 = 0.0;
            let mut next_level_edges = 0;
            // Go's `minimumDistanceToNextLevel` visits every edge on every
            // concrete node in the current level. It therefore includes an
            // adjacent edge's label when the edge enters *or leaves* this
            // level; filtering by the lower endpoint alone drops labels on
            // incoming edges and changes the subsequent level offset.
            // v0.10.0 minimumDistanceToNextLevel visits every descendant of
            // the level and counts only edges into the next level; unlabeled
            // edges matter only to the compact single-edge case.
            let mut placements = Vec::new();
            for &node in nodes {
                self.collect_placement_descendants(node, &mut placements);
            }
            for placement in &placements {
                if self.nodes[*placement].is_dummy {
                    continue;
                }
                let Some(node) = self.nodes[*placement].graph_node else {
                    continue;
                };
                for edge in graph.member_edges() {
                    if edge.from != node && edge.to != node {
                        continue;
                    }
                    if edge.label.is_none() && !compact_spacing {
                        continue;
                    }
                    let other = if edge.from == node {
                        edge.to
                    } else {
                        edge.from
                    };
                    let Some(&other_placement) = self.node_to_placement.get(&other) else {
                        continue;
                    };
                    if self.nodes[other_placement].level != self.nodes[*placement].level + 1 {
                        continue;
                    }
                    next_level_edges += 1;
                    if let Some(label) = &edge.label {
                        // minimumDistanceToNextLevel receives the hierarchy's
                        // pre-transpose orientation; a horizontal hierarchy
                        // reserves the label width.
                        let label_size = if is_horizontal {
                            label.size.width
                        } else {
                            label.size.height
                        };
                        max_label_height = max_label_height.max(label_size);
                    }
                }
            }
            let distance = if compact_spacing
                && segments.len() == 1
                && next_level_edges == 1
                && max_label_height == 0.0
            {
                // ConnectedNodeGap with the port clearances added below.
                20.0
            } else if spacing == HierarchySpacing::CompactChannels
                && crossings == 0
                && next_level_edges <= segments.len()
                && max_label_height == 0.0
            {
                Self::compact_channel_space(&segments)
            } else {
                crossings_distance
                    .min(300.0)
                    .max(max_label_height + 50.0)
                    .round()
            };
            if crate::internal::trace_env_enabled("TALA_TRACE_HIER_LEVELS") {
                eprintln!(
                    "HIER_LEVEL_RUST spacing={spacing:?} level={} nodes={} level_height={:.1} crossings={} max_label_height={:.1} distance={:.1} y_offset_before={:.1}",
                    level,
                    nodes.len(),
                    level_height,
                    crossings,
                    max_label_height,
                    distance,
                    y_offset
                );
            }
            y_offset = (y_offset + level_height + distance + 40.0).ceil();
            let Some((top_left, bottom_right)) = graph.fixed_node_bounds(&concrete) else {
                continue;
            };
            let center_y = (top_left.y + (bottom_right.y - top_left.y) * 0.5).ceil();
            for node in concrete {
                let node_center_y = graph.position(node).unwrap().y
                    + graph.nodes[node.0 as usize].rect.size.height * 0.5;
                let y_diff = (center_y - node_center_y).ceil();
                let mut position = graph.position(node).unwrap();
                position.y += y_diff;
                graph.set_position(node, position);
            }
        }
    }

    /// The coordinate-producing core of recovered `placeNodesInHierarchy`.
    /// Container fitting/copyback and direction transforms belong to the
    /// outer `PlaceHierarchies` transaction; this method intentionally owns
    /// only the ranked placement-node stages in their source order.
    pub(super) fn place_ranked_nodes(&mut self, graph: &mut ArenaGraph) -> BTreeMap<NodeId, Point> {
        self.place_ranked_nodes_internal(graph, false, HierarchySpacing::Ordinary, None, None)
    }

    pub(super) fn place_ranked_nodes_horizontal(
        &mut self,
        graph: &mut ArenaGraph,
    ) -> BTreeMap<NodeId, Point> {
        self.place_ranked_nodes_internal(graph, true, HierarchySpacing::Ordinary, None, None)
    }

    pub(super) fn place_ranked_nodes_traced(
        &mut self,
        graph: &mut ArenaGraph,
        is_horizontal: bool,
        spacing: HierarchySpacing,
    ) -> (
        BTreeMap<NodeId, Point>,
        Vec<HierarchyOrderState>,
        Vec<HierarchyAlignmentState>,
    ) {
        let mut orders = Vec::new();
        let mut alignments = Vec::new();
        let points = self.place_ranked_nodes_internal(
            graph,
            is_horizontal,
            spacing,
            Some(&mut orders),
            Some(&mut alignments),
        );
        (points, orders, alignments)
    }

    fn place_ranked_nodes_internal(
        &mut self,
        graph: &mut ArenaGraph,
        is_horizontal: bool,
        spacing: HierarchySpacing,
        mut orders: Option<&mut Vec<HierarchyOrderState>>,
        alignments: Option<&mut Vec<HierarchyAlignmentState>>,
    ) -> BTreeMap<NodeId, Point> {
        if let Some(orders) = orders.as_deref_mut() {
            orders.push(self.order_state(HierarchyOrderStage::Initial));
        }
        self.minimize_crossings_sweep(super::hierarchy_assignment::flexible_sweep_from_bottom());
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") {
            eprintln!(
                "HIER_ORDER_RUST after_min {:?}",
                self.order_state(HierarchyOrderStage::AfterMinimize)
            );
        }
        if let Some(orders) = orders.as_deref_mut() {
            orders.push(self.order_state(HierarchyOrderStage::AfterMinimize));
        }
        self.global_sifting();
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_ORDER") {
            eprintln!(
                "HIER_ORDER_RUST after_sift {:?}",
                self.order_state(HierarchyOrderStage::AfterGlobalSifting)
            );
        }
        if let Some(orders) = orders {
            orders.push(self.order_state(HierarchyOrderStage::AfterGlobalSifting));
        }
        if super::hierarchy_assignment::flexible_reorder_layers() {
            self.untangle_adjacent_levels();
        }
        self.place_nodes_by_level(graph, is_horizontal, spacing);
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
            eprint!("HIER_DETAIL_RUST after-level");
            for node in &self.nodes {
                if let Some(graph_node) = node.graph_node
                    && let Some(position) = graph.position(graph_node)
                {
                    let item = &graph.nodes[graph_node.0 as usize];
                    eprint!(
                        " {}@{:.0},{:.0}:{:.0}x{:.0}",
                        item.tala_id,
                        position.x,
                        position.y,
                        item.rect.size.width,
                        item.rect.size.height
                    );
                }
            }
            eprintln!();
            eprint!("HIER_LEVELX_RUST");
            for node in &self.nodes {
                let id = node
                    .graph_node
                    .map(|graph_node| graph.nodes[graph_node.0 as usize].tala_id)
                    .unwrap_or(0);
                eprint!(" {id}/l{}r{}x{:.0}", node.level, node.rank, node.level_x);
            }
            eprintln!();
        }
        let x = self.aligned_x_coordinates_internal(graph, spacing, alignments);
        let mut points = self
            .nodes
            .iter()
            .filter_map(|node| {
                let graph_node = node.graph_node?;
                Some((graph_node, graph.position(graph_node)?))
            })
            .collect::<BTreeMap<_, _>>();
        for (node, x) in x {
            if let Some(point) = points.get_mut(&node) {
                point.x = x;
            }
        }
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
            eprint!("HIER_DETAIL_RUST after-align");
            for (node, position) in &points {
                let item = &graph.nodes[node.0 as usize];
                eprint!(
                    " {}@{:.0},{:.0}:{:.0}x{:.0}",
                    item.tala_id,
                    position.x,
                    position.y,
                    item.rect.size.width,
                    item.rect.size.height
                );
            }
            eprintln!();
        }
        points
    }

    fn order_state(&self, stage: HierarchyOrderStage) -> HierarchyOrderState {
        let levels = self
            .by_level
            .iter()
            .map(|(&level, placements)| HierarchyPlacementLevelState {
                level,
                nodes: placements
                    .iter()
                    .map(|&placement| {
                        let node = &self.nodes[placement];
                        HierarchyPlacementNodeState {
                            node: node.graph_node,
                            container: node
                                .container
                                .and_then(|container| self.nodes[container].graph_node),
                            level: node.level,
                            rank: node.rank,
                            dummy: node.is_dummy,
                        }
                    })
                    .collect(),
                crossings_to_next_level: self.crossings_for_level(level),
            })
            .collect();
        HierarchyOrderState { stage, levels }
    }

    fn median_neighbors(
        &self,
        placement: usize,
        vertical: AlignmentVertical,
        horizontal: AlignmentHorizontal,
        alignment: &BTreeMap<usize, usize>,
        graph: Option<&ArenaGraph>,
    ) -> Vec<usize> {
        let node = &self.nodes[placement];
        let adjacent = match vertical {
            AlignmentVertical::Top => &node.aboves,
            AlignmentVertical::Bottom => &node.belows,
        };
        let target_level = match vertical {
            AlignmentVertical::Top => node.level.checked_sub(1),
            AlignmentVertical::Bottom => Some(node.level + 1),
        };
        let Some(target_level) = target_level else {
            return Vec::new();
        };
        let mut result = adjacent
            .iter()
            .filter(|candidate| self.nodes[**candidate].level == target_level)
            .filter_map(|candidate| {
                alignment
                    .get(candidate)
                    .copied()
                    .map(|index| (*candidate, index))
            })
            .collect::<Vec<_>>();
        // v0.10.0 medianNeighborsContext orders neighbors by rank.
        result.sort_by_key(|(candidate, _)| self.nodes[*candidate].rank);
        let result = result
            .into_iter()
            .map(|(_, index)| index)
            .collect::<Vec<_>>();
        if crate::internal::trace_env_enabled("TALA_TRACE_HIER_DETAIL") {
            let id = self.nodes[placement]
                .graph_node
                .map(|node| {
                    graph
                        .map(|graph| graph.nodes[node.0 as usize].tala_id)
                        .unwrap_or(0)
                })
                .unwrap_or(0);
            eprint!("HIER_MEDIAN_RUST {id}");
            for index in &result {
                let neighbor_placement = alignment.iter().find_map(|(placement, candidate)| {
                    (*candidate == *index).then_some(*placement)
                });
                let neighbor = neighbor_placement
                    .and_then(|placement| self.nodes[placement].graph_node)
                    .map(|node| {
                        graph
                            .map(|graph| graph.nodes[node.0 as usize].tala_id)
                            .unwrap_or(0)
                    })
                    .unwrap_or(0);
                let x = neighbor_placement.map_or(-1.0, |placement| self.nodes[placement].level_x);
                eprint!(" {neighbor}@{x:.0}");
            }
            eprintln!();
        }
        if result.len() <= 1 {
            return result;
        }
        let left = (result.len() - 1) / 2;
        let right = result.len() / 2;
        if left == right {
            vec![result[left]]
        } else if horizontal == AlignmentHorizontal::Right {
            vec![result[right], result[left]]
        } else {
            vec![result[left], result[right]]
        }
    }

    /// v0.10.0 `horizontalCompaction` / `placeBlock` after vertical
    /// alignment. The four directional alignment runs choose among these
    /// coordinates later; this method preserves one run's block constraints.
    fn horizontal_compact(
        &self,
        nodes: &mut [HierarchyAlignmentNode],
        horizontal: AlignmentHorizontal,
    ) {
        let infinity = match horizontal {
            AlignmentHorizontal::Left => f64::INFINITY,
            AlignmentHorizontal::Right => f64::NEG_INFINITY,
        };
        for node in nodes.iter_mut() {
            node.x = infinity;
            node.shift = infinity;
            // Go allocates one fresh alignment node per directional run, so
            // each node's sink starts as itself.  Vertical alignment has
            // already established that identity in the index-backed Rust
            // representation.
        }
        for root in 0..nodes.len() {
            if nodes[root].root == root {
                Self::place_alignment_block(nodes, root, horizontal);
            }
        }
        Self::shift_alignment_blocks(nodes, horizontal);
    }

    fn shift_alignment_blocks(
        nodes: &mut [HierarchyAlignmentNode],
        horizontal: AlignmentHorizontal,
    ) {
        // Apply inter-block constraints in sink traversal order, after the
        // relative positions inside each block class have been finalized.
        let mut boundaries = vec![Vec::new(); nodes.len()];
        for (index, node) in nodes.iter().enumerate() {
            let sink = nodes[node.root].sink;
            if let Some(previous) = node.previous_sibling
                && sink != nodes[nodes[previous].root].sink
            {
                boundaries[sink].push(index);
            }
        }
        for (sink, boundaries) in boundaries.into_iter().enumerate() {
            if nodes[nodes[sink].root].sink != sink {
                continue;
            }
            if nodes[sink].shift.is_infinite() {
                nodes[sink].shift = 0.0;
            }
            for index in boundaries {
                let previous = nodes[index].previous_sibling.unwrap();
                let previous_root = nodes[previous].root;
                let current_root = nodes[index].root;
                let previous_sink = nodes[previous_root].sink;
                let offset = nodes[sink].shift + nodes[current_root].x - nodes[previous_root].x;
                let gap = Self::alignment_gap(nodes, previous, index, horizontal);
                nodes[previous_sink].shift = match horizontal {
                    AlignmentHorizontal::Left => nodes[previous_sink]
                        .shift
                        .min(offset - nodes[previous_root].block_size - gap),
                    AlignmentHorizontal::Right => nodes[previous_sink]
                        .shift
                        .max(offset + nodes[current_root].block_size + gap),
                };
            }
        }
        for index in 0..nodes.len() {
            if nodes[index].root == index {
                nodes[index].x += nodes[nodes[index].sink].shift;
            }
        }
        for index in 0..nodes.len() {
            nodes[index].x = nodes[nodes[index].root].x;
        }
    }

    fn alignment_gap(
        nodes: &[HierarchyAlignmentNode],
        previous: usize,
        current: usize,
        horizontal: AlignmentHorizontal,
    ) -> f64 {
        let spacing = if nodes[previous].is_dummy || nodes[current].is_dummy {
            50.0
        } else if nodes[previous].compact_channel && nodes[current].compact_channel {
            20.0
        } else {
            60.0
        };
        let previous_root = &nodes[nodes[previous].root];
        let current_root = &nodes[nodes[current].root];
        match horizontal {
            AlignmentHorizontal::Left => {
                spacing + (previous_root.right_pad + current_root.left_pad)
            }
            AlignmentHorizontal::Right => {
                spacing + (previous_root.left_pad + current_root.right_pad)
            }
        }
    }

    fn place_alignment_block(
        nodes: &mut [HierarchyAlignmentNode],
        root: usize,
        horizontal: AlignmentHorizontal,
    ) {
        if nodes[root].x.is_finite() {
            return;
        }
        nodes[root].x = 0.0;
        let mut current = root;
        loop {
            if let Some(previous) = nodes[current].previous_sibling {
                let previous_root = nodes[previous].root;
                Self::place_alignment_block(nodes, previous_root, horizontal);
                if nodes[root].sink == root {
                    nodes[root].sink = nodes[previous_root].sink;
                }
                // Blocks in different classes are separated later, by
                // shift_alignment_blocks in sink order.
                if nodes[root].sink == nodes[previous_root].sink {
                    let delta = Self::alignment_gap(nodes, previous, current, horizontal);
                    nodes[root].x = match horizontal {
                        AlignmentHorizontal::Left => nodes[root]
                            .x
                            .max(nodes[previous_root].x + nodes[previous_root].block_size + delta),
                        AlignmentHorizontal::Right => nodes[root]
                            .x
                            .min(nodes[previous_root].x - nodes[root].block_size - delta),
                    };
                }
            }
            current = nodes[current].aligned_with;
            if current == root {
                break;
            }
        }
    }
}
fn swap_crossing_delta(
    nodes: &[HierarchyPlacementNode],
    left: &BTreeSet<usize>,
    right: &BTreeSet<usize>,
) -> i64 {
    let mut delta = 0i64;
    for &a in left {
        for &b in right {
            delta += match nodes[b].rank.cmp(&nodes[a].rank) {
                std::cmp::Ordering::Less => -1,
                std::cmp::Ordering::Equal => 0,
                std::cmp::Ordering::Greater => 1,
            };
        }
    }
    delta
}
