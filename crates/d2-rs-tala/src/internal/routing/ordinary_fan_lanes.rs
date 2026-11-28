// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Selected two-bend arrival lanes from routing/ordinary_fan_lanes.go.
use super::route_stage_guard::{self, RouteAtomicGuard, RouteStageError, RuntimeRouteContext};
use super::{ArenaGraph, MAX_ROUTE_STAGE_WORK_UNITS, Orientation};
use super::{RouteStageWork, shortcut};
use crate::internal::{ArenaEdge, OwnerGraphId, RoutePoints, quality};
use crate::{EdgeId, Graph, LayoutError, NodeId, Point, Rect, ShapeKind, Size};
use std::collections::BTreeMap;

const CORNER_RADIUS: f64 = 10.0;
const MARKER_PITCH: f64 = 16.0;

pub(in crate::internal) fn supports_route_refinements(input: &Graph) -> bool {
    if input.edges.len() < 2
        || input.edges.len() > 256
        || input.nodes.len() > 256
        || !crate::internal::has_complete_refinement_styles(input)
    {
        return false;
    }
    let source = input.source_metadata.as_deref();
    if source.is_some_and(|source| {
        source.objects.values().any(|object| {
            let attrs = &object.value["attributes"];
            ["icon", "link", "tooltip"]
                .iter()
                .any(|key| !attrs[key].is_null())
                || !attrs["style"]["borderRadius"].is_null()
        }) || source.edges.values().any(|edge| {
            let attrs = &edge["attributes"];
            !attrs["style"]["shadow"].is_null()
                || ["icon", "tooltip", "link"]
                    .iter()
                    .any(|key| !attrs[key].is_null())
                || edge["zIndex"].as_i64().unwrap_or(0) != 0
        })
    }) {
        return false;
    }
    for (_, node) in input.nodes() {
        let raw = node
            .d2_authored_geometry
            .as_ref()
            .and_then(|geometry| geometry.attributes.as_ref());
        if node.has_icon
            || node.is_3d
            || node.is_multiple
            || raw.is_some_and(|raw| {
                ["double-border", "stroke-width", "shadow", "3d", "multiple"]
                    .iter()
                    .any(|key| raw.attributes.style.contains_key(*key))
            })
        {
            return false;
        }
    }
    input.edges().all(|(id, _)| {
        let style = input.edge_styles.get(id.0 as usize);
        input.edge_icon(id).is_none()
            && input.edge_tooltip(id).is_none()
            && input.edge_link(id).is_none()
            && style.is_none_or(|style| {
                style.border_radius.is_none()
                    && style
                        .stroke_width
                        .as_deref()
                        .is_none_or(|width| width == "2")
            })
    })
}

#[derive(Clone, Copy, PartialEq)]
struct Arrival {
    target: NodeId,
    face: Orientation,
    track: f64,
    increasing: bool,
}

fn coord(p: Point, x_axis: bool) -> f64 {
    if x_axis { p.x } else { p.y }
}

fn at(p: Point, x_axis: bool, v: f64) -> Point {
    if x_axis {
        Point { x: v, y: p.y }
    } else {
        Point { x: p.x, y: v }
    }
}

fn rect(graph: &ArenaGraph, node: NodeId) -> Rect {
    let n = &graph.nodes[node.0 as usize];
    Rect {
        origin: graph.position(node).expect("positioned route endpoint"),
        size: n.rect.size,
    }
}

fn box_at(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: Point { x, y },
        size: Size { width, height },
    }
}

fn rectangular(shape: ShapeKind) -> bool {
    matches!(
        shape,
        ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
    )
}

fn face(bounds: Rect, tip: Point, next: Point) -> Orientation {
    if tip.x == next.x && tip.y == bounds.origin.y && next.y < tip.y {
        Orientation::Top
    } else if tip.x == next.x && tip.y == bounds.bottom() && next.y > tip.y {
        Orientation::Bottom
    } else if tip.y == next.y && tip.x == bounds.origin.x && next.x < tip.x {
        Orientation::Left
    } else if tip.y == next.y && tip.x == bounds.right() && next.x > tip.x {
        Orientation::Right
    } else {
        Orientation::None
    }
}

fn span(bounds: Rect, axis: bool) -> (f64, f64) {
    if axis {
        (bounds.origin.x, bounds.right())
    } else {
        (bounds.origin.y, bounds.bottom())
    }
}

