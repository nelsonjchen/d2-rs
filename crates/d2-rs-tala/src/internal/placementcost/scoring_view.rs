// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::owner_score_frame::{OwnerScoreError, OwnerScoreFrame};
use super::scoring::SizelessEdgeTerm;
use super::{ArenaGraph, NodeId, Point, Size};
use crate::internal::IdHashMap;
use std::ops::Range;

#[cfg(any(not(target_arch = "wasm32"), feature = "diagnostic-traces"))]
mod global_key {
    use super::{ArenaGraph, NodeId, Point, Range, Size};
    use crate::internal::owner_pointer_slices::SharedEdgeSlice;
    use crate::internal::transactions::EdgeLengthStateHasher;

    /// The restored refinement pass passes its live key geometry to the
    /// dependency scan. Ordinary nodes also keep ordered incident words and
    /// reusable FNV prefixes. Projection-aware nodes retain the full key walk.
    #[derive(Default)]
    pub(in crate::internal) struct GlobalLengthKeyView {
        boxes: Vec<Option<(Point, Size)>>,
        rows: Vec<KeyRow>,
        incident_words: Vec<u64>,
        header: u64,
        positions_are_bound: bool,
        #[cfg(feature = "diagnostic-traces")]
        verify_geometry: bool,
    }

    struct KeyRow {
        node: NodeId,
        tala_id: i64,
        incident: SharedEdgeSlice,
        writes: u64,
        range: Range<usize>,
        prefix: EdgeLengthStateHasher,
    }

    impl GlobalLengthKeyView {
        pub(in crate::internal) fn key(&mut self, graph: &ArenaGraph) -> Option<u64> {
            // A sequence carrier can use a separate TopLeft even after the
            // sequence's active flag clears. Keep those graphs and live
            // cluster vessels on the projection-aware walk.
            self.positions_are_bound = graph.node_order_membership_valid
                && graph.sequences.is_empty()
                && !graph.active_cluster_flags.contains(&true);
            let header = graph.restored_direction_score_header();
            let key = if self.positions_are_bound {
                let nodes = &graph.active_graph_node_order;
                self.resume(graph, nodes, header)
                    .or_else(|| self.rebuild(graph, nodes, header))
            } else {
                self.rows.clear();
                self.incident_words.clear();
                self.clear_boxes(graph.nodes.len());
                let mut state = header;
                graph
                    .write_edge_length_key_nodes(
                        &graph.graph_node_order_cow(),
                        &mut state,
                        |node, position, size| {
                            self.boxes[node.0 as usize] = Some((position, size));
                        },
                    )
                    .map(|()| state.finish())
            };
            #[cfg(feature = "diagnostic-traces")]
            {
                self.verify_geometry =
                    crate::internal::trace_env_enabled("D2RS_VERIFY_SCORING_VIEW");
                if self.verify_geometry {
                    assert_eq!(
                        key,
                        graph.restored_direction_score_key(),
                        "whole-graph scoring view key"
                    );
                    if self.positions_are_bound {
                        crate::internal::call_counts::count!(ScoringViewGlobalKeyVerified);
                    }
                }
            }
            key
        }

        pub(in crate::internal) fn active_box(&self, node: NodeId) -> Option<(Point, Size)> {
            self.boxes[node.0 as usize]
        }

        pub(in crate::internal) fn positions_are_bound(&self) -> bool {
            self.positions_are_bound
        }

        #[cfg(feature = "diagnostic-traces")]
        pub(in crate::internal) fn verify_geometry(&self) -> bool {
            self.verify_geometry
        }

        fn clear_boxes(&mut self, slots: usize) {
            self.boxes.clear();
            self.boxes.resize(slots, None);
        }

