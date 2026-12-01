// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Nested channel routing from routing/nested_channels.go.
//!
//! `route_nested_channels` is `RouteNestedChannels`. A clearance failure leaves
//! that boundary's existing routes in place, matching Go's early `return nil`.
//! A shared-face channel that hits a movable title tries to relocate it; if any
//! title cannot move, that boundary keeps its original routes.

use super::paint::standard_stroke;
use super::simplify::orthogonal_segment_enters_node;
use crate::internal::{ArenaGraph, RoutePoints, labels};
use crate::{Direction, LabelPosition, NodeId, Point, Rect, ShapeKind, Size};

const MIN_PORT_CLEARANCE: f64 = 20.0;
const FAN_MARKER_PITCH: f64 = 16.0;

#[derive(Clone, Copy)]
struct FlowPoint {
    x: f64,
    y: f64,
}

#[derive(Clone)]
struct Track {
    edge: usize,
    from: NodeId,
    to: NodeId,
    dir: Direction,
    start: FlowPoint,
    end: FlowPoint,
    from_port: FlowPoint,
    to_port: FlowPoint,
    from_slot: [f64; 2],
    to_slot: [f64; 2],
    channel: f64,
    shared_face: bool,
}

fn select_tracks(graph: &ArenaGraph) -> Vec<Vec<Track>> {
    let mut order = Vec::new();
    let mut groups: Vec<Vec<Track>> = Vec::new();
    for edge in graph.edge_order.read() {
        let record = &graph.edge_records[edge.0 as usize];
        let Some((from, to)) = directed_endpoints(record) else {
            continue;
        };
        if record.is_curve
            || record.is_invisible()
            || record.has_table_column()
            || record.label.is_some()
            || record.source_arrowhead_label.is_some()
            || record.target_arrowhead_label.is_some()
            || graph.nodes[from.0 as usize].container == graph.nodes[to.0 as usize].container
            || !automatic_fan_face(graph, from)
            || !automatic_fan_face(graph, to)
        {
            continue;
        }
        let parent = nearest_shared_ancestor(graph, from, to);
        let left = scope_child(graph, from, parent);
        let right = scope_child(graph, to, parent);
        if left == right {
            continue;
        }
        let (Some(left_rank), Some(right_rank)) = (
            graph.nodes[left.0 as usize].hierarchy.as_ref(),
            graph.nodes[right.0 as usize].hierarchy.as_ref(),
        ) else {
            continue;
        };
        if left_rank.id != right_rank.id
            || left_rank.scope != right_rank.scope
            || right_rank.level() != left_rank.level() + 1
        {
            continue;
        }
        let dir = scope_direction(graph, parent);
        let key = (parent, left_rank.id, left_rank.scope, left_rank.level());
        let slot = order
            .iter()
            .position(|seen| *seen == key)
            .unwrap_or_else(|| {
                order.push(key);
                groups.push(Vec::new());
                order.len() - 1
            });
        let (Some(from_box), Some(to_box), Some(left_box), Some(right_box)) = (
            node_box(graph, from),
            node_box(graph, to),
            node_box(graph, left),
            node_box(graph, right),
        ) else {
            continue;
        };
        groups[slot].push(Track {
            edge: edge.0 as usize,
            from,
            to,
            dir,
            start: face(left_box.0, left_box.1, dir, true, 0.5),
            end: face(right_box.0, right_box.1, dir, false, 0.5),
            from_port: face(from_box.0, from_box.1, dir, true, 0.5),
            to_port: face(to_box.0, to_box.1, dir, false, 0.5),
            from_slot: [0.0, 0.0],
            to_slot: [0.0, 0.0],
            channel: 0.0,
            shared_face: false,
        });
    }
    groups.retain(|group| !group.is_empty());
    groups
}

