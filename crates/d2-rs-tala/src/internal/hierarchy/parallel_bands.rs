// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Parallel hierarchy bands from D2 v0.10.1 hierarchy/parallel_bands.go.
//!
//! Framed ranks share a transverse coordinate system when each frame's leaves
//! are independent. Contracting those frames before placement hides the lanes.

use super::limits::{Context, Error, WorkGuard};
use crate::{Direction, LabelPosition, NodeId, Point, ShapeKind};

const NODE_GAP: f64 = 20.0;
const MIN_ARROWHEAD_CLEARANCE: f64 = 20.0;
const MIN_PORT_CLEARANCE: f64 = 20.0;

struct Background;

impl Context for Background {
    fn done(&self) -> Option<bool> {
        None
    }
    fn error(&self) -> Option<super::limits::ContextError> {
        None
    }
}

#[derive(Clone, Copy)]
struct BandSpan {
    lo: usize,
    hi: usize,
}

fn flow_is_horizontal(graph: &super::ArenaGraph) -> bool {
    matches!(
        graph.directions.get(&None).copied(),
        Some(Direction::Left | Direction::Right)
    )
}

fn rectangular_carrier(shape: ShapeKind) -> bool {
    // Go ShapeType allows "" and SQUARE_TYPE. Rectangle is the default carrier;
    // Square is the GraphJSON rectangle. RealSquare is the unit-aspect shape.
    matches!(shape, ShapeKind::Rectangle | ShapeKind::Square)
}

fn label_is_outside(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::OutsideTopLeft
            | LabelPosition::OutsideTopCenter
            | LabelPosition::OutsideTopRight
            | LabelPosition::OutsideLeftTop
            | LabelPosition::OutsideLeftMiddle
            | LabelPosition::OutsideLeftBottom
            | LabelPosition::OutsideRightTop
            | LabelPosition::OutsideRightMiddle
            | LabelPosition::OutsideRightBottom
            | LabelPosition::OutsideBottomLeft
            | LabelPosition::OutsideBottomCenter
            | LabelPosition::OutsideBottomRight
    )
}

fn directed_endpoints(edge: &super::ArenaEdge) -> Option<(NodeId, NodeId)> {
    if edge.source_arrow == edge.target_arrow {
        return None;
    }
    if edge.source_arrow {
        Some((edge.to, edge.from))
    } else {
        Some((edge.from, edge.to))
    }
}

fn hierarchy_level(graph: &super::ArenaGraph, node: NodeId) -> Option<i64> {
    graph.nodes[node.0 as usize]
        .hierarchy
        .as_ref()
        .map(|membership| membership.level())
}

/// hierarchy/parallel_bands.go HasParallelBands.
pub(super) fn has_parallel_bands(graph: &super::ArenaGraph) -> bool {
    let frames = graph.containers.get(&None).unwrap_or_default();
    let edges = graph.member_edges().count();
    if frames.len() < 2 || graph.nodes.len() > 128 || edges > 256 || edges == 0 {
        return false;
    }
    let Some(first) = frames.first().copied() else {
        return false;
    };
    let Some(shared) = graph.nodes[first.0 as usize].hierarchy.clone() else {
        return false;
    };
    let mut levels = std::collections::BTreeSet::new();
    for frame in &frames {
        let node = &graph.nodes[frame.0 as usize];
        let children = graph.containers.get(&Some(*frame)).unwrap_or_default();
        if !node.is_container
            || children.is_empty()
            || node.hierarchy.as_ref() != Some(&shared)
            || !levels.insert(node.hierarchy.as_ref().map(|membership| membership.level()))
            || node.desired_width.is_some()
            || node.desired_height.is_some()
        {
            return false;
        }
    }
    for node in &graph.nodes {
        if node.fixed_top_left.is_some()
            || !node.nears.is_empty()
            || node.sequence.is_some()
            || node.cluster.is_some()
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || node.has_icon
            || !rectangular_carrier(node.shape)
        {
            return false;
        }
        if node.container.is_some()
            && (node.is_container
                || node.hierarchy.as_ref()
                    != graph.nodes[node.container.unwrap().0 as usize]
                        .hierarchy
                        .as_ref()
                || node.label_text_present && label_is_outside(node.label_position))
        {
            return false;
        }
    }
    let mut adjacent = 0;
    for edge in graph.member_edges() {
        let Some((from, to)) = directed_endpoints(edge) else {
            return false;
        };
        let (Some(from_container), Some(to_container)) = (
            graph.nodes[from.0 as usize].container,
            graph.nodes[to.0 as usize].container,
        ) else {
            return false;
        };
        let (Some(from_level), Some(to_level)) = (
            hierarchy_level(graph, from_container),
            hierarchy_level(graph, to_container),
        ) else {
            return false;
        };
        if from_level >= to_level
            || edge.is_invisible()
            || edge.is_curve
            || edge.label.is_some()
            || edge.has_table_column()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return false;
        }
        if to_level == from_level + 1 {
            adjacent += 1;
        }
    }
    adjacent > 0
}

