// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! v0.10.1 hierarchy_tracks.go.
use super::super::{channel_safety, simplify::orthogonal_segment_enters_node};
use super::{
    ArenaEdge, ArenaGraph, CORNER_RADIUS, EPSILON, EdgeId, Env, LabelPosition, MARKER_PITCH,
    MAX_ROUTE_STAGE_WORK_UNITS, NodeId, OWNER, Orientation, Point, Rect, RouteAtomicGuard,
    RouteStageError, RouteStageWork, RuntimeRouteContext, at, coord, descendant, edge_label_ink,
    edge_label_ink_at, edges, fan_endpoint, fan_face, has_arrow_to, install, labels, length,
    node_box, node_text_box, overlap_area, route, route_obstacles, route_stage_guard,
    same_direction, segments_meet, shape_rectangular, shortcut, side_range, sliding_port,
    text_clearance_gain, wall_transitions,
};
use crate::LayoutError;

pub(super) fn refine(graph: &mut ArenaGraph, seed: i64) -> Result<bool, LayoutError> {
    if shortcut::input_too_large(graph) {
        return Ok(false);
    }
    let stage = "SeparateHierarchyTracks";
    let mut changed = false;
    let result = route_stage_guard::run_atomic_route_stage_typed(
        graph,
        Some(OWNER),
        Some(&RuntimeRouteContext),
        stage,
        &[],
        &RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS),
        |graph, guard| {
            if route_obstacles(graph, guard)?.is_none() {
                return Ok(());
            }
            changed = separate_tracks(graph, guard)?;
            if let Some((top_left, bottom_right)) = graph.stage_graph_bounds() {
                let width = bottom_right.x - top_left.x;
                let height = bottom_right.y - top_left.y;
                if width > 30_000.0 || height > 30_000.0 {
                    return Err(RouteStageError::Kernel(LayoutError::StageDimensions {
                        stage,
                        width,
                        height,
                    }));
                }
            }
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok(changed),
        Err(error)
            if error.is_route_work_limit()
                || matches!(
                    error,
                    RouteStageError::Kernel(LayoutError::StageDimensions { .. })
                ) =>
        {
            Ok(false)
        }
        // Like refineSelectedRoutes, preserve the last complete drawing on
        // rejection and surface only caller cancellation.
        Err(error) => match error.into_layout_error(seed) {
            error @ (LayoutError::Cancelled | LayoutError::DeadlineExceeded) => Err(error),
            _ => Ok(false),
        },
    }
}

fn hierarchy_edge(graph: &ArenaGraph, edge: &ArenaEdge) -> bool {
    let source = &graph.nodes[edge.from.0 as usize].hierarchy;
    source.is_some()
        && source == &graph.nodes[edge.to.0 as usize].hierarchy
        && !edge.is_invisible()
        && !edge.has_table_column()
}

fn separate_tracks(
    graph: &mut ArenaGraph,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let inventory = edges(graph);
    let mut changed = false;
    for &id in &inventory {
        if !hierarchy_edge(graph, &graph.edge_records[id.0 as usize]) {
            continue;
        }
        changed |= straighten_parallel_track(graph, id, guard)?;
        let mut segment = 0;
        while segment + 1 < graph.edge_records[id.0 as usize].route.len() {
            if let Some(other) = coincident_track(graph, &inventory, id, segment, guard)? {
                changed |= open_track(graph, &inventory, id, segment, other, guard)?;
            }
            segment += 1;
        }
    }
    // Moving a bypass may open a straight lane visited earlier in the bundle.
    for &id in &inventory {
        if hierarchy_edge(graph, &graph.edge_records[id.0 as usize]) {
            changed |= straighten_parallel_track(graph, id, guard)?;
        }
    }
    Ok(changed)
}