fn arrow(e: &ArenaEdge, target: bool) -> &str {
    let (enabled, name) = if target {
        (e.target_arrow, &e.target_arrowhead)
    } else {
        (e.source_arrow, &e.source_arrowhead)
    };
    name.as_deref()
        .unwrap_or(if enabled { "triangle" } else { "none" })
}

fn ordinary_arrival(graph: &ArenaGraph, id: EdgeId) -> Option<Arrival> {
    let edge = &graph.edge_records[id.0 as usize];
    if edge.route.len() != 4
        || edge.is_invisible()
        || edge.from == edge.to
        || edge.is_curve
        || edge.has_table_column()
        || edge.label.is_some()
        || edge.source_arrowhead_label.is_some()
        || edge.target_arrowhead_label.is_some()
        || arrow(edge, true) != "triangle"
        || !matches!(arrow(edge, false), "" | "none")
        || !shortcut::orthogonal(&edge.route)
    {
        return None;
    }
    for id in [edge.from, edge.to] {
        let node = &graph.nodes[id.0 as usize];
        if !rectangular(node.shape)
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || graph.position(id).is_none()
        {
            return None;
        }
    }
    let [start, first, last, end] = std::array::from_fn(|i| edge.route.point(i));
    let arrival = face(rect(graph, edge.to), end, last);
    if arrival == Orientation::None
        || face(rect(graph, edge.from), start, first) != arrival.opposite()
    {
        return None;
    }
    let axis = arrival.is_vertical();
    Some(Arrival {
        target: edge.to,
        face: arrival,
        track: coord(first, !axis),
        increasing: coord(last, axis) > coord(first, axis),
    })
}

struct ArrivalGroup {
    key: Arrival,
    edges: Vec<EdgeId>,
}