fn transverse(graph: &super::ArenaGraph, node: NodeId, horizontal: bool) -> Option<(f64, f64)> {
    let position = graph.position(node)?;
    let size = graph.nodes[node.0 as usize].rect.size;
    if horizontal {
        Some((position.y, size.height))
    } else {
        Some((position.x, size.width))
    }
}

fn set_transverse(
    graph: &mut super::ArenaGraph,
    node: NodeId,
    start: f64,
    length: f64,
    horizontal: bool,
) {
    let position = graph.position(node).unwrap_or_default();
    if horizontal {
        graph.nodes[node.0 as usize].rect.size.height = length;
        graph.set_position(
            node,
            Point {
                x: position.x,
                y: start,
            },
        );
    } else {
        graph.nodes[node.0 as usize].rect.size.width = length;
        graph.set_position(
            node,
            Point {
                x: start,
                y: position.y,
            },
        );
    }
}

fn cmp_f64(left: f64, right: f64) -> i32 {
    match left.partial_cmp(&right) {
        Some(std::cmp::Ordering::Less) => -1,
        Some(std::cmp::Ordering::Greater) => 1,
        _ => 0,
    }
}

/// hierarchy/parallel_bands.go PlaceParallelBands.
///
/// Returns false when a grow trial does not enlarge any leaf, matching Go's
/// `return g` pointer check in ParallelBandCandidate.
pub(super) fn place_parallel_bands(
    graph: &mut super::ArenaGraph,
    grow: bool,
) -> Result<bool, Error> {
    let horizontal = flow_is_horizontal(graph);
    let mut frames = graph.containers.get(&None).unwrap_or_default();
    frames.sort_by(|left, right| {
        hierarchy_level(graph, *left)
            .unwrap_or(0)
            .cmp(&hierarchy_level(graph, *right).unwrap_or(0))
    });
    let mut cols = Vec::with_capacity(frames.len());
    let mut centers = vec![0.0f64; graph.nodes.len()];
    let mut leading_padding = 0.0f64;
    let mut trailing_padding = 0.0f64;
    let mut bands = 0usize;
    for frame in &frames {
        let mut leaves = graph.containers.get(&Some(*frame)).unwrap_or_default();
        if leaves.is_empty()
            || leaves
                .iter()
                .any(|leaf| transverse(graph, *leaf, horizontal).is_none())
        {
            return Ok(false);
        }
        leaves.sort_by(|left, right| {
            let a = transverse(graph, *left, horizontal).unwrap().0;
            let b = transverse(graph, *right, horizontal).unwrap().0;
            cmp_f64(a, b).cmp(&0)
        });
        let count = leaves.len();
        let (first, _) = transverse(graph, leaves[0], horizontal).unwrap();
        let (last, last_span) = transverse(graph, leaves[count - 1], horizontal).unwrap();
        let (top, extent) = transverse(graph, *frame, horizontal).unwrap_or((0.0, 0.0));
        leading_padding = leading_padding.max(first - top);
        trailing_padding = trailing_padding.max(top + extent - last - last_span);
        bands = bands.max(count);
        for (index, leaf) in leaves.iter().copied().enumerate() {
            centers[leaf.0 as usize] = (index as f64 + 0.5) / count as f64;
        }
        cols.push(leaves);
    }
    if frames.is_empty() || bands == 0 {
        return Ok(false);
    }
    let background = Background;
    let mut guard = WorkGuard::new(Some(&background), "Parallel hierarchy bands", 2_000_000)?;
    let mut neighbors = vec![Vec::new(); graph.nodes.len()];
    for edge in graph.member_edges() {
        let Some((from, to)) = directed_endpoints(edge) else {
            continue;
        };
        let (Some(from_container), Some(to_container)) = (
            graph.nodes[from.0 as usize].container,
            graph.nodes[to.0 as usize].container,
        ) else {
            continue;
        };
        if hierarchy_level(graph, to_container)
            == hierarchy_level(graph, from_container).map(|level| level + 1)
        {
            neighbors[from.0 as usize].push(to);
            neighbors[to.0 as usize].push(from);
        }
    }
    loop {
        let mut changed = false;
        for col in &mut cols {
            let mut index = 1;
            while index < col.len() {
                let a = col[index - 1];
                let b = col[index];
                let x = centers[a.0 as usize];
                let y = centers[b.0 as usize];
                let mut inversions = 0i32;
                let mut gain = 0.0;
                for &peer in &neighbors[a.0 as usize] {
                    gain +=
                        (x - centers[peer.0 as usize]).abs() - (y - centers[peer.0 as usize]).abs();
                    for &other in &neighbors[b.0 as usize] {
                        guard.step()?;
                        if graph.nodes[peer.0 as usize].container
                            != graph.nodes[other.0 as usize].container
                        {
                            continue;
                        }
                        inversions += cmp_f64(centers[peer.0 as usize], centers[other.0 as usize]);
                    }
                }
                for &peer in &neighbors[b.0 as usize] {
                    gain +=
                        (y - centers[peer.0 as usize]).abs() - (x - centers[peer.0 as usize]).abs();
                }
                if inversions > 0 || inversions == 0 && gain > 1e-8 {
                    col.swap(index - 1, index);
                    centers[a.0 as usize] = y;
                    centers[b.0 as usize] = x;
                    changed = true;
                }
                index += 1;
            }
        }
        if !changed {
            break;
        }
    }
    let mut spans = vec![BandSpan { lo: 0, hi: 0 }; graph.nodes.len()];
    let mut heights = vec![0.0f64; bands];
    for col in &cols {
        let count = col.len();
        for (index, &node) in col.iter().enumerate() {
            let from = ((index * bands) as f64 / count as f64).round() as usize;
            let to = (((index + 1) * bands) as f64 / count as f64).round() as usize;
            if to <= from || to > bands {
                return Ok(false);
            }
            spans[node.0 as usize] = BandSpan { lo: from, hi: to };
            let (_, span) = transverse(graph, node, horizontal).unwrap_or((0.0, 0.0));
            let per = (span - (to - from - 1) as f64 * NODE_GAP) / (to - from) as f64;
            for slot in from..to {
                heights[slot] = heights[slot].max(per.ceil());
            }
        }
    }
    let mut pos = vec![0.0; bands + 1];
    pos[0] = leading_padding;
    for (index, height) in heights.iter().copied().enumerate() {
        pos[index + 1] = pos[index] + height + NODE_GAP;
    }
    let base_center = |spans: &[BandSpan], node: NodeId| {
        let span = &spans[node.0 as usize];
        (pos[span.lo] + pos[span.hi] - NODE_GAP) / 2.0
    };
    let mut grew = false;
    for (frame_index, col) in cols.iter().enumerate() {
        let mut min_top = f64::INFINITY;
        let mut max_bottom = f64::NEG_INFINITY;
        for &node in col {
            let (_, mut span) = transverse(graph, node, horizontal).unwrap_or((0.0, 0.0));
            let center = base_center(&spans, node);
            let band = &spans[node.0 as usize];
            if grow
                && neighbors[node.0 as usize].len() > 1
                && (horizontal && graph.nodes[node.0 as usize].desired_height.is_none()
                    || !horizontal && graph.nodes[node.0 as usize].desired_width.is_none())
            {
                let mut need = span;
                for &peer in &neighbors[node.0 as usize] {
                    let other = &spans[peer.0 as usize];
                    if band.lo.max(other.lo) < band.hi.min(other.hi) {
                        need = need.max(
                            2.0 * (base_center(&spans, peer) - center).abs()
                                + MIN_ARROWHEAD_CLEARANCE,
                        );
                    }
                }
                let size = graph.nodes[node.0 as usize].rect.size;
                let full = (pos[band.hi] - pos[band.lo] - NODE_GAP)
                    .min(need)
                    .min(span + size.width.min(size.height));
                grew = grew || full > span;
                span = full;
            }
            let top = (center - span / 2.0).round();
            set_transverse(graph, node, top, span, horizontal);
            min_top = min_top.min(top);
            max_bottom = max_bottom.max(top + span);
        }
        set_transverse(
            graph,
            frames[frame_index],
            min_top - leading_padding,
            max_bottom - min_top + leading_padding + trailing_padding,
            horizontal,
        );
    }
    guard.finish()?;
    Ok(!grow || grew)
}