/// `RouteNestedChannels`. A clearance failure leaves that boundary's existing
/// routes in place. Shared-face title hits are relocated when a top slot is clear.
pub(in crate::internal) fn route_nested_channels(
    graph: &mut ArenaGraph,
    align_ports: bool,
    frames: &[NodeId],
) {
    let mut labels = label_obstacles(graph, frames);
    for tracks in select_tracks(graph) {
        let Some((routes, blocked)) = channel_routes(graph, &tracks, align_ports, &labels) else {
            continue;
        };
        let previous = routes
            .iter()
            .map(|(edge, _)| (*edge, graph.edge_records[*edge].route.clone()))
            .collect::<Vec<_>>();
        for (edge, points) in &routes {
            graph.edge_records[*edge]
                .route
                .replace(RoutePoints::literal(points));
        }
        if !commit_titles(graph, &blocked, &mut labels) {
            for (edge, route) in previous {
                graph.edge_records[edge].route = route;
            }
        }
    }
}

fn channel_routes(
    graph: &ArenaGraph,
    tracks: &[Track],
    align_ports: bool,
    labels: &[(Rect, Option<NodeId>)],
) -> Option<(Vec<(usize, Vec<Point>)>, Vec<usize>)> {
    let mut tracks = tracks.to_vec();
    assign_ports(graph, &mut tracks, true);
    assign_ports(graph, &mut tracks, false);
    for track in &mut tracks {
        let lo = track.from_slot[0].max(track.to_slot[0]);
        let hi = track.from_slot[1].min(track.to_slot[1]);
        if lo <= hi {
            let y = hi.min(lo.max((track.from_port.y + track.to_port.y) / 2.0));
            track.from_port.y = y;
            track.to_port.y = y;
        }
    }
    if align_ports {
        align_nested_ports(graph, &mut tracks);
    }
    let mut low = f64::NEG_INFINITY;
    let mut high = f64::INFINITY;
    for track in &tracks {
        low = low.max(track.start.x);
        high = high.min(track.end.x);
    }
    if high - low < 2.0 * MIN_PORT_CLEARANCE {
        return None;
    }
    tracks.sort_by(|left, right| {
        let left = left.to_port.y - left.from_port.y;
        let right = right.to_port.y - right.from_port.y;
        left.partial_cmp(&right)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let span = high - low;
    let slots = tracks.len() as f64 + 1.0;
    for (index, track) in tracks.iter_mut().enumerate() {
        track.channel = low + span * (index as f64 + 1.0) / slots;
    }
    reduce_channel_crossings(&mut tracks);
    if !compact_channels(&mut tracks, low, high) {
        return None;
    }
    let routes = tracks
        .iter()
        .map(|track| {
            let mut flow = vec![track.from_port];
            if track.from_port.y != track.to_port.y {
                flow.push(FlowPoint {
                    x: track.channel,
                    y: track.from_port.y,
                });
                flow.push(FlowPoint {
                    x: track.channel,
                    y: track.to_port.y,
                });
            }
            flow.push(track.to_port);
            let mut points = flow
                .into_iter()
                .map(|point| from_flow(point, track.dir))
                .collect::<Vec<_>>();
            if graph.edge_records[track.edge].from != track.from {
                points.reverse();
            }
            (track.edge, points)
        })
        .collect::<Vec<_>>();
    let blocked = polylines_clear(graph, &tracks, &routes, labels)?;
    Some((routes, blocked))
}

fn reduce_channel_crossings(tracks: &mut [Track]) {
    for i in 1..tracks.len() {
        let mut j = i;
        while j > 0 {
            let before = pair_crossings(&tracks[j - 1], &tracks[j]);
            let left = tracks[j - 1].channel;
            let right = tracks[j].channel;
            tracks[j - 1].channel = right;
            tracks[j].channel = left;
            if pair_crossings(&tracks[j - 1], &tracks[j]) >= before {
                tracks[j - 1].channel = left;
                tracks[j].channel = right;
                break;
            }
            tracks.swap(j - 1, j);
            j -= 1;
        }
    }
}

fn pair_crossings(a: &Track, b: &Track) -> i32 {
    let between =
        |value: f64, left: f64, right: f64| value > left.min(right) && value < left.max(right);
    let mut hits = 0;
    let mut left = a;
    let mut right = b;
    for _ in 0..2 {
        if between(left.from_port.y, right.from_port.y, right.to_port.y)
            && between(right.channel, left.from_port.x, left.channel)
        {
            hits += 1;
        }
        if between(left.to_port.y, right.from_port.y, right.to_port.y)
            && between(right.channel, left.channel, left.to_port.x)
        {
            hits += 1;
        }
        std::mem::swap(&mut left, &mut right);
    }
    hits
}

fn compact_channels(tracks: &mut [Track], low: f64, high: f64) -> bool {
    const STROKE_CLEARANCE: f64 = 2.0;
    let overlaps = |left: &Track, right: &Track| {
        let left_lo = left.from_port.y.min(left.to_port.y);
        let left_hi = left.from_port.y.max(left.to_port.y);
        let right_lo = right.from_port.y.min(right.to_port.y);
        let right_hi = right.from_port.y.max(right.to_port.y);
        left_lo < left_hi
            && right_lo < right_hi
            && left_lo.max(right_lo) - left_hi.min(right_hi) < STROKE_CLEARANCE
    };
    let mut lower = vec![0i32; tracks.len()];
    let mut channels = 1i32;
    for index in 0..tracks.len() {
        for earlier in 0..index {
            if overlaps(&tracks[index], &tracks[earlier]) {
                lower[index] = lower[index].max(lower[earlier] + 1);
            }
        }
        channels = channels.max(lower[index] + 1);
    }
    let step = (high - low) / (channels as f64 + 1.0);
    if step < STROKE_CLEARANCE {
        return false;
    }
    let mut upper = vec![0i32; tracks.len()];
    for index in (0..tracks.len()).rev() {
        upper[index] = channels - 1;
        for later in (index + 1)..tracks.len() {
            if overlaps(&tracks[index], &tracks[later]) {
                upper[index] = upper[index].min(upper[later] - 1);
            }
        }
        tracks[index].channel = low + (1.0 + (lower[index] + upper[index]) as f64 / 2.0) * step;
    }
    true
}

fn polylines_clear(
    graph: &ArenaGraph,
    tracks: &[Track],
    routes: &[(usize, Vec<Point>)],
    labels: &[(Rect, Option<NodeId>)],
) -> Option<Vec<usize>> {
    let planned = tracks.iter().map(|track| track.edge).collect::<Vec<_>>();
    let mut markers = Vec::new();
    for (track, (_, points)) in tracks.iter().zip(routes) {
        if points.len() < 2 {
            return None;
        }
        for node in [track.from, track.to] {
            let at_start = graph.edge_records[track.edge].from == node;
            let (tip, next) = if at_start {
                (points[0], points[1])
            } else {
                (points[points.len() - 1], points[points.len() - 2])
            };
            match marker_box(&graph.edge_records[track.edge], node, tip, next) {
                Ok(Some(marker)) => {
                    if markers.iter().any(|other| marker.overlaps(*other)) {
                        return None;
                    }
                    markers.push(marker);
                }
                Ok(None) => {}
                Err(()) => return None,
            }
            for other in graph.nodes[node.0 as usize].edges.read() {
                let other_index = other.0 as usize;
                if planned.contains(&other_index) {
                    continue;
                }
                let other_edge = &graph.edge_records[other_index];
                let existing = other_edge.route.read();
                if existing.len() < 2 {
                    continue;
                }
                let port = if other_edge.from == node {
                    existing[0]
                } else if other_edge.to == node {
                    existing[existing.len() - 1]
                } else {
                    continue;
                };
                let dx = tip.x - port.x;
                let dy = tip.y - port.y;
                if (dx * dx + dy * dy).sqrt() < MIN_PORT_CLEARANCE / 2.0 {
                    return None;
                }
            }
        }
    }
    let mut blocked = Vec::new();
    for (track, (_, points)) in tracks.iter().zip(routes) {
        for index in 0..graph.nodes.len() {
            let obstacle = NodeId(index as u32);
            if graph.is_descendant_of_scope(track.from, Some(obstacle))
                || graph.is_descendant_of_scope(track.to, Some(obstacle))
            {
                continue;
            }
            let Some((origin, size)) = node_box(graph, obstacle) else {
                continue;
            };
            let rect = Rect { origin, size };
            if points
                .windows(2)
                .any(|segment| orthogonal_segment_enters_node(rect, segment[0], segment[1]))
            {
                return None;
            }
        }
        for (index, (label, owner)) in labels.iter().enumerate() {
            if points
                .windows(2)
                .any(|segment| orthogonal_segment_enters_node(*label, segment[0], segment[1]))
            {
                if owner.is_some() && track.shared_face {
                    if !blocked.contains(&index) {
                        blocked.push(index);
                    }
                    continue;
                }
                return None;
            }
        }
    }
    Some(blocked)
}

fn assign_ports(graph: &ArenaGraph, tracks: &mut [Track], outgoing: bool) {
    let mut nodes = Vec::new();
    for track in tracks.iter() {
        let node = if outgoing { track.from } else { track.to };
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    for node in nodes {
        let mut group = tracks
            .iter()
            .enumerate()
            .filter(|(_, track)| if outgoing { track.from } else { track.to } == node)
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        group.sort_by(|&left, &right| {
            let left = opposite_center(graph, &tracks[left], outgoing);
            let right = opposite_center(graph, &tracks[right], outgoing);
            left.partial_cmp(&right)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if group.len() > 1 {
            for &index in &group {
                tracks[index].shared_face = true;
            }
        }
        let Some(origin_size) = node_box(graph, node) else {
            continue;
        };
        let dir = tracks[group[0]].dir;
        let span = face(origin_size.0, origin_size.1, dir, outgoing, 1.0).y
            - face(origin_size.0, origin_size.1, dir, outgoing, 0.0).y;
        let mut step = 1.0 / (group.len() as f64 + 1.0);
        let mut margin = MIN_PORT_CLEARANCE / 4.0;
        if !outgoing
            && group.len() > 1
            && step * span < FAN_MARKER_PITCH
            && span >= group.len() as f64 * FAN_MARKER_PITCH
        {
            step = step.max(FAN_MARKER_PITCH / span);
            margin = FAN_MARKER_PITCH / 2.0;
        }
        let last = group.len() - 1;
        for (rank, index) in group.into_iter().enumerate() {
            let center = 0.5 + (rank as f64 - (last as f64) / 2.0) * step;
            let port = face(origin_size.0, origin_size.1, dir, outgoing, center);
            let mut lo = face(
                origin_size.0,
                origin_size.1,
                dir,
                outgoing,
                center - step / 2.0,
            )
            .y;
            let mut hi = face(
                origin_size.0,
                origin_size.1,
                dir,
                outgoing,
                center + step / 2.0,
            )
            .y;
            if rank == 0 {
                lo = face(origin_size.0, origin_size.1, dir, outgoing, 0.0).y;
            }
            if rank == last {
                hi = face(origin_size.0, origin_size.1, dir, outgoing, 1.0).y;
            }
            let inset = ((hi - lo) / 2.0).min(margin);
            let slot = [lo + inset, hi - inset];
            if outgoing {
                tracks[index].from_port = port;
                tracks[index].from_slot = slot;
            } else {
                tracks[index].to_port = port;
                tracks[index].to_slot = slot;
            }
        }
    }
}

fn opposite_center(graph: &ArenaGraph, track: &Track, outgoing: bool) -> f64 {
    let node = if outgoing { track.to } else { track.from };
    node_box(graph, node)
        .map(|(origin, size)| face(origin, size, track.dir, !outgoing, 0.5).y)
        .unwrap_or(0.0)
}

fn label_obstacles(graph: &ArenaGraph, frames: &[NodeId]) -> Vec<(Rect, Option<NodeId>)> {
    let mut boxes = Vec::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.is_invisible {
            continue;
        }
        let id = NodeId(index as u32);
        if node.label_position != LabelPosition::Unset
            && let Some(rect) = labels::positioned_node_label_rect(graph, id)
        {
            let owner = (node.is_container && !node.label_position_fixed && frames.contains(&id))
                .then_some(id);
            boxes.push((rect, owner));
        }
        if node.has_icon
            && node.shape != ShapeKind::Image
            && let Some(rect) = labels::positioned_icon_label_rect(graph, id)
        {
            boxes.push((rect, None));
        }
    }
    for edge in graph.edge_order.read() {
        let record = &graph.edge_records[edge.0 as usize];
        if record.is_invisible() || record.route.len() < 2 {
            continue;
        }
        if let Some(label) = &record.label
            && label.position != LabelPosition::Unset
            && let Some(mut rect) = labels::label_rect(record, label.position, label.percentage)
        {
            let (pad_x, pad_y) = if record
                .style
                .fill
                .as_ref()
                .is_some_and(|fill| !fill.is_empty())
            {
                (4.0, 3.0)
            } else {
                (2.0, 0.0)
            };
            rect.origin.x -= pad_x;
            rect.origin.y -= pad_y;
            rect.size.width += 2.0 * pad_x;
            rect.size.height += 2.0 * pad_y;
            boxes.push((rect, None));
        }
        for target in [false, true] {
            if let Some(rect) =
                labels::arrowhead_label_rect_for_route(record, &record.route.read(), target)
            {
                boxes.push((rect, None));
            }
        }
    }
    boxes
}

fn marker_box(
    edge: &crate::internal::ArenaEdge,
    node: NodeId,
    tip: Point,
    next: Point,
) -> Result<Option<Rect>, ()> {
    if !standard_stroke(edge.style.stroke_width.as_deref()) {
        return Err(());
    }
    let target = node != edge.from;
    let name = if target {
        &edge.target_arrowhead
    } else {
        &edge.source_arrowhead
    };
    let enabled = if target {
        edge.target_arrow
    } else {
        edge.source_arrow
    };
    match name
        .as_deref()
        .unwrap_or(if enabled { "triangle" } else { "none" })
    {
        "" | "none" => return Ok(None),
        "triangle" => {}
        _ => return Err(()),
    }
    let (dx, dy) = (next.x - tip.x, next.y - tip.y);
    let (mut x, mut y) = (tip.x, tip.y);
    if dx == 0.0 && dy != 0.0 {
        x -= FAN_MARKER_PITCH / 2.0;
        if dy < 0.0 {
            y -= FAN_MARKER_PITCH;
        }
    } else if dy == 0.0 && dx != 0.0 {
        y -= FAN_MARKER_PITCH / 2.0;
        if dx < 0.0 {
            x -= FAN_MARKER_PITCH;
        }
    } else {
        return Err(());
    }
    Ok(Some(Rect {
        origin: Point { x, y },
        size: Size {
            width: FAN_MARKER_PITCH,
            height: FAN_MARKER_PITCH,
        },
    }))
}

fn face(origin: Point, size: Size, dir: Direction, outgoing: bool, fraction: f64) -> FlowPoint {
    let (mut x, mut y, mut w, mut h) = (origin.x, origin.y, size.width, size.height);
    if matches!(dir, Direction::Up | Direction::Down) {
        std::mem::swap(&mut x, &mut y);
        std::mem::swap(&mut w, &mut h);
    }
    if matches!(dir, Direction::Left | Direction::Up) {
        x = -x - w;
    }
    if outgoing {
        x += w;
    }
    FlowPoint {
        x,
        y: y + fraction * h,
    }
}

fn from_flow(point: FlowPoint, dir: Direction) -> Point {
    let mut x = point.x;
    let mut y = point.y;
    if matches!(dir, Direction::Left | Direction::Up) {
        x = -x;
    }
    if matches!(dir, Direction::Up | Direction::Down) {
        std::mem::swap(&mut x, &mut y);
    }
    Point { x, y }
}

fn node_box(graph: &ArenaGraph, node: NodeId) -> Option<(Point, Size)> {
    Some((
        graph.position(node)?,
        graph.nodes[node.0 as usize].rect.size,
    ))
}

fn scope_direction(graph: &ArenaGraph, mut parent: Option<NodeId>) -> Direction {
    loop {
        if let Some(dir) = graph.directions.get(&parent).copied() {
            return dir;
        }
        match parent {
            Some(node) => parent = graph.nodes[node.0 as usize].container,
            None => return Direction::Down,
        }
    }
}

fn scope_child(graph: &ArenaGraph, mut node: NodeId, parent: Option<NodeId>) -> NodeId {
    while graph.nodes[node.0 as usize].container != parent {
        node = graph.nodes[node.0 as usize]
            .container
            .expect("nested channel ancestor");
    }
    node
}

fn nearest_shared_ancestor(graph: &ArenaGraph, left: NodeId, right: NodeId) -> Option<NodeId> {
    let mut left_container = graph.nodes[left.0 as usize].container;
    let mut right_container = graph.nodes[right.0 as usize].container;
    if left_container.is_none() || right_container.is_none() {
        return None;
    }
    let mut left_level = container_level(graph, left);
    let mut right_level = container_level(graph, right);
    while left_container != right_container {
        if left_level == right_level {
            left_container = graph.nodes[left_container?.0 as usize].container;
            left_level -= 1;
            right_container = graph.nodes[right_container?.0 as usize].container;
            right_level -= 1;
        } else if left_level > right_level {
            left_container = graph.nodes[left_container?.0 as usize].container;
            left_level -= 1;
        } else {
            right_container = graph.nodes[right_container?.0 as usize].container;
            right_level -= 1;
        }
        if left_container.is_none() || right_container.is_none() {
            return None;
        }
    }
    left_container
}

fn container_level(graph: &ArenaGraph, node: NodeId) -> i64 {
    let mut level = 0;
    let mut current = Some(node);
    while let Some(id) = current {
        level += 1;
        current = graph.nodes[id.0 as usize].container;
    }
    level
}

fn directed_endpoints(edge: &crate::internal::ArenaEdge) -> Option<(NodeId, NodeId)> {
    let source = arrow_present(edge, false);
    let target = arrow_present(edge, true);
    if source == target {
        return None;
    }
    if source {
        Some((edge.to, edge.from))
    } else {
        Some((edge.from, edge.to))
    }
}

fn arrow_present(edge: &crate::internal::ArenaEdge, target: bool) -> bool {
    let name = if target {
        &edge.target_arrowhead
    } else {
        &edge.source_arrowhead
    };
    let enabled = if target {
        edge.target_arrow
    } else {
        edge.source_arrow
    };
    !matches!(
        name.as_deref()
            .unwrap_or(if enabled { "triangle" } else { "none" }),
        "" | "none"
    )
}

fn automatic_fan_face(graph: &ArenaGraph, node: NodeId) -> bool {
    let node = &graph.nodes[node.0 as usize];
    node.hierarchy.is_some()
        && !node.is_container
        && !node.is_invisible
        && !node.is_3d
        && !node.is_multiple
        && matches!(
            node.shape,
            ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
        )
}

struct AlignSlot {
    track: usize,
    outgoing: bool,
    y: f64,
    lo: f64,
    hi: f64,
    fixed: bool,
}

fn align_nested_ports(graph: &ArenaGraph, tracks: &mut [Track]) {
    struct Pair {
        from: usize,
        to: usize,
        row_from: usize,
        row_to: usize,
        distance: f64,
    }
    if tracks.is_empty() {
        return;
    }
    let mut slots = Vec::new();
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut pairs = (0..tracks.len())
        .map(|_| Pair {
            from: 0,
            to: 0,
            row_from: 0,
            row_to: 0,
            distance: 0.0,
        })
        .collect::<Vec<_>>();
    for side in 0..2 {
        let outgoing = side == 0;
        let mut owners: Vec<(NodeId, usize)> = Vec::new();
        for (index, track) in tracks.iter().enumerate() {
            let node = if outgoing { track.from } else { track.to };
            let y = if outgoing {
                track.from_port.y
            } else {
                track.to_port.y
            };
            let (mut lo, mut hi) = face_span(graph, track, node, outgoing);
            let fixed = track.from_port.y == track.to_port.y;
            if fixed {
                lo = y;
                hi = y;
            }
            let row = if let Some((_, row)) = owners.iter().find(|(id, _)| *id == node) {
                *row
            } else {
                let row = rows.len();
                rows.push(Vec::new());
                owners.push((node, row));
                row
            };
            let slot = slots.len();
            slots.push(AlignSlot {
                track: index,
                outgoing,
                y,
                lo,
                hi,
                fixed,
            });
            rows[row].push(slot);
            if outgoing {
                pairs[index].from = slot;
                pairs[index].row_from = row;
            } else {
                pairs[index].to = slot;
                pairs[index].row_to = row;
                pairs[index].distance = (track.from_port.y - track.to_port.y).abs();
            }
        }
        for (_, row) in owners {
            rows[row].sort_by(|&left, &right| {
                slots[left]
                    .y
                    .partial_cmp(&slots[right].y)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            for &slot in &rows[row] {
                if !slots[slot].fixed {
                    slots[slot].lo += MIN_PORT_CLEARANCE / 2.0;
                    slots[slot].hi -= MIN_PORT_CLEARANCE / 2.0;
                }
            }
        }
    }
    for row in &rows {
        if !tighten_slots(&mut slots, row) {
            return;
        }
    }
    pairs.sort_by(|left, right| {
        left.distance
            .partial_cmp(&right.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut changed = false;
    for pair in &pairs {
        if slots[pair.from].fixed {
            continue;
        }
        let lo = slots[pair.from].lo.max(slots[pair.to].lo);
        let hi = slots[pair.from].hi.min(slots[pair.to].hi);
        if lo > hi {
            continue;
        }
        let val = lo.max(hi.min((slots[pair.from].y + slots[pair.to].y) / 2.0));
        for slot in [pair.from, pair.to] {
            slots[slot].lo = val;
            slots[slot].hi = val;
        }
        let _ = tighten_slots(&mut slots, &rows[pair.row_from]);
        let _ = tighten_slots(&mut slots, &rows[pair.row_to]);
        changed = true;
    }
    if !changed {
        return;
    }
    for row in &rows {
        let mut previous = f64::NEG_INFINITY;
        for &slot in row {
            let next = slots[slot]
                .lo
                .max(previous + FAN_MARKER_PITCH)
                .max(slots[slot].y.min(slots[slot].hi));
            slots[slot].y = next;
            previous = next;
        }
    }
    for slot in &slots {
        if slot.outgoing {
            tracks[slot.track].from_port.y = slot.y;
        } else {
            tracks[slot.track].to_port.y = slot.y;
        }
    }
}

fn tighten_slots(slots: &mut [AlignSlot], row: &[usize]) -> bool {
    for i in 1..row.len() {
        slots[row[i]].lo = slots[row[i]]
            .lo
            .max(slots[row[i - 1]].lo + FAN_MARKER_PITCH);
    }
    for i in (0..row.len().saturating_sub(1)).rev() {
        slots[row[i]].hi = slots[row[i]]
            .hi
            .min(slots[row[i + 1]].hi - FAN_MARKER_PITCH);
    }
    row.iter().all(|&slot| slots[slot].lo <= slots[slot].hi)
}

fn face_span(graph: &ArenaGraph, track: &Track, node: NodeId, outgoing: bool) -> (f64, f64) {
    let Some((origin, size)) = node_box(graph, node) else {
        let y = if outgoing {
            track.from_port.y
        } else {
            track.to_port.y
        };
        return (y, y);
    };
    (
        face(origin, size, track.dir, outgoing, 0.0).y,
        face(origin, size, track.dir, outgoing, 1.0).y,
    )
}

fn commit_titles(
    graph: &mut ArenaGraph,
    blocked: &[usize],
    labels: &mut [(Rect, Option<NodeId>)],
) -> bool {
    if blocked.is_empty() {
        return true;
    }
    let Some(mut inventory) = super::selected_routes::nested_header_model(graph) else {
        return false;
    };
    let mut order = blocked.to_vec();
    order.sort_unstable();
    order.dedup();
    let mut moves = Vec::new();
    for index in order {
        let Some(node) = labels[index].1 else {
            return false;
        };
        match choose_header(graph, &mut inventory, node) {
            Some(pos) if pos != LabelPosition::Unset => moves.push((index, node, pos)),
            _ => return false,
        }
    }
    for (index, node, pos) in moves {
        if let Some(rect) = labels::node_label_rect_at(graph, node, pos) {
            labels[index].0 = rect;
        }
        graph.nodes[node.0 as usize].label_position = pos;
    }
    true
}

fn choose_header(
    graph: &ArenaGraph,
    inventory: &mut Vec<Rect>,
    node: NodeId,
) -> Option<LabelPosition> {
    let value = &graph.nodes[node.0 as usize];
    let _size = value.label_size?;
    let Some(old) = labels::node_label_rect_at(graph, node, value.label_position) else {
        return Some(LabelPosition::Unset);
    };
    let Some(index) = inventory.iter().position(|rect| same_box(*rect, old)) else {
        return Some(LabelPosition::Unset);
    };
    inventory.swap_remove(index);
    let mut chosen = old;
    let mut position = LabelPosition::Unset;
    for pos in [
        LabelPosition::InsideTopCenter,
        LabelPosition::InsideTopLeft,
        LabelPosition::InsideTopRight,
    ] {
        let Some(trial) = labels::node_label_rect_at(graph, node, pos) else {
            continue;
        };
        if super::selected_routes::nested_slot_clear(graph, inventory, trial, node) {
            position = pos;
            chosen = trial;
            break;
        }
    }
    inventory.push(chosen);
    Some(position)
}

fn same_box(left: Rect, right: Rect) -> bool {
    left.origin.x == right.origin.x
        && left.origin.y == right.origin.y
        && left.size.width == right.size.width
        && left.size.height == right.size.height
}

fn top_header(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::InsideTopCenter
            | LabelPosition::InsideTopLeft
            | LabelPosition::InsideTopRight
    )
}

/// `PreferNestedHeaders`. Frames whose titles already sit on the top band are left alone.
pub(in crate::internal) fn prefer_nested_headers(graph: &mut ArenaGraph, frames: &[NodeId]) {
    let needs_move = graph.nodes.iter().enumerate().any(|(index, node)| {
        frames.contains(&NodeId(index as u32))
            && node.label_size.is_some()
            && !top_header(node.label_position)
    });
    if !needs_move {
        return;
    }
    let Some(mut inventory) = super::selected_routes::nested_header_model(graph) else {
        return;
    };
    for index in 0..graph.nodes.len() {
        let id = NodeId(index as u32);
        if !frames.contains(&id)
            || graph.nodes[index].label_size.is_none()
            || top_header(graph.nodes[index].label_position)
        {
            continue;
        }
        if let Some(pos) = choose_header(graph, &mut inventory, id)
            && pos != LabelPosition::Unset
        {
            graph.nodes[index].label_position = pos;
        }
    }
}