impl ArrivalGroup {
    fn overlap(&self, graph: &ArenaGraph) -> f64 {
        let axis = self.key.face.is_vertical();
        let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
        for id in &self.edges {
            let route = &graph.edge_records[id.0 as usize].route;
            let a = coord(route.point(1), axis);
            let b = coord(route.point(2), axis);
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
        hi - lo
    }

    fn proposals(
        &mut self,
        graph: &ArenaGraph,
        obstacles: &FanObstacles<'_, '_>,
    ) -> Result<Vec<[Point; 4]>, RouteStageError> {
        let axis = self.key.face.is_vertical();
        let edge = |id: EdgeId| &graph.edge_records[id.0 as usize];
        self.sort_by_departure(axis, graph, obstacles.guard)?;

        let first = &edge(self.edges[0]).route;
        let normal = coord(first.point(3), !axis) - coord(first.point(0), !axis);
        let direction = 1.0f64.copysign(normal);
        let order = if self.key.increasing {
            -direction
        } else {
            direction
        };
        let (lo, hi) = span(rect(graph, self.key.target), axis);
        let anchor = coord(first.point(3), axis);
        let shared_tip = self
            .edges
            .iter()
            .all(|&id| coord(edge(id).route.point(3), axis) == anchor);
        let count = self.edges.len();
        let pitch = (3.0 * MARKER_PITCH).min((hi - lo - MARKER_PITCH) / (count - 1) as f64);
        if pitch < MARKER_PITCH {
            return Ok(Vec::new());
        }

        let mut source_counts = BTreeMap::<NodeId, (usize, usize)>::new();
        for &id in &self.edges {
            source_counts.entry(edge(id).from).or_default().0 += 1;
        }
        let stationary = obstacles
            .edges
            .iter()
            .copied()
            .filter(|id| !self.edges.contains(id))
            .collect::<Vec<_>>();
        let mut proposed = Vec::<[Point; 4]>::with_capacity(count);
        let mut last_target = f64::NEG_INFINITY;
        let (mut before, mut after) = (0.0, 0.0);
        for (i, &id) in self.edges.iter().enumerate() {
            let e = edge(id);
            let original = e.route.read();
            let (leaves, rank) = source_counts.get_mut(&e.from).unwrap();
            let mut src = coord(original[0], axis);
            if *leaves > 1 {
                let (low, high) = span(rect(graph, e.from), axis);
                let width = (*leaves - 1) as f64 * MARKER_PITCH;
                let first = (low + MARKER_PITCH / 2.0)
                    .max((src - width / 2.0).min(high - MARKER_PITCH / 2.0 - width));
                src = first + *rank as f64 * MARKER_PITCH;
                *rank += 1;
                if src > high - MARKER_PITCH / 2.0 {
                    return Ok(Vec::new());
                }
            }
            let track =
                self.key.track + order * CORNER_RADIUS * (i as f64 - (count - 1) as f64 / 2.0);
            let low = (lo + MARKER_PITCH / 2.0).max(last_target + MARKER_PITCH);
            let high = hi - MARKER_PITCH / 2.0 - (count - 1 - i) as f64 * MARKER_PITCH;
            if high < low {
                return Ok(Vec::new());
            }
            let mut desired = if self.key.increasing { low } else { high };
            if shared_tip {
                let steps = if self.key.increasing {
                    i as f64 - (count - 1) as f64
                } else {
                    i as f64
                };
                desired = (anchor + steps * pitch).clamp(low, high);
            }

            let start = at(original[0], axis, src);
            let first = at(start, !axis, track);
            let mut candidate = None;
            for offset in [0.0, 4.0, 8.0, 12.0, 16.0, 24.0, 32.0] {
                let dst = if self.key.increasing {
                    desired + offset
                } else {
                    desired - offset
                };
                if dst < low || dst > high {
                    continue;
                }
                let end = at(original[3], axis, dst);
                let points = [start, first, at(end, !axis, track), end];
                if (dst > src) != self.key.increasing
                    || (dst - src).abs() < 2.0 * CORNER_RADIUS
                    || direction * (track - coord(start, !axis)) < 2.0 * CORNER_RADIUS
                    || direction * (coord(end, !axis) - track) < 2.0 * CORNER_RADIUS
                {
                    continue;
                }
                if obstacles.lane_clear(e, &original, &points, &stationary)? {
                    candidate = Some(points);
                    last_target = dst;
                    break;
                }
            }
            let Some(candidate) = candidate else {
                return Ok(Vec::new());
            };
            if proposed.iter().any(|previous| {
                previous.windows(2).any(|a| {
                    candidate
                        .windows(2)
                        .any(|b| shortcut::segments_meet(a[0], a[1], b[0], b[1]))
                })
            }) {
                return Ok(Vec::new());
            }
            proposed.push(candidate);
            before += length(&original);
            after += length(&candidate);
        }
        if after > before + 1e-6 {
            proposed.clear();
        }
        Ok(proposed)
    }

    fn sort_by_departure(
        &mut self,
        axis: bool,
        graph: &ArenaGraph,
        guard: &RouteAtomicGuard<'_>,
    ) -> Result<(), RouteStageError> {
        // stableSortRouteValues charges every merge output and copy.
        let route = |id: EdgeId| &graph.edge_records[id.0 as usize].route;
        let len = self.edges.len();
        let mut temporary = [self.edges[0]; 8];
        let mut width = 1;
        while width < len {
            for (input, output) in self
                .edges
                .chunks(2 * width)
                .zip(temporary[..len].chunks_mut(2 * width))
            {
                let (left, right) = input.split_at(width.min(input.len()));
                let (mut left, mut right) = (left.iter().peekable(), right.iter().peekable());
                for item in output {
                    guard.step()?;
                    let right_first = match (left.peek(), right.peek()) {
                        (Some(a), Some(b)) => {
                            let (a, b) = (route(**a), route(**b));
                            let (x, y) = (coord(a.point(0), axis), coord(b.point(0), axis));
                            y < x || (x == y && coord(b.point(3), axis) < coord(a.point(3), axis))
                        }
                        (None, _) => true,
                        (_, None) => false,
                    };
                    *item = *if right_first {
                        right.next()
                    } else {
                        left.next()
                    }
                    .unwrap();
                }
            }
            guard.add(len as u64)?;
            self.edges.copy_from_slice(&temporary[..len]);
            width *= 2;
        }
        Ok(())
    }
}

fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|p| (p[1].x - p[0].x).abs() + (p[1].y - p[0].y).abs())
        .sum()
}

fn endpoint_marker(edge: &ArenaEdge, target: bool, tip: Point, next: Point) -> Option<Rect> {
    if arrow(edge, target) != "triangle" {
        return None;
    }
    let half = MARKER_PITCH / 2.0;
    let (x, y) = if tip.x == next.x {
        (
            tip.x - half,
            if next.y < tip.y {
                tip.y - MARKER_PITCH
            } else {
                tip.y
            },
        )
    } else {
        (
            if next.x < tip.x {
                tip.x - MARKER_PITCH
            } else {
                tip.x
            },
            tip.y - half,
        )
    };
    Some(box_at(x, y, MARKER_PITCH, MARKER_PITCH))
}

