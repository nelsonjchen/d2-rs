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

/// Boxes grouped by the closed slabs of one axis, so that a segment constant
/// on that axis visits only the boxes whose extent contains its coordinate.
/// Slab `2k + 1` is the single coordinate `edges[k]`; slab `2k` is the open
/// gap below it, and the last slab the gap above every edge.
#[derive(Default)]
struct SlabIndex {
    /// Sorted distinct box extents on the axis.
    edges: Vec<f64>,
    /// Slab `s` lists `members[offsets[s]..offsets[s + 1]]`, in box order.
    offsets: Vec<u32>,
    members: Vec<u32>,
}

impl SlabIndex {
    /// The y and x indices of `boxes`, or None when an extent is not finite
    /// or overlapping boxes would make an index large.
    fn build_pair(boxes: &[SegmentBox]) -> Option<(Self, Self)> {
        let extents = boxes.iter().map(SegmentBox::extents).collect::<Vec<_>>();
        let by_y = Self::build(
            &extents
                .iter()
                .map(|extent| extent.map(|[_, _, top, bottom]| (top, bottom)))
                .collect::<Vec<_>>(),
        )?;
        let by_x = Self::build(
            &extents
                .iter()
                .map(|extent| extent.map(|[left, right, _, _]| (left, right)))
                .collect::<Vec<_>>(),
        )?;
        Some((by_y, by_x))
    }

    /// `extents[i]` is box i's closed `(low, high)` extent, `low <= high`, or
    /// None for a box no segment intersects.
    fn build(extents: &[Option<(f64, f64)>]) -> Option<Self> {
        let mut edges = Vec::with_capacity(extents.len() * 2);
        for &(low, high) in extents.iter().flatten() {
            if !low.is_finite() || !high.is_finite() || low > high {
                return None;
            }
            edges.push(low);
            edges.push(high);
        }
        edges.sort_by(f64::total_cmp);
        edges.dedup_by(|right, left| *right == *left);
        // Box (low, high) covers the slabs from its low edge's point slab to
        // its high edge's, the gaps between them included.
        let slab_range = |low: f64, high: f64| {
            (
                2 * edges.partition_point(|&edge| edge < low) + 1,
                2 * edges.partition_point(|&edge| edge < high) + 1,
            )
        };
        let slab_count = 2 * edges.len() + 1;
        let mut offsets = vec![0u32; slab_count + 1];
        let mut total = 0usize;
        for &(low, high) in extents.iter().flatten() {
            let (first, last) = slab_range(low, high);
            total += last - first + 1;
            for slab in first..=last {
                offsets[slab + 1] += 1;
            }
        }
        if total > 64 * extents.len() + 4096 {
            return None;
        }
        for slab in 0..slab_count {
            offsets[slab + 1] += offsets[slab];
        }
        let mut cursor = offsets.clone();
        let mut members = vec![0u32; total];
        for (index, extent) in extents.iter().enumerate() {
            let Some((low, high)) = *extent else {
                continue;
            };
            let (first, last) = slab_range(low, high);
            for slab in first..=last {
                members[cursor[slab] as usize] = index as u32;
                cursor[slab] += 1;
            }
        }
        Some(Self {
            edges,
            offsets,
            members,
        })
    }

    /// The boxes, in box order, whose closed extent contains finite `value`.
    fn candidates(&self, value: f64) -> &[u32] {
        let index = self.edges.partition_point(|&edge| edge < value);
        let slab = if self.edges.get(index) == Some(&value) {
            2 * index + 1
        } else {
            2 * index
        };
        &self.members[self.offsets[slab] as usize..self.offsets[slab + 1] as usize]
    }
}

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
    /// `boxes` by closed y and x extents, for horizontal and vertical edges.
    slabs: Option<(SlabIndex, SlabIndex)>,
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
            self.slabs = SlabIndex::build_pair(&self.boxes);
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
            // An axis-aligned edge can only hit the boxes whose closed extent
            // on the other axis contains its coordinate: segmentIntersectsBox
            // rejects every other box first. Test those, in box order.
            let [first, second] = points;
            let finite = [first.x, first.y, second.x, second.y]
                .iter()
                .all(|value| value.is_finite());
            let candidates = match &self.slabs {
                Some((by_y, _)) if finite && first.y == second.y => Some(by_y.candidates(first.y)),
                Some((_, by_x)) if finite && first.x == second.x => Some(by_x.candidates(first.x)),
                _ => None,
            };
            if let Some(candidates) = candidates {
                for &index in candidates {
                    if self.boxes[index as usize].intersects(first, second) {
                        self.pool.push(index);
                    }
                }
            } else {
                for (index, segment_box) in self.boxes.iter().enumerate() {
                    if segment_box.intersects(first, second) {
                        self.pool.push(index as u32);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Slab candidates find exactly the boxes a full scan finds, in order,
    /// for axis-aligned segments on, between and beyond every box edge.
    #[test]
    fn slab_candidates_match_full_scan() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |modulus: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % modulus
        };
        let mut boxes = Vec::new();
        for index in 0..60 {
            let origin = Point {
                x: next(40) as f64 * 5.0 - 100.0,
                y: next(40) as f64 * 5.0 - 100.0,
            };
            let size = crate::Size {
                width: next(8) as f64 * 5.0 - 5.0,
                height: next(8) as f64 * 5.0 - 5.0,
            };
            boxes.push(if index % 17 == 0 {
                SegmentBox::NEVER
            } else {
                SegmentBox::new(Rect { origin, size })
            });
        }
        boxes.push(SegmentBox::new(Rect {
            origin: Point { x: -0.0, y: -0.0 },
            size: crate::Size {
                width: 0.0,
                height: 10.0,
            },
        }));
        let (by_y, by_x) = SlabIndex::build_pair(&boxes).expect("finite boxes");
        let mut checked = 0;
        for step in -45..=45 {
            let value = step as f64 * 2.5;
            for (low, high) in [(-120.0, 120.0), (value - 7.5, value + 2.5), (0.0, 0.0)] {
                for (first, second, candidates) in [
                    (
                        Point { x: low, y: value },
                        Point { x: high, y: value },
                        by_y.candidates(value),
                    ),
                    (
                        Point { x: value, y: high },
                        Point { x: value, y: low },
                        by_x.candidates(value),
                    ),
                ] {
                    let full = (0..boxes.len() as u32)
                        .filter(|&index| boxes[index as usize].intersects(first, second))
                        .collect::<Vec<_>>();
                    let indexed = candidates
                        .iter()
                        .copied()
                        .filter(|&index| boxes[index as usize].intersects(first, second))
                        .collect::<Vec<_>>();
                    assert_eq!(indexed, full, "{first:?} {second:?}");
                    checked += full.len();
                }
            }
        }
        assert!(checked > 100, "{checked}");
        assert!(
            SlabIndex::build_pair(&[SegmentBox::new(Rect {
                origin: Point {
                    x: f64::INFINITY,
                    y: 0.0
                },
                size: crate::Size {
                    width: 1.0,
                    height: 1.0
                },
            })])
            .is_none()
        );
    }
}