fn collinear_overlap(a: Point, b: Point, c: Point, d: Point) -> f64 {
    if a.x == b.x && c.x == d.x && a.x == c.x {
        return 0.0f64.max(a.y.max(b.y).min(c.y.max(d.y)) - a.y.min(b.y).max(c.y.min(d.y)));
    }
    if a.y == b.y && c.y == d.y && a.y == c.y {
        return 0.0f64.max(a.x.max(b.x).min(c.x.max(d.x)) - a.x.min(b.x).max(c.x.min(d.x)));
    }
    0.0
}

/// routing/nested_channels.go UnrelatedSharedPairs.
pub(super) fn unrelated_shared_pairs(graph: &super::ArenaGraph) -> Result<i64, Error> {
    let background = Background;
    let mut guard = WorkGuard::new(Some(&background), "Unrelated shared pairs", 2_000_000)?;
    let edges = graph.member_edge_indices().collect::<Vec<_>>();
    let mut count = 0i64;
    for (index, &left) in edges.iter().enumerate() {
        let left_edge = &graph.edge_records[left];
        for &right in &edges[index + 1..] {
            guard.step()?;
            let right_edge = &graph.edge_records[right];
            if left_edge.is_invisible()
                || right_edge.is_invisible()
                || left_edge.is_curve
                || right_edge.is_curve
                || left_edge.from == right_edge.from
                || left_edge.from == right_edge.to
                || left_edge.to == right_edge.from
                || left_edge.to == right_edge.to
            {
                continue;
            }
            let mut shared = false;
            let left_len = left_edge.route.len();
            let right_len = right_edge.route.len();
            for left_index in 1..left_len {
                if shared {
                    break;
                }
                for right_index in 1..right_len {
                    guard.step()?;
                    if collinear_overlap(
                        left_edge.route.point(left_index - 1),
                        left_edge.route.point(left_index),
                        right_edge.route.point(right_index - 1),
                        right_edge.route.point(right_index),
                    ) >= MIN_PORT_CLEARANCE
                    {
                        shared = true;
                        break;
                    }
                }
            }
            if shared {
                count += 1;
            }
        }
    }
    guard.finish()?;
    Ok(count)
}