fn corner(p: &[Point]) -> Option<Rect> {
    let [a, elbow, b] = [p[0], p[1], p[2]];
    if a.x == b.x || a.y == b.y {
        return None;
    }
    let r = CORNER_RADIUS;
    let x = if a.x < elbow.x || b.x < elbow.x {
        elbow.x - r
    } else {
        elbow.x
    };
    let y = if a.y < elbow.y || b.y < elbow.y {
        elbow.y - r
    } else {
        elbow.y
    };
    Some(box_at(x - 1.0, y - 1.0, r + 2.0, r + 2.0))
}

fn corner_bounds(points: &[Point], i: usize) -> Option<Rect> {
    let triplet = points.get(i - 1..=i + 1)?;
    let rounded = corner(triplet)?;
    let short = |a: Point, b: Point| (a.x - b.x).abs() + (a.y - b.y).abs() < 2.0 * CORNER_RADIUS;
    if (i > 1 && short(triplet[0], triplet[1]))
        || (i < points.len() - 2 && short(triplet[1], triplet[2]))
    {
        let elbow = triplet[1];
        let r = CORNER_RADIUS + 1.0;
        return Some(box_at(elbow.x - r, elbow.y - r, 2.0 * r, 2.0 * r));
    }
    Some(rounded)
}

struct FanObstacles<'graph, 'guard> {
    graph: &'graph ArenaGraph,
    edges: &'graph [EdgeId],
    labels: &'graph [Rect],
    guard: &'guard RouteAtomicGuard<'guard>,
}