        fn resume(
            &mut self,
            graph: &ArenaGraph,
            nodes: &[NodeId],
            mut state: EdgeLengthStateHasher,
        ) -> Option<u64> {
            if self.header != state.finish()
                || self.rows.len() != nodes.len()
                || self.boxes.len() != graph.nodes.len()
            {
                return None;
            }
            let mut changed = false;
            for (&node, row) in nodes.iter().zip(&mut self.rows) {
                let record = &graph.nodes[node.0 as usize];
                if node != row.node
                    || !record.edges.with_header(|incident| {
                        incident.same_visible_slots(&row.incident, row.writes)
                    })
                {
                    return None;
                }
                let position = graph.position(node)?;
                let size = record.rect.size;
                let live = box_words(position, size);
                if changed
                    || row.tala_id != record.tala_id
                    || self.boxes[node.0 as usize]
                        .is_none_or(|(position, size)| box_words(position, size) != live)
                {
                    changed = true;
                    write_row(
                        &mut state,
                        record.tala_id,
                        &live,
                        &self.incident_words[row.range.clone()],
                    );
                    self.boxes[node.0 as usize] = Some((position, size));
                    row.tala_id = record.tala_id;
                    row.prefix = state;
                } else {
                    state = row.prefix;
                }
            }
            Some(state.finish())
        }

        fn rebuild(
            &mut self,
            graph: &ArenaGraph,
            nodes: &[NodeId],
            mut state: EdgeLengthStateHasher,
        ) -> Option<u64> {
            self.rows.clear();
            self.incident_words.clear();
            self.clear_boxes(graph.nodes.len());
            self.header = state.finish();
            for &node in nodes {
                let record = &graph.nodes[node.0 as usize];
                let position = graph.position(node)?;
                let size = record.rect.size;
                let incident = record.edges.header();
                let writes = incident.slot_writes();
                let start = self.incident_words.len();
                incident.for_each_value(|edge| {
                    self.incident_words
                        .push(graph.edge_records[edge.0 as usize].tala_id as u64);
                });
                let range = start..self.incident_words.len();
                write_row(
                    &mut state,
                    record.tala_id,
                    &box_words(position, size),
                    &self.incident_words[range.clone()],
                );
                self.boxes[node.0 as usize] = Some((position, size));
                self.rows.push(KeyRow {
                    node,
                    tala_id: record.tala_id,
                    incident,
                    writes,
                    range,
                    prefix: state,
                });
            }
            Some(state.finish())
        }
    }

    fn box_words(position: Point, size: Size) -> [u64; 4] {
        [
            position.x.to_bits(),
            position.y.to_bits(),
            size.width.to_bits(),
            size.height.to_bits(),
        ]
    }

    fn write_row(
        state: &mut EdgeLengthStateHasher,
        tala_id: i64,
        words: &[u64; 4],
        incident: &[u64],
    ) {
        state.write_u64(tala_id as u64);
        for &word in words.iter().chain(incident) {
            state.write_u64(word);
        }
    }

    #[cfg(test)]
    #[test]
    fn global_key_follows_live_slots_and_geometry() {
        use crate::internal::{EdgeId, Point, graphjson};

        let input = graphjson::graphjson_to_graph(
            br#"{"nodes":[{"id":1,"width":20,"height":20},{"id":2,"width":20,"height":20},{"id":3,"width":20,"height":20}],"edges":[{"id":11,"from":1,"to":2},{"id":12,"from":2,"to":3}]}"#,
        )
        .unwrap();
        let mut graph = ArenaGraph::from_input(&input);
        for i in 0..3 {
            graph.set_position(
                NodeId(i),
                Point {
                    x: f64::from(i),
                    y: 0.0,
                },
            );
        }
        graph.refresh_node_order_membership();
        let mut view = GlobalLengthKeyView::default();
        let mut compare = |graph: &ArenaGraph| {
            let key = view.key(graph);
            assert_eq!(key, graph.restored_direction_score_key());
            if key.is_some() {
                for node in graph.graph_node_order_cow().iter().copied() {
                    let (position, size) = view.active_box(node).unwrap();
                    assert_eq!(
                        box_words(position, size),
                        box_words(
                            graph.active_node_position(node).unwrap(),
                            graph.active_node_size(node),
                        ),
                    );
                }
            }
            key
        };
        let base = compare(&graph).unwrap();
        graph.set_position(NodeId(2), Point { x: 2.0, y: -0.0 });
        assert_ne!(compare(&graph).unwrap(), base);
        graph.clear_position(NodeId(2));
        assert_eq!(compare(&graph), None);
        graph.set_position(NodeId(2), Point { x: 2.0, y: 0.0 });
        assert_eq!(compare(&graph), Some(base));

        let alias = graph.owner_node_incident_header(NodeId(0)).unwrap();
        graph
            .write_owner_incident_capacity_slot(&alias, 0, Some(EdgeId(1)))
            .unwrap();
        assert_ne!(compare(&graph).unwrap(), base);
        graph
            .write_owner_incident_capacity_slot(&alias, 0, Some(EdgeId(0)))
            .unwrap();
        assert_eq!(compare(&graph), Some(base));

        graph.node_order_membership_valid = false;
        assert_eq!(compare(&graph), Some(base));
        graph.set_position(NodeId(2), Point { x: 2.0, y: -0.0 });
        assert_ne!(compare(&graph).unwrap(), base);
        graph.refresh_node_order_membership();
        assert_ne!(compare(&graph).unwrap(), base);
    }
}

