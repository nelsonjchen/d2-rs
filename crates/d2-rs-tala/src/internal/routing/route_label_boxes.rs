// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Go's routeLabelBoxes (route_label_boxes.go): the node-label obstacles of
//! one router's searches, with each OVG edge's hits computed once.
//!
//! Every search avoids the label boxes of every labelled node except the
//! routed edge's endpoints. The hit list of an OVG edge is computed once over
//! all labelled nodes and filtered per search, instead of testing every box
//! again on every hop.

use super::route_geometry::SegmentBox;
use super::*;

#[derive(Clone, Copy)]
struct HitSpan {
    start: u32,
    /// u32::MAX until computed.
    count: u32,
    /// The endpoints the span was computed for. A span is reused only while
    /// the edge's live endpoints are bit-identical.
    points: [Point; 2],
}

const UNCOMPUTED: HitSpan = HitSpan {
    start: 0,
    count: u32::MAX,
    points: [Point { x: 0.0, y: 0.0 }; 2],
};

#[derive(Default)]
pub(super) struct RouteLabelBoxes {
    /// Every labelled node's label box (endpoints included) in storage-ID
    /// order, the order the search inventory adds their costs in.
    nodes: Vec<(NodeId, Rect)>,
    boxes: Vec<SegmentBox>,
    /// Indexed by static OVG edge id.
    spans: Vec<HitSpan>,
    pool: Vec<u32>,
    /// Per search: whether `nodes[i]` is one of the search's charged boxes.
    included: Vec<bool>,
    /// Per search: the number of boxes each hop charges.
    charged: u64,
    /// The edge whose search inventory `included` describes.
    search_edge: Option<usize>,
}

fn same_rect(left: &Rect, right: &Rect) -> bool {
    left.origin.x.to_bits() == right.origin.x.to_bits()
        && left.origin.y.to_bits() == right.origin.y.to_bits()
        && left.size.width.to_bits() == right.size.width.to_bits()
        && left.size.height.to_bits() == right.size.height.to_bits()
}

fn same_points(left: &[Point; 2], right: &[Point; 2]) -> bool {
    left.iter().zip(right).all(|(left, right)| {
        left.x.to_bits() == right.x.to_bits() && left.y.to_bits() == right.y.to_bits()
    })
}

impl RouteLabelBoxes {
    /// Forget the current search's inventory; hops then take the uncached
    /// scan.
    pub(super) fn end_search(&mut self) {
        self.search_edge = None;
    }

    /// Adopt a completed search inventory: `search_rects` is the search's
    /// `node_label_rects` (storage-ID order, endpoints already removed).
    pub(super) fn begin_search(
        &mut self,
        graph: &ArenaGraph,
        edge_index: usize,
        search_rects: &[(NodeId, Rect)],
        static_edge_count: usize,
    ) {
        self.search_edge = None;
        let edge = &graph.edge_records[edge_index];
        // The endpoints' own boxes complete the router-wide inventory. They
        // are computed exactly as the search computes every other box.
        let mut endpoint_rects = Vec::with_capacity(2);
        for &node_id in &graph.node_order {
            let node = &graph.nodes[node_id.0 as usize];
            if (node.input_id == edge.from || node.input_id == edge.to)
                && node.label_text_present
                && let Some(rect) =
                    crate::internal::labels::positioned_node_label_rect(graph, node.input_id)
            {
                endpoint_rects.push((node_id, rect));
            }
        }
        endpoint_rects.sort_by_key(|(node, _)| node.0);
        endpoint_rects.dedup_by_key(|(node, _)| node.0);
        let mut full = Vec::with_capacity(search_rects.len() + endpoint_rects.len());
        let mut included = Vec::with_capacity(full.capacity());
        let (mut left, mut right) = (search_rects.iter().peekable(), endpoint_rects.iter());
        let mut next_endpoint = right.next();
        loop {
            match (left.peek(), next_endpoint) {
                (Some(&&(node, rect)), Some(&(endpoint, endpoint_rect))) => {
                    if node.0 < endpoint.0 {
                        full.push((node, rect));
                        included.push(true);
                        left.next();
                    } else if endpoint.0 < node.0 {
                        full.push((endpoint, endpoint_rect));
                        included.push(false);
                        next_endpoint = right.next();
                    } else {
                        // An endpoint the search still charges: its own box.
                        full.push((node, rect));
                        included.push(true);
                        left.next();
                        next_endpoint = right.next();
                    }
                }
                (Some(&&(node, rect)), None) => {
                    full.push((node, rect));
                    included.push(true);
                    left.next();
                }
                (None, Some(&(endpoint, endpoint_rect))) => {
                    full.push((endpoint, endpoint_rect));
                    included.push(false);
                    next_endpoint = right.next();
                }
                (None, None) => break,
            }
        }
        // The search's scan also skips a box whose storage ID is an endpoint.
        for (flag, (node, _)) in included.iter_mut().zip(&full) {
            if *node == edge.from || *node == edge.to {
                *flag = false;
            }
        }
        let unchanged = full.len() == self.nodes.len()
            && full
                .iter()
                .zip(&self.nodes)
                .all(|(left, right)| left.0 == right.0 && same_rect(&left.1, &right.1));
        if !unchanged {
            self.boxes = full
                .iter()
                .map(|(_, rect)| SegmentBox::new(*rect))
                .collect();
            self.nodes = full;
            self.pool.clear();
            self.spans.clear();
        }
        if self.spans.len() < static_edge_count {
            self.spans.resize(static_edge_count, UNCOMPUTED);
        }
        self.charged = included.iter().filter(|flag| **flag).count() as u64;
        self.included = included;
        self.search_edge = Some(edge_index);
    }

    /// Whether the cached inventory describes `edge_index`'s search.
    pub(super) fn serves(&self, edge_index: usize) -> bool {
        self.search_edge == Some(edge_index)
    }

    /// The steps one hop charges: one per box the search scans.
    pub(super) fn charged(&self) -> u64 {
        self.charged
    }

    /// Add `turn_cost` once per box of this search that OVG edge `id`, with
    /// live endpoints `points`, intersects, in box order.
    pub(super) fn add_hit_costs(
        &mut self,
        id: usize,
        points: [Point; 2],
        mut cost: f64,
        turn_cost: f64,
    ) -> f64 {
        if id >= self.spans.len() {
            self.spans.resize(id + 1, UNCOMPUTED);
        }
        let span = self.spans[id];
        let span = if span.count != u32::MAX && same_points(&span.points, &points) {
            span
        } else {
            let start = self.pool.len();
            for (index, segment_box) in self.boxes.iter().enumerate() {
                if segment_box.intersects(points[0], points[1]) {
                    self.pool.push(index as u32);
                }
            }
            let span = HitSpan {
                start: start as u32,
                count: (self.pool.len() - start) as u32,
                points,
            };
            self.spans[id] = span;
            span
        };
        let start = span.start as usize;
        for &hit in &self.pool[start..start + span.count as usize] {
            if self.included[hit as usize] {
                cost += turn_cost;
            }
        }
        cost
    }
}