impl FanObstacles<'_, '_> {
    fn lane_clear(
        &self,
        edge: &ArenaEdge,
        original: &[Point],
        points: &[Point; 4],
        stationary: &[EdgeId],
    ) -> Result<bool, RouteStageError> {
        let mut nodes = Vec::with_capacity(self.graph.node_order.len());
        for &id in &self.graph.node_order {
            self.guard.step()?;
            if id == edge.from || id == edge.to {
                continue;
            }
            let n = &self.graph.nodes[id.0 as usize];
            let bounds = rect(self.graph, id);
            if n.is_container
                && (shortcut::descendant(self.graph, Some(edge.from), id)
                    || shortcut::descendant(self.graph, Some(edge.to), id))
            {
                if !rectangular(n.shape)
                    || points.iter().zip(original).any(|(after, before)| {
                        (after.x < bounds.origin.x) != (before.x < bounds.origin.x)
                            || (after.x > bounds.right()) != (before.x > bounds.right())
                            || (after.y < bounds.origin.y) != (before.y < bounds.origin.y)
                            || (after.y > bounds.bottom()) != (before.y > bounds.bottom())
                    })
                {
                    return Ok(false);
                }
            } else {
                nodes.push(bounds);
            }
        }

        for (target, i, j) in [(false, 0, 1), (true, 3, 2)] {
            if points[i] != original[i]
                && let Some(marker) = endpoint_marker(edge, target, points[i], points[j])
                && !self.clear(marker, &nodes, stationary)?
            {
                return Ok(false);
            }
        }
        for (i, span) in points.windows(2).enumerate() {
            let (a, b) = (span[0], span[1]);
            let strip = box_at(
                a.x.min(b.x) - 1.0,
                a.y.min(b.y) - 1.0,
                (b.x - a.x).abs() + 2.0,
                (b.y - a.y).abs() + 2.0,
            );
            if !self.clear(strip, &nodes, stationary)? {
                return Ok(false);
            }
            if let Some(corner) = corner_bounds(points, i + 1)
                && !self.clear(corner, &nodes, stationary)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn clear(
        &self,
        region: Rect,
        nodes: &[Rect],
        stationary: &[EdgeId],
    ) -> Result<bool, RouteStageError> {
        for bounds in nodes.iter().chain(self.labels) {
            self.guard.step()?;
            if bounds.overlaps(region) {
                return Ok(false);
            }
        }
        for id in stationary {
            let e = &self.graph.edge_records[id.0 as usize];
            self.guard.add((e.route.len() + 2) as u64)?;
            let points = e.route.read();
            for (i, span) in points.windows(2).enumerate() {
                if super::recovered_segment_intersects_box(span[0], span[1], region)
                    || corner_bounds(&points, i + 1).is_some_and(|corner| corner.overlaps(region))
                {
                    return Ok(false);
                }
            }
            let last = points.len() - 1;
            for (target, i, j) in [(false, 0, 1), (true, last, last - 1)] {
                if endpoint_marker(e, target, points[i], points[j])
                    .is_some_and(|marker| marker.overlaps(region))
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }
}

pub(in crate::internal) fn refine_fan_lanes(
    graph: &mut ArenaGraph,
    selected: Option<&[EdgeId]>,
    seed: i64,
) -> Result<bool, LayoutError> {
    let selected_count = selected.map_or_else(|| graph.edge_order.len(), <[EdgeId]>::len);
    if selected_count < 2
        || selected_count > graph.edge_order.len()
        || graph.root_hierarchy
        || shortcut::input_too_large(graph)
        || graph.node_order.iter().any(|id| {
            let n = &graph.nodes[id.0 as usize];
            n.force_hierarchy || n.hierarchy.is_some()
        })
    {
        return crate::internal::check_cancellation().map(|()| false);
    }
    let edges = graph
        .edge_order
        .header()
        .iter_slots()
        .flatten()
        .collect::<Vec<_>>();
    let selected_edges = selected.unwrap_or(&edges);
    let mut groups = Vec::<ArrivalGroup>::new();
    for &id in selected_edges {
        if let Some(key) = ordinary_arrival(graph, id) {
            if let Some(group) = groups.iter_mut().find(|group| group.key == key) {
                group.edges.push(id);
            } else {
                groups.push(ArrivalGroup {
                    key,
                    edges: vec![id],
                });
            }
        }
    }
    groups.retain(|group| {
        (2..=8).contains(&group.edges.len()) && group.overlap(graph) >= 2.0 * CORNER_RADIUS
    });
    if groups.is_empty() {
        return crate::internal::check_cancellation().map(|()| false);
    }

    let budget = RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS);
    let owner = OwnerGraphId(0);
    let mut changed = false;
    let result = route_stage_guard::run_atomic_route_stage_typed(
        graph,
        Some(owner),
        Some(&RuntimeRouteContext),
        "RefineOrdinaryFanLanes",
        &[],
        &budget,
        |graph, guard| {
            for id in &edges {
                guard.step()?;
                let e = &graph.edge_records[id.0 as usize];
                if e.from == e.to
                    || e.is_curve
                    || !shortcut::orthogonal(&e.route)
                    || e.style
                        .border_radius
                        .as_deref()
                        .is_some_and(|radius| radius != "10")
                    || e.style
                        .stroke_width
                        .as_deref()
                        .is_some_and(|width| width != "2")
                    || [false, true]
                        .into_iter()
                        .any(|target| !matches!(arrow(e, target), "" | "none" | "triangle"))
                {
                    return Ok(());
                }
            }
            if !route_stage_guard::capture_inventory_is_closed(graph, owner, guard)? {
                return Ok(());
            }
            let labels = shortcut::label_boxes(graph, guard, true)?;
            let mut original = Vec::new();
            for mut group in groups {
                let obstacles = FanObstacles {
                    graph,
                    edges: &edges,
                    labels: &labels,
                    guard,
                };
                let proposals = group.proposals(graph, &obstacles)?;
                for (id, points) in group.edges.into_iter().zip(proposals) {
                    let route = &graph.edge_records[id.0 as usize].route;
                    if selected.is_none() {
                        original.push((id, route.header()));
                    }
                    route.replace(RoutePoints::literal(&points));
                    changed = true;
                }
            }
            if !original.is_empty() {
                let after = quality::inspect_owner(graph, owner, guard.context())?;
                for (id, header) in &mut original {
                    let route = &graph.edge_records[id.0 as usize].route;
                    let refined = route.header();
                    route.replace_header(std::mem::replace(header, refined));
                }
                let before = quality::inspect_owner(graph, owner, guard.context())?;
                changed = after.crossings <= before.crossings
                    && after.interior_crossings <= before.interior_crossings
                    && after.route_obstructions <= before.route_obstructions
                    && after.text_occlusions <= before.text_occlusions;
                if changed {
                    for (id, header) in original {
                        graph.edge_records[id.0 as usize]
                            .route
                            .replace_header(header);
                    }
                }
            }
            Ok(())
        },
    );
    match result {
        Ok(()) => Ok(changed),
        Err(error) if selected.is_none() || error.is_route_work_limit() => {
            crate::internal::check_cancellation().map(|()| false)
        }
        Err(error) => Err(error.into_layout_error(seed)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{D2AuthoredGeometry, Edge, EdgeArrows, Node, SourceObject};

    #[test]
    fn requires_a_source_style_inventory_for_d2_arrivals() {
        let mut input = Graph::default();
        let mut node = Node::new("target", Size::default());
        node.d2_authored_geometry = Some(Box::new(D2AuthoredGeometry::default()));
        let target = input.add_node(node);
        for name in ["a", "b"] {
            let source = input.add_node(Node::new(name, Size::default()));
            input.add_edge(Edge { source, target });
        }
        assert!(!supports_route_refinements(&input));
        let ids = input.nodes().map(|(id, _)| id).collect::<Vec<_>>();
        let edges = input.edges().map(|(id, _)| id).collect::<Vec<_>>();
        let metadata = input.source_metadata_mut();
        metadata.objects.extend(ids.into_iter().map(|id| {
            (
                id,
                SourceObject {
                    value: serde_json::json!({"attributes": {"style": {}}}),
                    references: Vec::new(),
                },
            )
        }));
        metadata.edges.extend(edges.into_iter().map(|id| {
            (
                id,
                serde_json::json!({"attributes": {"style": {}}, "zIndex": 0}),
            )
        }));
        assert!(supports_route_refinements(&input));
        input
            .source_metadata_mut()
            .objects
            .get_mut(&target)
            .unwrap()
            .value["attributes"]["style"]["borderRadius"] = serde_json::json!({"value": "0"});
        assert!(!supports_route_refinements(&input));
    }

    #[test]
    fn separates_shared_arrivals_and_preserves_rejected_routes() {
        for (blocked, partial, expected_change) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
        ] {
            let mut input = Graph::default();
            let target = input.add_node(Node::new(
                "target",
                Size {
                    width: 160.0,
                    height: 50.0,
                },
            ));
            input.set_initial_position(target, Some(Point { x: 0.0, y: 180.0 }));
            let mut routes = Vec::new();
            for i in 0..3 {
                let source = input.add_node(Node::new(
                    format!("source{i}"),
                    Size {
                        width: 60.0,
                        height: 50.0,
                    },
                ));
                let x = 200.0 + f64::from(i) * 60.0;
                input.set_initial_position(
                    source,
                    Some(Point {
                        x: x - 30.0,
                        y: 0.0,
                    }),
                );
                let id = input.add_edge(Edge { source, target });
                input.set_edge_arrows(
                    id,
                    EdgeArrows {
                        source: false,
                        target: true,
                    },
                );
                routes.push([
                    Point { x, y: 50.0 },
                    Point { x, y: 115.0 },
                    Point { x: 80.0, y: 115.0 },
                    Point { x: 80.0, y: 180.0 },
                ]);
            }
            if blocked {
                let blocker = input.add_node(Node::new(
                    "blocker",
                    Size {
                        width: 350.0,
                        height: 20.0,
                    },
                ));
                input.set_initial_position(blocker, Some(Point { x: 0.0, y: 105.0 }));
            }
            let mut graph = ArenaGraph::from_input(&input);
            for (edge, route) in graph.edge_records.iter().zip(&routes) {
                edge.route.replace(RoutePoints::literal(route));
            }
            let selected = [EdgeId(0)];
            assert_eq!(
                refine_fan_lanes(&mut graph, partial.then_some(selected.as_slice()), 1).unwrap(),
                expected_change
            );
            for (i, edge) in graph.edge_records.iter().enumerate() {
                if expected_change {
                    assert_eq!(edge.route.point(0), routes[i][0]);
                    assert_eq!(edge.route.point(1).y, [105.0, 115.0, 125.0][i]);
                    assert_eq!(
                        edge.route.point(3),
                        Point {
                            x: [80.0, 128.0, 152.0][i],
                            y: 180.0
                        }
                    );
                } else {
                    assert_eq!(&*edge.route.read(), &routes[i]);
                }
            }
        }
    }
}