fn coincident_track(
    graph: &ArenaGraph,
    inventory: &[EdgeId],
    id: EdgeId,
    segment: usize,
    guard: &RouteAtomicGuard<'_>,
) -> Result<Option<EdgeId>, RouteStageError> {
    let edge = &graph.edge_records[id.0 as usize];
    let points = route(graph, id);
    for (node, end_segment) in [(edge.from, 0), (edge.to, points.len() - 2)] {
        if segment != end_segment || !super::automatic_fan_face(graph, node) {
            continue;
        }
        let bounds = node_box(graph, node);
        let (tip, next) = fan_endpoint(edge, &points, node);
        let face = fan_face(bounds, tip, next);
        for other_id in graph.nodes[node.0 as usize].edges.read() {
            guard.step()?;
            if other_id == id {
                continue;
            }
            let other = &graph.edge_records[other_id.0 as usize];
            let marked = has_arrow_to(edge, node) && has_arrow_to(other, node);
            let differently_labeled = matches!((&edge.label, &other.label),
                (Some(a), Some(b)) if a.text != b.text);
            if !marked && !differently_labeled {
                continue;
            }
            let other_points = route(graph, other_id);
            let (other_tip, other_next) = fan_endpoint(other, &other_points, node);
            if tip == other_tip
                && face != Orientation::None
                && fan_face(bounds, other_tip, other_next) == face
            {
                return Ok(Some(other_id));
            }
        }
    }
    if segment == 0 || segment == points.len() - 2 {
        return Ok(None);
    }
    for &other_id in inventory {
        let other = &graph.edge_records[other_id.0 as usize];
        if shares_endpoint(edge, other) {
            continue;
        }
        for pair in other.route.read().windows(2) {
            guard.step()?;
            if channel_safety::overlap(points[segment], points[segment + 1], pair[0], pair[1])
                >= 2.0 * CORNER_RADIUS
            {
                return Ok(Some(other_id));
            }
        }
    }
    Ok(None)
}

fn shares_endpoint(edge: &ArenaEdge, other: &ArenaEdge) -> bool {
    edge.from == other.from || edge.from == other.to || edge.to == other.from || edge.to == other.to
}

fn open_track(
    graph: &mut ArenaGraph,
    inventory: &[EdgeId],
    id: EdgeId,
    segment: usize,
    conflict: EdgeId,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let old = route(graph, id);
    let edge = &graph.edge_records[id.0 as usize];
    let last = old.len() - 1;
    let x_axis = old[segment].x == old[segment + 1].x;
    let coordinate = coord(old[segment], x_axis);
    let mut best = None;
    let mut best_length = f64::INFINITY;
    for delta in [
        -MARKER_PITCH,
        MARKER_PITCH,
        -2.0 * MARKER_PITCH,
        2.0 * MARKER_PITCH,
    ] {
        let lane = coordinate + delta;
        if (segment == 0 && !sliding_port(graph, edge.from, old[0], x_axis, lane))
            || (segment + 1 == last && !sliding_port(graph, edge.to, old[last], x_axis, lane))
        {
            continue;
        }
        let mut points = old.clone();
        points[segment] = at(old[segment], x_axis, lane);
        points[segment + 1] = at(old[segment + 1], x_axis, lane);
        if (segment > 0
            && !same_direction(
                old[segment - 1],
                old[segment],
                points[segment - 1],
                points[segment],
            ))
            || (segment + 1 < last
                && !same_direction(
                    old[segment + 1],
                    old[segment + 2],
                    points[segment + 1],
                    points[segment + 2],
                ))
        {
            continue;
        }
        let candidate_length = length(&points);
        if candidate_length >= best_length {
            continue;
        }
        for caption in track_captions(edge) {
            let trial = TrackTrial {
                id,
                old: &old,
                points: &points,
                caption,
            };
            if safe_track(graph, inventory, trial, conflict, guard)? {
                best = Some((points, caption));
                best_length = candidate_length;
                break;
            }
        }
    }
    if let Some((points, caption)) = best {
        install_track(graph, id, &points, caption);
        return Ok(true);
    }
    let other = &graph.edge_records[conflict.0 as usize];
    if old.len() == 2
        && graph.nodes[edge.from.0 as usize].container == graph.nodes[edge.to.0 as usize].container
        && has_arrow_to(edge, edge.to)
        && super::automatic_fan_face(graph, edge.from)
        && super::automatic_fan_face(graph, edge.to)
        && edge.to == other.to
        && old[last] == other.route.point(other.route.len() - 1)
    {
        return exterior_bypass(graph, id, &old, guard);
    }
    Ok(false)
}

struct TrackTrial<'a> {
    id: EdgeId,
    old: &'a [Point],
    points: &'a [Point],
    caption: Option<LabelPosition>,
}