#[cfg(any(not(target_arch = "wasm32"), feature = "diagnostic-traces"))]
pub(super) use global_key::GlobalLengthKeyView;

/// Dense owner geometry for a sizeless anneal. Candidate moves change only
/// TopLeft. Nodes sharing a Go point have separate dense rows, but a journal
/// write updates every row for that allocation.
pub(super) struct ScoringView {
    x: Vec<f64>,
    y: Vec<f64>,
    positioned: Vec<bool>,
    width: Vec<f64>,
    height: Vec<f64>,
    next_alias: Vec<NodeId>,
    // A row is allocated at the first score for that node, in incident order.
    // An edge with a nil adjacent can defer resolution until it is positioned.
    incident_rows: Vec<Option<Range<usize>>>,
    incident_terms: Vec<Option<SizelessEdgeTerm>>,
    #[cfg(feature = "diagnostic-traces")]
    verify: bool,
}

impl ScoringView {
    pub(super) fn new(owner: &ArenaGraph) -> Self {
        let len = owner.nodes.len();
        let mut view = Self {
            x: Vec::with_capacity(len),
            y: Vec::with_capacity(len),
            positioned: Vec::with_capacity(len),
            width: Vec::with_capacity(len),
            height: Vec::with_capacity(len),
            next_alias: Vec::with_capacity(len),
            incident_rows: vec![None; len],
            incident_terms: Vec::new(),
            #[cfg(feature = "diagnostic-traces")]
            verify: crate::internal::trace_env_enabled("D2RS_VERIFY_SCORING_VIEW"),
        };
        let mut aliases = IdHashMap::default();
        for (index, node) in owner.nodes.iter().enumerate() {
            let id = NodeId(index as u32);
            let position = owner.position(id);
            let point = position.unwrap_or_default();
            view.x.push(point.x);
            view.y.push(point.y);
            view.positioned.push(position.is_some());
            view.width.push(node.rect.size.width);
            view.height.push(node.rect.size.height);
            view.next_alias.push(id);
            if let Some(key) = owner.owner_bound_point_allocation(id)
                && let Some(first) = aliases.insert(key, id)
            {
                view.next_alias[id.0 as usize] = view.next_alias[first.0 as usize];
                view.next_alias[first.0 as usize] = id;
            }
        }
        #[cfg(feature = "diagnostic-traces")]
        view.verify_geometry(owner);
        view
    }

    pub(super) fn position(&self, node: NodeId) -> Option<Point> {
        let index = node.0 as usize;
        self.positioned[index].then(|| Point {
            x: self.x[index],
            y: self.y[index],
        })
    }

    pub(super) fn size(&self, node: NodeId) -> Size {
        let index = node.0 as usize;
        Size {
            width: self.width[index],
            height: self.height[index],
        }
    }

    pub(super) fn set_position(&mut self, node: NodeId, position: Option<Point>) {
        let point = position.unwrap_or_default();
        let mut current = node;
        loop {
            let index = current.0 as usize;
            self.x[index] = point.x;
            self.y[index] = point.y;
            self.positioned[index] = position.is_some();
            current = self.next_alias[index];
            if current == node {
                break;
            }
        }
    }

