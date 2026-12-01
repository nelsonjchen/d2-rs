// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Nested channel routing from routing/nested_channels.go.
//!
//! `route_nested_channels` is `RouteNestedChannels` with `alignPorts == false`.
//! A clearance failure leaves that boundary's existing routes in place, matching
//! Go's early `return nil`. `align_nested_straight_shafts` is the overlap-only
//! subset still used where port alignment is not yet ported.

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
}

/// `RouteNestedChannels` with `alignPorts == false`, installing only groups
/// whose overlap is a straight shaft. A failed clearance check leaves the
/// group's existing routes in place, matching Go's early `return nil`.
pub(in crate::internal) fn align_nested_straight_shafts(graph: &mut ArenaGraph) {
    for tracks in select_tracks(graph) {
        let Some(routes) = straight_routes(graph, &tracks) else {
            continue;
        };
        for (edge, points) in routes {
            graph.edge_records[edge]
                .route
                .replace(RoutePoints::literal(&points));
        }
    }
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
        });
    }
    groups.retain(|group| !group.is_empty());
    groups
}

fn straight_routes(graph: &ArenaGraph, tracks: &[Track]) -> Option<Vec<(usize, Vec<Point>)>> {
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
    if tracks
        .iter()
        .any(|track| track.from_port.y != track.to_port.y)
    {
        return None;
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
    let routes = tracks
        .iter()
        .map(|track| {
            let mut points = vec![
                from_flow(track.from_port, track.dir),
                from_flow(track.to_port, track.dir),
            ];
            if graph.edge_records[track.edge].from != track.from {
                points.reverse();
            }
            (track.edge, points)
        })
        .collect::<Vec<_>>();
    if !routes_clear(graph, tracks.as_slice(), &routes) {
        return None;
    }
    Some(routes)
}

/// `RouteNestedChannels` with `alignPorts == false`, including channel bends
/// when the source and target slots do not overlap.
pub(in crate::internal) fn route_nested_channels(graph: &mut ArenaGraph) {
    for tracks in select_tracks(graph) {
        let Some(routes) = channel_routes(graph, &tracks) else {
            continue;
        };
        for (edge, points) in routes {
            graph.edge_records[edge]
                .route
                .replace(RoutePoints::literal(&points));
        }
    }
}

fn channel_routes(graph: &ArenaGraph, tracks: &[Track]) -> Option<Vec<(usize, Vec<Point>)>> {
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
    if !polylines_clear(graph, &tracks, &routes) {
        return None;
    }
    Some(routes)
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

fn polylines_clear(graph: &ArenaGraph, tracks: &[Track], routes: &[(usize, Vec<Point>)]) -> bool {
    let planned = tracks.iter().map(|track| track.edge).collect::<Vec<_>>();
    let mut markers = Vec::new();
    for (track, (_, points)) in tracks.iter().zip(routes) {
        if points.len() < 2 {
            return false;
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
                        return false;
                    }
                    markers.push(marker);
                }
                Ok(None) => {}
                Err(()) => return false,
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
                    return false;
                }
            }
        }
    }
    let labels = label_obstacles(graph);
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
                return false;
            }
        }
        for label in &labels {
            if points
                .windows(2)
                .any(|segment| orthogonal_segment_enters_node(*label, segment[0], segment[1]))
            {
                return false;
            }
        }
    }
    true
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

fn routes_clear(graph: &ArenaGraph, tracks: &[Track], routes: &[(usize, Vec<Point>)]) -> bool {
    let planned = tracks.iter().map(|track| track.edge).collect::<Vec<_>>();
    let mut markers = Vec::new();
    for (track, (_, points)) in tracks.iter().zip(routes) {
        for node in [track.from, track.to] {
            let (tip, next) = if graph.edge_records[track.edge].from == node {
                (points[0], points[1])
            } else {
                (points[1], points[0])
            };
            match marker_box(&graph.edge_records[track.edge], node, tip, next) {
                Ok(Some(marker)) => {
                    if markers.iter().any(|other| marker.overlaps(*other)) {
                        return false;
                    }
                    markers.push(marker);
                }
                Ok(None) => {}
                Err(()) => return false,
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
                    return false;
                }
            }
        }
    }
    let labels = label_obstacles(graph);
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
            if orthogonal_segment_enters_node(Rect { origin, size }, points[0], points[1]) {
                return false;
            }
        }
        for label in &labels {
            if orthogonal_segment_enters_node(*label, points[0], points[1]) {
                return false;
            }
        }
    }
    true
}

fn label_obstacles(graph: &ArenaGraph) -> Vec<Rect> {
    let mut boxes = Vec::new();
    for (index, node) in graph.nodes.iter().enumerate() {
        if node.is_invisible {
            continue;
        }
        let id = NodeId(index as u32);
        if node.label_position != LabelPosition::Unset
            && let Some(rect) = labels::positioned_node_label_rect(graph, id)
        {
            boxes.push(rect);
        }
        if node.has_icon
            && node.shape != ShapeKind::Image
            && let Some(rect) = labels::positioned_icon_label_rect(graph, id)
        {
            boxes.push(rect);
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