fn safe_track(
    graph: &ArenaGraph,
    inventory: &[EdgeId],
    trial: TrackTrial<'_>,
    conflict: EdgeId,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let edge = &graph.edge_records[trial.id.0 as usize];
    let (Some(old), Some(next)) = (
        edge_label_ink(edge, trial.old),
        edge_label_ink_at(edge, trial.points, trial.caption),
    ) else {
        return Ok(false);
    };
    if text_clearance_gain(&old, &next, &[]) < 0 {
        return Ok(false);
    }
    for endpoint in [edge.from, edge.to] {
        if has_arrow_to(edge, endpoint) {
            let (a, b) = fan_endpoint(edge, trial.old, endpoint);
            let (c, d) = fan_endpoint(edge, trial.points, endpoint);
            if length(&[c, d]) < MARKER_PITCH.min(length(&[a, b])) {
                return Ok(false);
            }
        }
    }
    for i in 1..trial.points.len() {
        guard.add(i as u64)?;
        for j in 1..i.saturating_sub(1) {
            if segments_meet(
                trial.points[i - 1],
                trial.points[i],
                trial.points[j - 1],
                trial.points[j],
            ) {
                return Ok(false);
            }
        }
    }
    for &node in &graph.node_order {
        guard.add((next.len() + 2 * graph.node_order.len()) as u64)?;
        let bounds = node_box(graph, node);
        let ancestor = node != edge.from
            && node != edge.to
            && (descendant(graph, edge.from, node) || descendant(graph, edge.to, node));
        if ancestor {
            let before = wall_transitions(graph, trial.old, node);
            if before.is_none()
                || before != wall_transitions(graph, trial.points, node)
                || !shape_rectangular(graph.nodes[node.0 as usize].shape)
            {
                return Ok(false);
            }
        }
        let record = &graph.nodes[node.0 as usize];
        let text = if record.label_position == LabelPosition::Unset {
            None
        } else {
            node_text_box(graph, node)
        };
        for (a, b) in next.iter().zip(&old) {
            if (ancestor
                && !a.shaft
                && ink_touches_frame(a.rect, bounds)
                && !ink_touches_frame(b.rect, bounds))
                || (!ancestor
                    && overlap_area(a.rect, bounds) > overlap_area(b.rect, bounds) + EPSILON)
                || text.is_some_and(|text| {
                    overlap_area(a.rect, text) > overlap_area(b.rect, text) + EPSILON
                })
                || record.has_icon
            {
                return Ok(false);
            }
        }
    }
    for &other_id in inventory {
        if trial.id == other_id {
            continue;
        }
        let other = &graph.edge_records[other_id.0 as usize];
        let points = route(graph, other_id);
        let Some(paint) = edge_label_ink(other, &points) else {
            return Ok(false);
        };
        guard.add((paint.len() * next.len()) as u64)?;
        for (a, b) in next.iter().zip(&old) {
            for ink in &paint {
                let before = overlap_area(b.rect, ink.rect);
                let allowed = if a.shaft && ink.shaft {
                    before.max(4.0)
                } else {
                    before
                };
                if overlap_area(a.rect, ink.rect) > allowed + EPSILON {
                    return Ok(false);
                }
            }
        }
        let can_cross = other_id == conflict && !shares_endpoint(edge, other);
        if !track_crossings_safe(trial.old, trial.points, &points, can_cross) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn track_crossings_safe(old: &[Point], next: &[Point], other: &[Point], can_cross: bool) -> bool {
    let (mut before, mut after) = (0, 0);
    let (mut before_interior, mut after_interior) = (0, 0);
    let (mut old_overlap, mut new_overlap) = (0.0, 0.0);
    for (a, b) in old.windows(2).zip(next.windows(2)) {
        for c in other.windows(2) {
            let previous = channel_safety::overlap(a[0], a[1], c[0], c[1]);
            let current = channel_safety::overlap(b[0], b[1], c[0], c[1]);
            if current > previous + EPSILON {
                return false;
            }
            old_overlap += previous;
            new_overlap += current;
            let (crossing, interior) = channel_safety::classify_crossing(a[0], a[1], c[0], c[1]);
            before += usize::from(crossing);
            before_interior += usize::from(interior);
            let (crossing, interior) = channel_safety::classify_crossing(b[0], b[1], c[0], c[1]);
            after += usize::from(crossing);
            after_interior += usize::from(interior);
        }
    }
    let allowance = usize::from(can_cross && old_overlap > 0.0 && new_overlap == 0.0);
    after <= before + allowance && after_interior <= before_interior + allowance
}

fn ink_touches_frame(ink: Rect, frame: Rect) -> bool {
    ink.overlaps(frame)
        && (ink.origin.x <= frame.origin.x + 1.0
            || ink.origin.y <= frame.origin.y + 1.0
            || ink.right() >= frame.right() - 1.0
            || ink.bottom() >= frame.bottom() - 1.0)
}

fn track_captions(edge: &ArenaEdge) -> impl Iterator<Item = Option<LabelPosition>> + use<> {
    use LabelPosition::*;
    let original = edge.label.as_ref().map(|label| label.position);
    let opposite = match original {
        Some(UnlockedTop) => Some(UnlockedBottom),
        Some(UnlockedBottom) => Some(UnlockedTop),
        Some(OutsideTopCenter) => Some(OutsideBottomCenter),
        Some(OutsideBottomCenter) => Some(OutsideTopCenter),
        Some(OutsideTopLeft) => Some(OutsideBottomLeft),
        Some(OutsideBottomLeft) => Some(OutsideTopLeft),
        Some(OutsideTopRight) => Some(OutsideBottomRight),
        Some(OutsideBottomRight) => Some(OutsideTopRight),
        _ => None,
    };
    [
        Some(original),
        opposite.filter(|_| !edge.label_position_fixed).map(Some),
    ]
    .into_iter()
    .flatten()
}

fn install_track(
    graph: &mut ArenaGraph,
    id: EdgeId,
    points: &[Point],
    caption: Option<LabelPosition>,
) {
    install(graph, id, points);
    if let Some(label) = &mut graph.edge_records[id.0 as usize].label {
        label.position = caption.expect("channel trial preserves caption presence");
    }
}

fn install_clear_track(
    graph: &mut ArenaGraph,
    id: EdgeId,
    points: &[Point],
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let edge = &graph.edge_records[id.0 as usize];
    let a = node_box(graph, edge.from);
    let b = node_box(graph, edge.to);
    if points.windows(2).any(|p| {
        orthogonal_segment_enters_node(a, p[0], p[1])
            || orthogonal_segment_enters_node(b, p[0], p[1])
    }) {
        return Ok(false);
    }
    let obstacles = shortcut::label_boxes_except(graph, guard, true, Some(id))?;
    let env = Env {
        graph,
        nodes: graph.node_order.clone(),
        edges: edges(graph),
        labels: &obstacles,
        guard,
    };
    'caption: for caption in track_captions(edge) {
        let Some(paint) = edge_label_ink_at(edge, points, caption) else {
            continue;
        };
        for (i, ink) in paint.iter().enumerate() {
            if ink.text {
                if ink.rect.overlaps(a) || ink.rect.overlaps(b) {
                    continue 'caption;
                }
                // A main caption on the edge may cover one segment of its own shaft.
                let mut own_shaft = i == 0 && caption.is_some_and(labels::is_on_edge);
                for (j, other) in paint.iter().enumerate() {
                    if i == j || !ink.rect.overlaps(other.rect) {
                        continue;
                    }
                    if own_shaft && other.shaft {
                        own_shaft = false;
                    } else {
                        continue 'caption;
                    }
                }
            }
            if !env.clear(ink.rect, edge.from, Some(edge.to), &[id])? {
                continue 'caption;
            }
        }
        install_track(graph, id, points, caption);
        return Ok(true);
    }
    Ok(false)
}

fn container_direction(graph: &ArenaGraph, node: NodeId) -> Orientation {
    let owner = graph.topology_node_owner(node).unwrap_or(OWNER);
    graph
        .owner_graph_direction_entry(owner, graph.active_node_container(node))
        .expect("direction on the selected layout")
        .unwrap_or(Orientation::None)
}

fn straighten_parallel_track(
    graph: &mut ArenaGraph,
    id: EdgeId,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let edge = &graph.edge_records[id.0 as usize];
    let (source, target) = (edge.from, edge.to);
    let (from, to) = (
        &graph.nodes[source.0 as usize],
        &graph.nodes[target.0 as usize],
    );
    if edge.route.len() <= 2
        || from.container != to.container
        || !super::automatic_fan_face(graph, source)
        || !super::automatic_fan_face(graph, target)
        || !from.edges.read().into_iter().any(|other| {
            let parallel = &graph.edge_records[other.0 as usize];
            other != id && source == parallel.from && target == parallel.to
        })
    {
        return Ok(false);
    }
    // automaticFanFace only admits rectangular leaves, so IsHorizontal cannot
    // be overridden by a SQL table here.
    let x_axis = !container_direction(graph, source).is_horizontal();
    let (a, b) = side_range(graph, source, x_axis);
    let (c, d) = side_range(graph, target, x_axis);
    let (lo, hi) = (a.max(c) + MARKER_PITCH / 2.0, b.min(d) - MARKER_PITCH / 2.0);
    if hi < lo {
        return Ok(false);
    }
    let (a, b) = side_range(graph, source, !x_axis);
    let (c, d) = side_range(graph, target, !x_axis);
    let (first, last) = if b < c {
        (b, c)
    } else if d < a {
        (a, d)
    } else {
        return Ok(false);
    };
    for lane in [lo.ceil(), hi.floor(), ((lo + hi) / 2.0).round()] {
        if (lo..=hi).contains(&lane)
            && install_clear_track(
                graph,
                id,
                &[
                    track_point(x_axis, lane, first),
                    track_point(x_axis, lane, last),
                ],
                guard,
            )?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn track_point(x_axis: bool, lane: f64, depth: f64) -> Point {
    if x_axis {
        Point { x: lane, y: depth }
    } else {
        Point { x: depth, y: lane }
    }
}

fn exterior_bypass(
    graph: &mut ArenaGraph,
    id: EdgeId,
    points: &[Point],
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let edge = &graph.edge_records[id.0 as usize];
    let (source, target) = (edge.from, edge.to);
    let x_axis = points[0].x == points[1].x;
    let (a, b) = side_range(graph, source, x_axis);
    let (c, d) = side_range(graph, target, x_axis);
    let u = coord(node_box(graph, source).center(), !x_axis);
    let v = coord(node_box(graph, target).center(), !x_axis);
    for (from, to, sign) in [(a, c, -1.0), (b, d, 1.0)] {
        for gap in [2.0 * MARKER_PITCH, 4.0 * MARKER_PITCH] {
            let lane = sign * ((sign * from).max(sign * to) + gap);
            let p = |side, depth| track_point(x_axis, side, depth);
            if install_clear_track(
                graph,
                id,
                &[p(from, u), p(lane, u), p(lane, v), p(to, v)],
                guard,
            )? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edge, EdgeArrows, Graph, Node, Size};

    fn point(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    fn ranked_graph(
        nodes: &[(f64, f64, f64, f64, i64)],
        connections: &[(u32, u32, &[Point])],
    ) -> ArenaGraph {
        let mut input = Graph::default();
        for (i, &(_, _, width, height, _)) in nodes.iter().enumerate() {
            input.add_node(Node::new(i.to_string(), Size { width, height }));
        }
        for &(from, to, _) in connections {
            let id = input.add_edge(Edge {
                source: NodeId(from),
                target: NodeId(to),
            });
            input.set_edge_arrows(
                id,
                EdgeArrows {
                    source: false,
                    target: true,
                },
            );
        }
        let mut graph = ArenaGraph::from_input(&input);
        graph.initialize_shared_topology();
        let hierarchy = graph.new_owner_hierarchy();
        let levels = graph.owner_hierarchy_levels(&hierarchy).unwrap();
        for (i, &(x, y, _, _, level)) in nodes.iter().enumerate() {
            let id = NodeId(i as u32);
            graph.set_position(id, point(x, y));
            graph
                .set_owner_node_hierarchy(id, Some(hierarchy.clone()))
                .unwrap();
            graph
                .write_owner_hierarchy_level(&levels, Some(id), level)
                .unwrap();
        }
        for (i, &(_, _, points)) in connections.iter().enumerate() {
            install(&graph, EdgeId(i as u32), points);
        }
        graph
    }

    #[test]
    fn unrelated_tracks_trade_a_shared_run_for_a_crossing_only_with_clearance() {
        // v0.10.1 hierarchy_tracks_test.go:
        // TestUnrelatedTracksCrossWithoutSharingAMiddleRun.
        let a = [
            point(24.0, 200.0),
            point(24.0, 100.0),
            point(244.0, 100.0),
            point(244.0, 40.0),
        ];
        let b = [
            point(84.0, 40.0),
            point(84.0, 100.0),
            point(314.0, 100.0),
            point(314.0, 200.0),
        ];
        let mut nodes = vec![
            (0.0, 200.0, 48.0, 40.0, 0),
            (220.0, 0.0, 48.0, 40.0, 1),
            (60.0, 0.0, 48.0, 40.0, 0),
            (290.0, 200.0, 48.0, 40.0, 1),
        ];
        for blocked in [false, true] {
            if blocked {
                nodes.extend([(150.0, 62.0, 26.0, 37.0, 0), (150.0, 101.0, 26.0, 37.0, 0)]);
            }
            let mut graph = ranked_graph(&nodes, &[(0, 1, &a), (2, 3, &b)]);
            assert_eq!(refine(&mut graph, 1).unwrap(), !blocked);
            let a = route(&graph, EdgeId(0));
            let b = route(&graph, EdgeId(1));
            let shared = channel_safety::overlap(a[1], a[2], b[1], b[2]);
            assert_eq!(shared, if blocked { 160.0 } else { 0.0 });
            if !blocked {
                assert!(
                    channel_safety::classify_crossing(a[1], a[2], b[0], b[1]).1
                        || channel_safety::classify_crossing(a[2], a[3], b[1], b[2]).1
                );
            }
        }
    }
}