    pub(super) fn incident_row(&mut self, node: NodeId, count: usize) -> Range<usize> {
        self.incident_rows[node.0 as usize]
            .get_or_insert_with(|| {
                let start = self.incident_terms.len();
                self.incident_terms.resize(start + count, None);
                start..start + count
            })
            .clone()
    }

    pub(super) fn term(&self, index: usize) -> Option<SizelessEdgeTerm> {
        self.incident_terms[index]
    }

    pub(super) fn set_term(&mut self, index: usize, term: SizelessEdgeTerm) {
        self.incident_terms[index] = Some(term);
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verification_enabled(&self) -> bool {
        self.verify
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verify_geometry(&self, owner: &ArenaGraph) {
        if !self.verify || std::thread::panicking() {
            return;
        }
        let bits = |point: Point| (point.x.to_bits(), point.y.to_bits());
        assert_eq!(self.x.len(), owner.nodes.len());
        for (index, node) in owner.nodes.iter().enumerate() {
            let id = NodeId(index as u32);
            assert_eq!(
                self.position(id).map(bits),
                owner.position(id).map(bits),
                "scoring view TopLeft for {id:?}",
            );
            let size = self.size(id);
            assert_eq!(size.width.to_bits(), node.rect.size.width.to_bits());
            assert_eq!(size.height.to_bits(), node.rect.size.height.to_bits());
        }
        crate::internal::call_counts::count!(ScoringViewGeometryVerified);
    }
}

/// Sized sweeps can move descendants and can start after a non-candidate
/// geometry change (swap, transpose, or fence sync). Read moved points from
/// the owner and cache stationary boxes when their incident or obstruction
/// rows are first reached.
#[derive(Default)]
pub(super) struct SizedScoringView {
    movers: Vec<SizedMover>,
    #[cfg(feature = "diagnostic-traces")]
    positions: Vec<Option<Point>>,
    root_size: Size,
    has_shared_points: bool,
    #[cfg(feature = "diagnostic-traces")]
    verify: bool,
}

struct SizedMover {
    node: NodeId,
    allocation: Option<usize>,
    position: SizedMovingPosition,
}

#[derive(Clone, Copy)]
pub(super) struct SizedMovingPosition {
    node: NodeId,
    bound: bool,
    #[cfg(feature = "diagnostic-traces")]
    mirror_row: usize,
}

#[derive(Clone, Copy)]
pub(super) enum SizedScoringPosition {
    Fixed(Option<Point>),
    Moving(SizedMovingPosition),
}

#[derive(Clone, Copy)]
pub(super) struct SizedScoringBox {
    pub(super) position: SizedScoringPosition,
    pub(super) size: Size,
}

impl SizedScoringView {
    pub(super) fn reset(
        &mut self,
        owner: &ArenaGraph,
        movement: impl Iterator<Item = (NodeId, Option<Point>, bool)>,
    ) {
        self.movers.clear();
        #[cfg(feature = "diagnostic-traces")]
        {
            self.positions.clear();
            self.verify = crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE")
                || crate::internal::trace_env_enabled("D2RS_VERIFY_SCORING_VIEW");
        }
        self.has_shared_points = false;
        for (node, _point, bound) in movement {
            let allocation = bound
                .then(|| owner.owner_bound_point_allocation(node))
                .flatten();
            let alias = allocation.and_then(|allocation| {
                self.has_shared_points = true;
                self.movers
                    .iter()
                    .find(|mover| mover.allocation == Some(allocation))
                    .map(|mover| mover.position)
            });
            // Lazy: with diagnostic-traces the default pushes a mirror row.
            #[allow(clippy::unnecessary_lazy_evaluations)]
            let position = alias.unwrap_or_else(|| SizedMovingPosition {
                node,
                bound,
                #[cfg(feature = "diagnostic-traces")]
                mirror_row: {
                    let row = self.positions.len();
                    if self.verify {
                        self.positions.push(_point);
                    }
                    row
                },
            });
            self.movers.push(SizedMover {
                node,
                allocation,
                position,
            });
        }
        self.root_size = owner.nodes[self.movers[0].node.0 as usize].rect.size;
        #[cfg(feature = "diagnostic-traces")]
        self.verify_positions(owner);
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn set_position(&mut self, index: usize, point: Option<Point>) {
        if self.verify {
            self.positions[self.movers[index].position.mirror_row] = point;
        }
    }

    pub(super) fn root_position(&self, owner: &ArenaGraph) -> Option<Point> {
        self.position(owner, SizedScoringPosition::Moving(self.movers[0].position))
    }

    pub(super) fn root_size(&self) -> Size {
        self.root_size
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verify_candidate(
        &self,
        owner: &ArenaGraph,
        root: NodeId,
        position: Option<Point>,
    ) {
        if self.verify {
            assert_eq!(point_bits(position), point_bits(owner.position(root)));
            let size = owner.nodes[root.0 as usize].rect.size;
            assert_eq!(self.root_size.width.to_bits(), size.width.to_bits());
            assert_eq!(self.root_size.height.to_bits(), size.height.to_bits());
            crate::internal::call_counts::count!(ScoringViewSizedCandidateVerified);
        }
    }

    pub(super) fn capture_box(
        &self,
        frame: &OwnerScoreFrame<'_>,
        node: NodeId,
    ) -> Result<SizedScoringBox, OwnerScoreError> {
        let (position, size) = frame.position_and_size(node)?;
        // A node outside the movement set can still share a moved TopLeft.
        let allocation = self
            .has_shared_points
            .then(|| frame.owner().owner_bound_point_allocation(node))
            .flatten();
        let mover = self.movers.iter().find(|mover| {
            mover.node == node || (allocation.is_some() && allocation == mover.allocation)
        });
        let position = mover.map_or(SizedScoringPosition::Fixed(position), |mover| {
            SizedScoringPosition::Moving(mover.position)
        });
        Ok(SizedScoringBox { position, size })
    }

    #[inline]
    pub(super) fn position(
        &self,
        owner: &ArenaGraph,
        position: SizedScoringPosition,
    ) -> Option<Point> {
        match position {
            SizedScoringPosition::Fixed(point) => point,
            SizedScoringPosition::Moving(mover) => {
                let live = if mover.bound {
                    owner.position(mover.node)
                } else {
                    owner.nodes[mover.node.0 as usize].position
                };
                #[cfg(feature = "diagnostic-traces")]
                if self.verify {
                    assert_eq!(
                        point_bits(live),
                        point_bits(self.positions[mover.mirror_row])
                    );
                }
                live
            }
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verification_enabled(&self) -> bool {
        self.verify
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verify_box(
        &self,
        frame: &OwnerScoreFrame<'_>,
        node: NodeId,
        geometry: SizedScoringBox,
    ) {
        if self.verify {
            let (position, size) = frame.position_and_size(node).unwrap();
            assert_eq!(
                point_bits(self.position(frame.owner(), geometry.position)),
                point_bits(position),
                "sized scoring view TopLeft for {node:?}",
            );
            assert_eq!(geometry.size.width.to_bits(), size.width.to_bits());
            assert_eq!(geometry.size.height.to_bits(), size.height.to_bits());
            crate::internal::call_counts::count!(ScoringViewSizedBoxVerified);
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verify_positions(&self, owner: &ArenaGraph) {
        if !self.verify || std::thread::panicking() {
            return;
        }
        for mover in &self.movers {
            assert_eq!(
                point_bits(self.positions[mover.position.mirror_row]),
                point_bits(owner.position(mover.node)),
                "sized scoring view journal TopLeft for {:?}",
                mover.node,
            );
        }
        crate::internal::call_counts::count!(ScoringViewSizedJournalVerified);
    }
}

#[cfg(feature = "diagnostic-traces")]
fn point_bits(position: Option<Point>) -> Option<(u64, u64)> {
    position.map(|point| (point.x.to_bits(), point.y.to_bits()))
}