pub(super) fn band_connections(graph: &super::ArenaGraph) -> (i64, i64) {
    let mut straight = 0i64;
    let mut bends = 0i64;
    for edge in graph.member_edges() {
        let points = edge.route.len();
        if points == 2 {
            straight += 1;
        }
        bends += (points as i64 - 2).max(0);
    }
    (straight, bends)
}

/// A resized leaf must sit on a connection that became straight at that size.
pub(super) fn band_growth_earned(fixed: &super::ArenaGraph, expanded: &super::ArenaGraph) -> bool {
    let mut gained = vec![false; expanded.nodes.len()];
    let fixed_edges = fixed.member_edge_indices().collect::<Vec<_>>();
    let expanded_edges = expanded.member_edge_indices().collect::<Vec<_>>();
    if fixed_edges.len() != expanded_edges.len() {
        return false;
    }
    for (index, &edge) in expanded_edges.iter().enumerate() {
        let expanded_edge = &expanded.edge_records[edge];
        let fixed_edge = &fixed.edge_records[fixed_edges[index]];
        if expanded_edge.route.len() == 2 && fixed_edge.route.len() > 2 {
            gained[expanded_edge.from.0 as usize] = true;
            gained[expanded_edge.to.0 as usize] = true;
        }
    }
    for (index, node) in expanded.nodes.iter().enumerate() {
        let baseline = &fixed.nodes[index];
        if !node.is_container
            && (node.rect.size.width > baseline.rect.size.width
                || node.rect.size.height > baseline.rect.size.height)
            && !gained[index]
        {
            return false;
        }
    }
    true
}
