// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Selected-route refinements from selected_routes.go and the routing stages
//! it runs: hierarchy_corridors.go, hierarchy_fan_clearance.go,
//! selected_label_clearance.go, ordinary_detours.go, labeled_lanes.go and
//! reciprocal_lanes.go. Fan lanes (ordinary_fan_lanes.go) live in
//! `ordinary_fan_lanes.rs`.
use super::paint::{CORNER_RADIUS, equivalent_styles, standard_radius, standard_stroke};
use super::route_stage_guard::{self, RouteAtomicGuard, RouteStageError, RuntimeRouteContext};
use super::{ArenaGraph, MAX_ROUTE_STAGE_WORK_UNITS, Orientation, RouteStageWork, shortcut};
use super::{PortSide, ports_with_table_column_count};
use crate::internal::nodeshape::ports::shape_port_indices;
use crate::internal::{ArenaEdge, OwnerGraphId, RoutePoints, labels, quality};
use crate::{EdgeId, LabelPosition, LayoutError, NodeId, Point, Rect, ShapeKind, Size};

pub(super) mod arrow_turns;
mod hierarchy_channels;
pub(super) mod sibling_fans;

const MARKER_PITCH: f64 = 16.0;
const SEGMENT_SPACING_BUFFER: f64 = 40.0;
const EPSILON: f64 = 1e-6;
const MIN_ARROWHEAD_CLEARANCE: f64 = 20.0;
const LABEL_PADDING: f64 = 5.0;
const OWNER: OwnerGraphId = OwnerGraphId(0);

// ---------------------------------------------------------------------------
// Shared geometry.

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

fn box_at(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        origin: Point { x, y },
        size: Size { width, height },
    }
}

fn interval(b: Rect, x_axis: bool) -> (f64, f64) {
    if x_axis {
        (b.origin.x, b.origin.x + b.size.width)
    } else {
        (b.origin.y, b.origin.y + b.size.height)
    }
}

fn node_box(graph: &ArenaGraph, node: NodeId) -> Rect {
    Rect {
        origin: graph
            .position(node)
            .expect("runtime error: invalid memory address or nil pointer dereference"),
        size: graph.nodes[node.0 as usize].rect.size,
    }
}

fn side_range(graph: &ArenaGraph, node: NodeId, x_axis: bool) -> (f64, f64) {
    interval(node_box(graph, node), x_axis)
}

/// fanFace
fn fan_face(b: Rect, p: Point, q: Point) -> Orientation {
    if p.x == q.x && p.y == b.origin.y && q.y < p.y {
        Orientation::Top
    } else if p.x == q.x && p.y == b.origin.y + b.size.height && q.y > p.y {
        Orientation::Bottom
    } else if p.y == q.y && p.x == b.origin.x && q.x < p.x {
        Orientation::Left
    } else if p.y == q.y && p.x == b.origin.x + b.size.width && q.x > p.x {
        Orientation::Right
    } else {
        Orientation::None
    }
}

/// fanFaceSpan
fn face_span(b: Rect, face: Orientation) -> (f64, f64) {
    interval(b, face.is_vertical())
}

/// fanEndpoint
fn fan_endpoint(e: &ArenaEdge, points: &[Point], node: NodeId) -> (Point, Point) {
    if e.from == node {
        (points[0], points[1])
    } else {
        let i = points.len() - 1;
        (points[i], points[i - 1])
    }
}

fn route(graph: &ArenaGraph, edge: EdgeId) -> Vec<Point> {
    let route = &graph.edge_records[edge.0 as usize].route;
    (0..route.len()).map(|i| route.point(i)).collect()
}

fn orthogonal(points: &[Point]) -> bool {
    shortcut::orthogonal(&RoutePoints::literal(points))
}

fn length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|p| (p[1].x - p[0].x).abs() + (p[1].y - p[0].y).abs())
        .sum()
}

fn bends(points: &[Point]) -> usize {
    points
        .windows(3)
        .filter(|p| (p[1].x - p[0].x) * (p[2].y - p[1].y) != (p[1].y - p[0].y) * (p[2].x - p[1].x))
        .count()
}

/// edge_simplify.go sameRouteDirection.
fn same_direction(a: Point, b: Point, c: Point, d: Point) -> bool {
    (b.x - a.x) * (d.x - c.x) + (b.y - a.y) * (d.y - c.y) > 0.0
        && (b.x - a.x) * (d.y - c.y) == (b.y - a.y) * (d.x - c.x)
}

fn sign(v: f64) -> i32 {
    if v < 0.0 {
        -1
    } else if v > 0.0 {
        1
    } else {
        0
    }
}

/// swap_ports.go isUShaped
fn u_shaped(ps: &[Point]) -> bool {
    if ps.len() != 4 {
        return false;
    }
    if ps[0].x == ps[1].x {
        sign(ps[0].y - ps[1].y) == sign(ps[3].y - ps[2].y) && ps[1].y == ps[2].y
    } else {
        sign(ps[0].x - ps[1].x) == sign(ps[3].x - ps[2].x) && ps[1].x == ps[2].x
    }
}

fn s_shaped(ps: &[Point]) -> bool {
    ps.len() == 4 && !u_shaped(ps)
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

pub(in crate::internal) fn has_arrow(e: &ArenaEdge, target: bool) -> bool {
    !matches!(arrow(e, target), "" | "none")
}

/// Edge.hasArrowTo
fn has_arrow_to(e: &ArenaEdge, node: NodeId) -> bool {
    (node == e.from && has_arrow(e, false)) || (node == e.to && has_arrow(e, true))
}

/// markerClearanceBox; `Err` is Go's unsupported `false`.
fn marker_box(e: &ArenaEdge, target: bool, tip: Point, next: Point) -> Result<Option<Rect>, ()> {
    if !standard_stroke(e.style.stroke_width.as_deref()) {
        return Err(());
    }
    match arrow(e, target) {
        "" | "none" => return Ok(None),
        "triangle" => {}
        _ => return Err(()),
    }
    let (dx, dy) = (next.x - tip.x, next.y - tip.y);
    let (mut x, mut y) = (tip.x, tip.y);
    if dx == 0.0 && dy != 0.0 {
        x -= MARKER_PITCH / 2.0;
        if dy < 0.0 {
            y -= MARKER_PITCH;
        }
    } else if dy == 0.0 && dx != 0.0 {
        y -= MARKER_PITCH / 2.0;
        if dx < 0.0 {
            x -= MARKER_PITCH;
        }
    } else {
        return Err(());
    }
    Ok(Some(box_at(x, y, MARKER_PITCH, MARKER_PITCH)))
}

/// hierarchyMarkerBox: the arrowhead toward `node`.
fn node_marker_box(
    e: &ArenaEdge,
    node: NodeId,
    tip: Point,
    next: Point,
) -> Result<Option<Rect>, ()> {
    marker_box(e, node != e.from, tip, next)
}

/// fanCornerBounds
fn corner_bounds(points: &[Point], i: usize) -> Option<Rect> {
    if i == 0 || i >= points.len() - 1 {
        return None;
    }
    let (p, c, q) = (points[i - 1], points[i], points[i + 1]);
    if p.x == q.x || p.y == q.y {
        return None;
    }
    let r = CORNER_RADIUS;
    let short_before = i > 1 && (p.x - c.x).abs() + (p.y - c.y).abs() < 2.0 * r;
    let short_after = i < points.len() - 2 && (q.x - c.x).abs() + (q.y - c.y).abs() < 2.0 * r;
    if short_before || short_after {
        return Some(box_at(
            c.x - r - 1.0,
            c.y - r - 1.0,
            2.0 * r + 2.0,
            2.0 * r + 2.0,
        ));
    }
    let (mut x, mut y) = (c.x, c.y);
    if p.x < c.x || q.x < c.x {
        x -= r;
    }
    if p.y < c.y || q.y < c.y {
        y -= r;
    }
    Some(box_at(x - 1.0, y - 1.0, r + 2.0, r + 2.0))
}

fn strip(a: Point, b: Point) -> Rect {
    box_at(
        a.x.min(b.x) - 1.0,
        a.y.min(b.y) - 1.0,
        (b.x - a.x).abs() + 2.0,
        (b.y - a.y).abs() + 2.0,
    )
}

fn segments_meet(a: Point, b: Point, c: Point, d: Point) -> bool {
    shortcut::segments_meet(a, b, c, d)
}

fn descendant(graph: &ArenaGraph, node: NodeId, ancestor: NodeId) -> bool {
    shortcut::descendant(graph, Some(node), ancestor)
}

fn in_tree(graph: &ArenaGraph, node: NodeId) -> bool {
    graph
        .owner_graph_node_to_tree_entry(OWNER, Some(node))
        .unwrap()
        .is_some()
}

fn edges(graph: &ArenaGraph) -> Vec<EdgeId> {
    graph
        .edge_order
        .header()
        .iter_slots()
        .map(|edge| edge.expect("nil graph edge"))
        .collect()
}

/// lib/shape `IsRectangular`.
fn shape_rectangular(shape: ShapeKind) -> bool {
    matches!(
        shape,
        ShapeKind::Rectangle
            | ShapeKind::Square
            | ShapeKind::RealSquare
            | ShapeKind::Image
            | ShapeKind::Text
            | ShapeKind::Code
            | ShapeKind::Class
            | ShapeKind::SqlTable
    )
}

/// ShapeType() is "", square or real square.
fn square_type(shape: ShapeKind) -> bool {
    matches!(
        shape,
        ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
    )
}

/// ordinary_detours.go ordinaryRectangle
fn ordinary_rectangle(graph: &ArenaGraph, node: NodeId) -> bool {
    let n = &graph.nodes[node.0 as usize];
    graph.position(node).is_some()
        && n.hierarchy.is_none()
        && !n.is_invisible
        && !n.is_3d
        && !n.is_multiple
        && square_type(n.shape)
}

/// hierarchy_fan_clearance.go automaticFanFace
fn automatic_fan_face(graph: &ArenaGraph, node: NodeId) -> bool {
    let n = &graph.nodes[node.0 as usize];
    n.hierarchy.is_some()
        && !n.is_container
        && !n.is_invisible
        && !n.is_3d
        && !n.is_multiple
        && square_type(n.shape)
}

fn same_hierarchy(graph: &ArenaGraph, a: NodeId, b: NodeId) -> bool {
    match (
        &graph.nodes[a.0 as usize].hierarchy,
        &graph.nodes[b.0 as usize].hierarchy,
    ) {
        (Some(a), Some(b)) => a.id == b.id && a.scope == b.scope,
        _ => false,
    }
}

/// hierarchy_fan_clearance.go freeFanEdge
fn free_fan_edge(graph: &ArenaGraph, e: &ArenaEdge) -> bool {
    !e.is_invisible()
        && e.from != e.to
        && !e.has_table_column()
        && e.label.is_none()
        && e.source_arrowhead_label.is_none()
        && e.target_arrowhead_label.is_none()
        && graph.nodes[e.from.0 as usize].hierarchy.is_some()
        && same_hierarchy(graph, e.from, e.to)
}

/// Node.PortsByOrientation
fn ports_by_orientation(graph: &ArenaGraph, node: NodeId, face: Orientation) -> Vec<Point> {
    let n = &graph.nodes[node.0 as usize];
    let side = match face {
        Orientation::Top => PortSide::Top,
        Orientation::Bottom => PortSide::Bottom,
        Orientation::Left => PortSide::Left,
        Orientation::Right => PortSide::Right,
        _ => return Vec::new(),
    };
    let ports = ports_with_table_column_count(node_box(graph, node), n.shape, n.table_column_count);
    shape_port_indices(n.shape, side, n.table_column_count)
        .filter_map(|i| ports.get(i).map(|port| port.point))
        .collect()
}

/// labeled_lanes.go routeLabelBox(e, true) on a proposed route.
fn route_label_box(e: &ArenaEdge, points: &[Point], position: LabelPosition) -> Option<Rect> {
    let label = e.label.as_ref()?;
    let origin = labels::route_label_top_left(
        points,
        position,
        label.percentage,
        label.size.width,
        label.size.height,
        3.0,
    )?;
    let (x, y) = if e.style.fill.as_ref().is_some_and(|fill| !fill.is_empty()) {
        (4.0, 3.0)
    } else {
        (2.0, 0.0)
    };
    Some(box_at(
        origin.x - x,
        origin.y - y,
        label.size.width + 2.0 * x,
        label.size.height + 2.0 * y,
    ))
}

/// labeled_lanes.go laneBoxes
fn lane_boxes(e: &ArenaEdge, points: &[Point]) -> Vec<Rect> {
    lane_boxes_at(e, points, e.label.as_ref().map(|label| label.position))
}

fn lane_boxes_at(e: &ArenaEdge, points: &[Point], caption: Option<LabelPosition>) -> Vec<Rect> {
    let mut boxes = Vec::new();
    if let Some(position) = caption
        && position != LabelPosition::Unset
        && let Some(rect) = route_label_box(e, points, position)
    {
        boxes.push(rect);
    }
    for target in [false, true] {
        if let Some(rect) = labels::arrowhead_label_rect_for_route(e, points, target) {
            boxes.push(rect);
        }
    }
    boxes
}

// ---------------------------------------------------------------------------
// fanObstacles

struct Env<'a, 'g> {
    graph: &'a ArenaGraph,
    nodes: &'a [NodeId],
    edges: &'a [EdgeId],
    labels: &'a [Rect],
    guard: &'a RouteAtomicGuard<'g>,
}

impl<'g> Env<'_, 'g> {
    fn with_nodes<'a>(&'a self, nodes: &'a [NodeId]) -> Env<'a, 'g> {
        Env {
            graph: self.graph,
            nodes,
            edges: self.edges,
            labels: self.labels,
            guard: self.guard,
        }
    }

    /// fanObstacles.clear
    fn clear(
        &self,
        region: Rect,
        a: NodeId,
        b: Option<NodeId>,
        ignore: &[EdgeId],
    ) -> Result<bool, RouteStageError> {
        let graph = self.graph;
        for &n in self.nodes {
            self.guard.step()?;
            let bounds = node_box(graph, n);
            if n != a && Some(n) != b && bounds.overlaps(region) {
                if graph.nodes[n.0 as usize].is_container
                    && descendant(graph, a, n)
                    && b.is_none_or(|b| descendant(graph, b, n))
                    && region.origin.x > bounds.origin.x
                    && region.origin.y > bounds.origin.y
                    && region.origin.x + region.size.width < bounds.origin.x + bounds.size.width
                    && region.origin.y + region.size.height < bounds.origin.y + bounds.size.height
                {
                    continue;
                }
                return Ok(false);
            }
        }
        for label in self.labels {
            self.guard.step()?;
            if label.overlaps(region) {
                return Ok(false);
            }
        }
        for &id in self.edges {
            let e = &graph.edge_records[id.0 as usize];
            self.guard.add((e.route.len() + 2) as u64)?;
            if ignore.contains(&id) {
                continue;
            }
            let points = route(graph, id);
            for i in 1..points.len() {
                if super::recovered_segment_intersects_box(points[i - 1], points[i], region)
                    || corner_bounds(&points, i).is_some_and(|corner| corner.overlaps(region))
                {
                    return Ok(false);
                }
            }
            for n in [e.from, e.to] {
                let (p, q) = fan_endpoint(e, &points, n);
                if node_marker_box(e, n, p, q)
                    .ok()
                    .flatten()
                    .is_some_and(|marker| marker.overlaps(region))
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// clearHierarchyCorridor
    fn corridor_clear(&self, id: EdgeId, points: &[Point]) -> Result<bool, RouteStageError> {
        let e = &self.graph.edge_records[id.0 as usize];
        let old = route(self.graph, id);
        let ignore = [id];
        for endpoint in [e.from, e.to] {
            let (before, _) = fan_endpoint(e, &old, endpoint);
            let (tip, next) = fan_endpoint(e, points, endpoint);
            if tip == before {
                continue;
            }
            let Ok(marker) = node_marker_box(e, endpoint, tip, next) else {
                return Ok(false);
            };
            if let Some(marker) = marker
                && !self.clear(marker, endpoint, None, &ignore)?
            {
                return Ok(false);
            }
        }
        for i in 1..points.len() {
            if !self.clear(strip(points[i - 1], points[i]), e.from, Some(e.to), &ignore)? {
                return Ok(false);
            }
            if let Some(corner) = corner_bounds(points, i)
                && !self.clear(corner, e.from, Some(e.to), &ignore)?
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// hierarchyRouteObstacles: the label inventory, or `None` when the
/// clearance model cannot describe the drawing.
fn route_obstacles(
    graph: &ArenaGraph,
    guard: &RouteAtomicGuard<'_>,
) -> Result<Option<Vec<Rect>>, RouteStageError> {
    for id in edges(graph) {
        guard.step()?;
        let e = &graph.edge_records[id.0 as usize];
        if e.from == e.to
            || e.is_curve
            || !shortcut::orthogonal(&e.route)
            || !standard_radius(e.style.border_radius.as_deref())
        {
            return Ok(None);
        }
        let points = route(graph, id);
        for n in [e.from, e.to] {
            let (p, q) = fan_endpoint(e, &points, n);
            if node_marker_box(e, n, p, q).is_err() {
                return Ok(None);
            }
        }
    }
    if !route_stage_guard::capture_inventory_is_closed(graph, OWNER, guard)? {
        return Ok(None);
    }
    shortcut::label_boxes(graph, guard, true).map(Some)
}

/// Label inventory for `chooseNestedHeader`, or `None` when the clearance
/// model cannot describe the drawing.
pub(super) fn nested_header_model(graph: &ArenaGraph) -> Option<Vec<Rect>> {
    let budget = RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS);
    let guard =
        RouteAtomicGuard::new(Some(&RuntimeRouteContext), "Nested headers", &budget).ok()?;
    route_obstacles(graph, &guard).ok().flatten()
}

/// `fanObstacles.clear` for a trial title slot.
pub(super) fn nested_slot_clear(
    graph: &ArenaGraph,
    labels: &[Rect],
    region: Rect,
    owner: NodeId,
) -> bool {
    let budget = RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS);
    let Ok(guard) = RouteAtomicGuard::new(Some(&RuntimeRouteContext), "Nested headers", &budget)
    else {
        return false;
    };
    let edges = edges(graph);
    let env = Env {
        graph,
        nodes: graph.node_order.as_slice(),
        edges: &edges,
        labels,
        guard: &guard,
    };
    env.clear(region, owner, None, &[]).unwrap_or(false)
}

fn run_stage(
    graph: &mut ArenaGraph,
    location: &'static str,
    operation: impl FnOnce(&ArenaGraph, &RouteAtomicGuard<'_>) -> Result<(), RouteStageError>,
) -> Result<(), RouteStageError> {
    let budget = RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS);
    let result = route_stage_guard::run_atomic_route_stage_typed(
        graph,
        Some(OWNER),
        Some(&RuntimeRouteContext),
        location,
        &[],
        &budget,
        |graph, guard| operation(graph, guard),
    );
    match result {
        Err(error) if error.is_route_work_limit() => Ok(()),
        result => result,
    }
}

fn install(graph: &ArenaGraph, id: EdgeId, points: &[Point]) {
    graph.edge_records[id.0 as usize]
        .route
        .replace(RoutePoints::literal(points));
}

/// port_interior_balance.go changedRouteIsClear over `nodes`.
fn changed_route_clear(
    graph: &ArenaGraph,
    nodes: &[NodeId],
    e: &ArenaEdge,
    after: &[Point],
    before: &[Point],
    fixed_ports: bool,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    if after.len() < 2 || before.len() < 2 {
        return Ok(false);
    }
    let (n, m) = (after.len(), before.len());
    if fixed_ports
        && (after[0] != before[0]
            || after[n - 1] != before[m - 1]
            || !same_direction(before[0], before[1], after[0], after[1])
            || !same_direction(before[m - 2], before[m - 1], after[n - 2], after[n - 1]))
    {
        return Ok(false);
    }
    for i in 1..n {
        let (a, b) = (after[i - 1], after[i]);
        let mut unchanged = false;
        for j in 1..m {
            guard.step()?;
            if a == before[j - 1] && b == before[j] {
                unchanged = true;
                break;
            }
        }
        if unchanged {
            continue;
        }
        if a.x != b.x && a.y != b.y {
            return Ok(false);
        }
        // lineIntersectsUnrelatedNode
        for &node in nodes {
            guard.step()?;
            let Some(origin) = graph.position(node) else {
                continue;
            };
            let size = graph.nodes[node.0 as usize].rect.size;
            if size.width <= 0.0 || size.height <= 0.0 {
                continue;
            }
            if node != e.from
                && node != e.to
                && (descendant(graph, e.from, node) || descendant(graph, e.to, node))
            {
                continue;
            }
            if orthogonal_segment_enters(Rect { origin, size }, a, b) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// edge_simplify.go orthogonalSegmentEntersNode
fn orthogonal_segment_enters(rect: Rect, a: Point, b: Point) -> bool {
    let left = rect.origin.x + EPSILON;
    let right = rect.origin.x + rect.size.width - EPSILON;
    let top = rect.origin.y + EPSILON;
    let bottom = rect.origin.y + rect.size.height - EPSILON;
    if a.y == b.y {
        top < a.y && a.y < bottom && a.x.min(b.x) < right && a.x.max(b.x) > left
    } else if a.x == b.x {
        left < a.x && a.x < right && a.y.min(b.y) < bottom && a.y.max(b.y) > top
    } else {
        true
    }
}

/// Go math.Hypot.
fn hypot(p: f64, q: f64) -> f64 {
    let (mut p, mut q) = (p.abs(), q.abs());
    if p < q {
        std::mem::swap(&mut p, &mut q);
    }
    if p == 0.0 {
        return 0.0;
    }
    q /= p;
    #[cfg(target_arch = "aarch64")]
    {
        p * q.mul_add(q, 1.0).sqrt()
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        p * (1.0 + q * q).sqrt()
    }
}

// ---------------------------------------------------------------------------
// RefineOrdinaryDetours (ordinary_detours.go)

fn detour_edge(graph: &ArenaGraph, e: &ArenaEdge) -> bool {
    let (from, to) = (
        &graph.nodes[e.from.0 as usize],
        &graph.nodes[e.to.0 as usize],
    );
    let len = e.route.len();
    !e.is_invisible()
        && !e.is_curve
        && e.from != e.to
        && from.hierarchy.is_none()
        && to.hierarchy.is_none()
        && !e.has_table_column()
        && e.label.is_none()
        && e.source_arrowhead_label.is_none()
        && e.target_arrowhead_label.is_none()
        && (4..=6).contains(&len)
        && (from.container.is_some()
            || to.container.is_some()
            || (len == 4 && !has_arrow_to(e, e.from) && !has_arrow_to(e, e.to)))
}

fn refine_ordinary_detours(graph: &mut ArenaGraph) -> Result<(), RouteStageError> {
    if shortcut::input_too_large(graph)
        || !edges(graph)
            .iter()
            .any(|id| detour_edge(graph, &graph.edge_records[id.0 as usize]))
    {
        return Ok(());
    }
    run_stage(graph, "RefineOrdinaryDetours", |graph, guard| {
        let Some(labels) = route_obstacles(graph, guard)? else {
            return Ok(());
        };
        let env = Env {
            graph,
            nodes: &graph.node_order,
            edges: &edges(graph),
            labels: &labels,
            guard,
        };
        for &id in env.edges {
            let e = &graph.edge_records[id.0 as usize];
            if !detour_edge(graph, e) || in_tree(graph, e.from) || in_tree(graph, e.to) {
                continue;
            }
            if graph.nodes[e.from.0 as usize].container.is_some()
                || graph.nodes[e.to.0 as usize].container.is_some()
            {
                env.repair_boundary_detour(id)?;
            } else {
                env.repair_crossed_dogleg(id)?;
            }
        }
        Ok(())
    })
}

/// wallTransitions: `None` is Go's ambiguous `false`.
fn wall_transitions(graph: &ArenaGraph, points: &[Point], n: NodeId) -> Option<usize> {
    let mut count = 0;
    for i in 1..points.len() {
        let (a, b) = (points[i - 1], points[i]);
        let horizontal = a.y == b.y;
        let (lo, hi) = side_range(graph, n, horizontal);
        let (near, far) = side_range(graph, n, !horizontal);
        let track = coord(a, !horizontal);
        let (start, end) = (coord(a, horizontal), coord(b, horizontal));
        let (start, end) = (start.min(end), start.max(end));
        if track < near || track > far || end < lo || start > hi {
            continue;
        }
        if track == near || track == far || start == lo || end == lo || start == hi || end == hi {
            return None;
        }
        if start < lo && lo < end {
            count += 1;
        }
        if start < hi && hi < end {
            count += 1;
        }
    }
    Some(count)
}

impl Env<'_, '_> {
    fn repair_boundary_detour(&self, id: EdgeId) -> Result<(), RouteStageError> {
        let graph = self.graph;
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        let (mut ancestors, mut obstacles) = (Vec::new(), Vec::new());
        for &n in self.nodes {
            self.guard.add((1 + 2 * self.nodes.len()) as u64)?;
            let node = &graph.nodes[n.0 as usize];
            if n != e.from
                && n != e.to
                && node.is_container
                && (descendant(graph, e.from, n) || descendant(graph, e.to, n))
            {
                if node.is_invisible || !shape_rectangular(node.shape) {
                    return Ok(());
                }
                ancestors.push(n);
            } else {
                obstacles.push(n);
            }
        }
        let mut old = Vec::with_capacity(ancestors.len());
        for &n in &ancestors {
            let Some(count) = wall_transitions(graph, &points, n) else {
                return Ok(());
            };
            old.push(count);
        }
        let paint = self.with_nodes(&obstacles);
        for (i, &n) in ancestors.iter().enumerate() {
            if old[i] < 2 {
                continue;
            }
            let mut j = 1;
            while j + 2 < points.len() {
                let (p, q) = (points[j], points[j + 1]);
                let x_axis = p.x == q.x;
                let (lo, hi) = side_range(graph, n, x_axis);
                let lane = coord(p, x_axis);
                if lo <= lane && lane <= hi {
                    j += 1;
                    continue;
                }
                self.guard
                    .add((1 + paint.nodes.len() + self.labels.len()) as u64)?;
                let bands = paint.detour_bands(p, q, n, x_axis);
                for k in 1..bands.len() {
                    self.guard
                        .add((1 + ancestors.len() * points.len()) as u64)?;
                    if (bands[k] - bands[k - 1]).abs() < MARKER_PITCH {
                        continue;
                    }
                    let mid = ((bands[k] + bands[k - 1]) / 2.0).round();
                    let mut candidate = points.clone();
                    candidate[j] = at(p, x_axis, mid);
                    candidate[j + 1] = at(q, x_axis, mid);
                    if !orthogonal(&candidate) || length(&candidate) >= length(&points) {
                        continue;
                    }
                    let mut improved = true;
                    for (index, &ancestor) in ancestors.iter().enumerate() {
                        match wall_transitions(graph, &candidate, ancestor) {
                            Some(crossings)
                                if crossings <= old[index]
                                    && !(index == i && crossings >= old[index]) => {}
                            _ => {
                                improved = false;
                                break;
                            }
                        }
                    }
                    if !improved {
                        continue;
                    }
                    if paint.detour_clear(id, &candidate, true)? {
                        install(graph, id, &candidate);
                        return Ok(());
                    }
                }
                j += 1;
            }
        }
        Ok(())
    }

    /// detourBands
    fn detour_bands(&self, p: Point, q: Point, n: NodeId, x_axis: bool) -> Vec<f64> {
        let (lo, hi) = side_range(self.graph, n, x_axis);
        let mut bands = vec![lo, hi];
        let (a, b) = (coord(p, !x_axis), coord(q, !x_axis));
        let mut add = |rect: Rect| {
            let (l, r) = interval(rect, !x_axis);
            if a.min(b) <= r && l <= a.max(b) {
                let (l, r) = interval(rect, x_axis);
                bands.push(hi.min(lo.max(l)));
                bands.push(hi.min(lo.max(r)));
            }
        };
        for &other in self.nodes {
            add(node_box(self.graph, other));
        }
        for &label in self.labels {
            add(label);
        }
        bands.sort_by(f64::total_cmp);
        bands.dedup();
        if coord(p, x_axis) > hi {
            bands.reverse();
        }
        bands
    }

    /// detourClear
    fn detour_clear(
        &self,
        id: EdgeId,
        candidate: &[Point],
        fixed: bool,
    ) -> Result<bool, RouteStageError> {
        let graph = self.graph;
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        for endpoint in [e.from, e.to] {
            if !has_arrow_to(e, endpoint) {
                continue;
            }
            let (tip, next) = fan_endpoint(e, candidate, endpoint);
            let (old, second) = fan_endpoint(e, &points, endpoint);
            if hypot(tip.x - next.x, tip.y - next.y)
                < MIN_ARROWHEAD_CLEARANCE.min(hypot(old.x - second.x, old.y - second.y))
            {
                return Ok(false);
            }
        }
        for i in 1..candidate.len() {
            for j in i + 2..candidate.len() {
                if segments_meet(
                    candidate[i - 1],
                    candidate[i],
                    candidate[j - 1],
                    candidate[j],
                ) {
                    return Ok(false);
                }
            }
        }
        if !changed_route_clear(graph, self.nodes, e, candidate, &points, fixed, self.guard)? {
            return Ok(false);
        }
        self.corridor_clear(id, candidate)
    }

    fn repair_crossed_dogleg(&self, id: EdgeId) -> Result<(), RouteStageError> {
        let graph = self.graph;
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        if points.len() != 4
            || bends(&points) != 2
            || has_arrow_to(e, e.from)
            || has_arrow_to(e, e.to)
            || graph.nodes[e.from.0 as usize].is_container
            || graph.nodes[e.to.0 as usize].is_container
            || !ordinary_rectangle(graph, e.from)
            || !ordinary_rectangle(graph, e.to)
        {
            return Ok(());
        }
        let mut crossed = 0;
        for &other_id in self.edges {
            let other = &graph.edge_records[other_id.0 as usize];
            self.guard.add((points.len() * other.route.len()) as u64)?;
            if other.is_invisible()
                || other_id == id
                || other.from == e.from
                || other.to == e.from
                || other.from == e.to
                || other.to == e.to
            {
                continue;
            }
            if cross_on_straight_runs(&points, &route(graph, other_id)) {
                crossed += 1;
            }
        }
        if crossed < 2 {
            return Ok(());
        }
        let mut best = None;
        let old_length = length(&points);
        let mut best_length = old_length + (2.0 * SEGMENT_SPACING_BUFFER).min(old_length / 3.0);
        for face in [
            Orientation::Left,
            Orientation::Right,
            Orientation::Top,
            Orientation::Bottom,
        ] {
            let x_axis = face.is_horizontal();
            let (mut lo, mut hi) = side_range(graph, e.from, x_axis);
            for &n in self.nodes {
                let (l, r) = side_range(graph, n, x_axis);
                lo = lo.min(l);
                hi = hi.max(r);
            }
            let lane = if matches!(face, Orientation::Left | Orientation::Top) {
                lo - SEGMENT_SPACING_BUFFER / 2.0
            } else {
                hi + SEGMENT_SPACING_BUFFER / 2.0
            };
            let from = ports_by_orientation(graph, e.from, face);
            let to = ports_by_orientation(graph, e.to, face);
            for &p in &from {
                for &q in &to {
                    let candidate = [p, at(p, x_axis, lane), at(q, x_axis, lane), q];
                    let candidate_length = length(&candidate);
                    if !orthogonal(&candidate) || candidate_length >= best_length {
                        continue;
                    }
                    if self.detour_clear(id, &candidate, false)? {
                        best = Some(candidate);
                        best_length = candidate_length;
                    }
                }
            }
        }
        if let Some(best) = best {
            install(graph, id, &best);
        }
        Ok(())
    }
}

/// crossOnStraightRuns
fn cross_on_straight_runs(first: &[Point], second: &[Point]) -> bool {
    let clearance = 2.0 * CORNER_RADIUS;
    for i in 1..first.len() {
        for j in 1..second.len() {
            let (mut a, mut b, mut c, mut d) = (first[i - 1], first[i], second[j - 1], second[j]);
            if (a.x == b.x) == (c.x == d.x) {
                continue;
            }
            if a.x == b.x {
                std::mem::swap(&mut a, &mut c);
                std::mem::swap(&mut b, &mut d);
            }
            if a.x.min(b.x) + clearance < c.x
                && c.x < a.x.max(b.x) - clearance
                && c.y.min(d.y) + clearance < a.y
                && a.y < c.y.max(d.y) - clearance
            {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// RefineHierarchyCorridors (hierarchy_corridors.go)

fn hierarchy_corridor_edge(graph: &ArenaGraph, e: &ArenaEdge) -> bool {
    (e.route.len() == 3 || e.route.len() == 4)
        && free_fan_edge(graph, e)
        && !e.is_curve
        && graph.nodes[e.from.0 as usize].container == graph.nodes[e.to.0 as usize].container
}

fn refine_hierarchy_corridors(graph: &mut ArenaGraph) -> Result<(), RouteStageError> {
    if shortcut::input_too_large(graph)
        || !edges(graph)
            .iter()
            .any(|id| hierarchy_corridor_edge(graph, &graph.edge_records[id.0 as usize]))
    {
        return Ok(());
    }
    run_stage(graph, "RefineHierarchyCorridors", |graph, guard| {
        let Some(labels) = route_obstacles(graph, guard)? else {
            return Ok(());
        };
        let env = Env {
            graph,
            nodes: &graph.node_order,
            edges: &edges(graph),
            labels: &labels,
            guard,
        };
        for &id in env.edges {
            guard.step()?;
            let e = &graph.edge_records[id.0 as usize];
            if !hierarchy_corridor_edge(graph, e) || in_tree(graph, e.from) || in_tree(graph, e.to)
            {
                continue;
            }
            let old = route(graph, id);
            let mut candidates = Vec::new();
            if old.len() == 3 {
                if let Some(points) = shorten_shared_exit(graph, id, &old, guard)? {
                    candidates.push(points);
                }
            } else if u_shaped(&old) {
                if let Some(points) = contract_exterior_lane(graph, env.nodes, &old, guard)? {
                    candidates.push(points);
                }
            } else if s_shaped(&old) {
                candidates = straight_hierarchy_lanes(graph, e, &old);
            }
            for points in candidates {
                if !orthogonal(&points) || length(&points) >= length(&old) - EPSILON {
                    continue;
                }
                let (n, m) = (old.len(), points.len());
                if !same_direction(old[0], old[1], points[0], points[1])
                    || !same_direction(old[n - 2], old[n - 1], points[m - 2], points[m - 1])
                {
                    continue;
                }
                if !shortcut::geometry_safe(
                    graph,
                    id,
                    &RoutePoints::literal(&points),
                    &labels,
                    false,
                    guard,
                )? {
                    continue;
                }
                if env.corridor_clear(id, &points)? {
                    install(graph, id, &points);
                    break;
                }
            }
        }
        Ok(())
    })
}

/// corridorSlidingPort
fn sliding_port(graph: &ArenaGraph, n: NodeId, p: Point, x_axis: bool, value: f64) -> bool {
    if !automatic_fan_face(graph, n) {
        return false;
    }
    let (lo, hi) = side_range(graph, n, x_axis);
    let (near, far) = side_range(graph, n, !x_axis);
    let face = coord(p, !x_axis);
    (face == near || face == far)
        && value >= lo + MARKER_PITCH / 2.0
        && value <= hi - MARKER_PITCH / 2.0
}

/// straightHierarchyLanes
fn straight_hierarchy_lanes(
    graph: &ArenaGraph,
    e: &ArenaEdge,
    points: &[Point],
) -> Vec<Vec<Point>> {
    let (p, q) = (points[0], points[3]);
    let x_axis = p.x == points[1].x;
    let (a, b) = side_range(graph, e.from, x_axis);
    let (c, d) = side_range(graph, e.to, x_axis);
    let (lo, hi) = (a.max(c), b.min(d));
    if lo >= hi {
        return Vec::new();
    }
    let mut result = Vec::new();
    for lane in [
        coord(p, x_axis),
        coord(q, x_axis),
        ((lo + hi) / 2.0).round(),
    ] {
        if sliding_port(graph, e.from, p, x_axis, lane)
            && sliding_port(graph, e.to, q, x_axis, lane)
        {
            result.push(vec![at(p, x_axis, lane), at(q, x_axis, lane)]);
        }
    }
    result
}

/// contractExteriorLane
fn contract_exterior_lane(
    graph: &ArenaGraph,
    nodes: &[NodeId],
    p: &[Point],
    guard: &RouteAtomicGuard<'_>,
) -> Result<Option<Vec<Point>>, RouteStageError> {
    let x_axis = p[0].x != p[1].x;
    let sign = 1.0f64.copysign(coord(p[1], x_axis) - coord(p[0], x_axis));
    let (u, v) = (coord(p[1], !x_axis), coord(p[2], !x_axis));
    let mut outer = f64::NEG_INFINITY;
    for &n in nodes {
        guard.step()?;
        let (lo, hi) = side_range(graph, n, !x_axis);
        if lo > u.max(v) || hi < u.min(v) {
            continue;
        }
        let (lo, hi) = side_range(graph, n, x_axis);
        outer = outer.max((sign * lo).max(sign * hi));
    }
    let lane = sign * (outer + SEGMENT_SPACING_BUFFER);
    if lane.is_infinite() || sign * (coord(p[1], x_axis) - lane) <= EPSILON {
        return Ok(None);
    }
    Ok(Some(vec![
        p[0],
        at(p[1], x_axis, lane),
        at(p[2], x_axis, lane),
        p[3],
    ]))
}

/// shortenSharedExit
fn shorten_shared_exit(
    graph: &ArenaGraph,
    id: EdgeId,
    p: &[Point],
    guard: &RouteAtomicGuard<'_>,
) -> Result<Option<Vec<Point>>, RouteStageError> {
    let e = &graph.edge_records[id.0 as usize];
    if arrow(e, false) != "none" || length(&p[..2]) < SEGMENT_SPACING_BUFFER {
        return Ok(None);
    }
    let mut sharing = None;
    for other_id in graph.nodes[e.from.0 as usize].edges.read() {
        guard.step()?;
        if other_id == id {
            continue;
        }
        let other = &graph.edge_records[other_id.0 as usize];
        let other_points = route(graph, other_id);
        if other.to == e.from && other_points[other_points.len() - 1] == p[0] {
            return Ok(None);
        }
        if other.from != e.from || other_points[0] != p[0] {
            continue;
        }
        if sharing.is_some()
            || other.to == e.to
            || other.from == other.to
            || arrow(other, false) != "none"
            || !same_direction(p[0], p[1], other_points[0], other_points[1])
            || length(&other_points[..2]) <= length(&p[..2])
        {
            return Ok(None);
        }
        sharing = Some(other_id);
    }
    if sharing.is_none() {
        return Ok(None);
    }
    let x_axis = p[0].x == p[1].x;
    let lane = coord(p[0], x_axis)
        + SEGMENT_SPACING_BUFFER.copysign(coord(p[2], x_axis) - coord(p[1], x_axis));
    if !sliding_port(graph, e.from, p[0], x_axis, lane) {
        return Ok(None);
    }
    Ok(Some(vec![
        at(p[0], x_axis, lane),
        at(p[1], x_axis, lane),
        p[2],
    ]))
}

// ---------------------------------------------------------------------------
// RefineHierarchyFanPorts (hierarchy_fan_clearance.go)

fn refine_hierarchy_fan_ports(graph: &mut ArenaGraph) -> Result<(), RouteStageError> {
    if graph.node_order.len() > 256 || graph.edge_order.len() > 256 {
        return Ok(());
    }
    let mut points = 0;
    for id in edges(graph) {
        points += graph.edge_records[id.0 as usize].route.len();
        if points > 1024 {
            return Ok(());
        }
    }
    run_stage(graph, "RefineHierarchyFanPorts", |graph, guard| {
        if !graph.node_order.iter().any(|n| {
            let node = &graph.nodes[n.0 as usize];
            node.hierarchy.is_some() && node.edges.len() >= 2
        }) {
            return Ok(());
        }
        let Some(labels) = route_obstacles(graph, guard)? else {
            return Ok(());
        };
        let env = Env {
            graph,
            nodes: &graph.node_order,
            edges: &edges(graph),
            labels: &labels,
            guard,
        };
        for &n in env.nodes {
            if !automatic_fan_face(graph, n) || graph.nodes[n.0 as usize].edges.len() < 2 {
                continue;
            }
            for face in [
                Orientation::Top,
                Orientation::Right,
                Orientation::Bottom,
                Orientation::Left,
            ] {
                env.refine_face(n, face)?;
            }
        }
        for &id in env.edges {
            env.slide_straight_fan_lane(id)?;
        }
        Ok(())
    })
}

#[derive(Clone)]
struct FanLane {
    edge: EdgeId,
    tip: Point,
    elbow: Point,
    end: Point,
    positive: bool,
    distance: f64,
}

/// route_stage_guard.go stableSortRouteValues: a bottom-up merge sort that
/// charges every merge output and copy.
fn stable_sort<T: Clone>(
    values: &mut [T],
    less: impl Fn(&T, &T) -> bool,
    guard: &RouteAtomicGuard<'_>,
) -> Result<(), RouteStageError> {
    let len = values.len();
    if len < 2 {
        return guard.step();
    }
    let mut temporary = values.to_vec();
    let mut width = 1;
    while width < len {
        let mut start = 0;
        while start < len {
            let mid = (start + width).min(len);
            let end = (start + 2 * width).min(len);
            let (mut i, mut j) = (start, mid);
            for slot in &mut temporary[start..end] {
                guard.step()?;
                if j >= end || (i < mid && !less(&values[j], &values[i])) {
                    *slot = values[i].clone();
                    i += 1;
                } else {
                    *slot = values[j].clone();
                    j += 1;
                }
            }
            start = end;
        }
        guard.add(len as u64)?;
        values.clone_from_slice(&temporary);
        width *= 2;
    }
    Ok(())
}

impl Env<'_, '_> {
    /// fanObstacles.refineFace
    fn refine_face(&self, n: NodeId, face: Orientation) -> Result<(), RouteStageError> {
        let graph = self.graph;
        let bounds = node_box(graph, n);
        let vertical = face.is_vertical();
        let mut lanes = Vec::<FanLane>::new();
        let mut slots = Vec::new();
        let mut marked = false;
        for id in graph.nodes[n.0 as usize].edges.read() {
            self.guard.step()?;
            let e = &graph.edge_records[id.0 as usize];
            let points = route(graph, id);
            let (p, q) = fan_endpoint(e, &points, n);
            if fan_face(bounds, p, q) != face {
                continue;
            }
            if !free_fan_edge(graph, e) || points.len() != 3 {
                return Ok(());
            }
            // pointsAt: the third point from n.
            let end = if e.from == n { points[2] } else { points[0] };
            let t = coord(p, vertical);
            let u = coord(end, vertical);
            if u == t || coord(end, !vertical) != coord(q, !vertical) {
                return Ok(());
            }
            if let Some(first) = lanes.first() {
                let first = &graph.edge_records[first.edge.0 as usize];
                let toward = |edge: &ArenaEdge| arrow(edge, n != edge.from).to_owned();
                if toward(e) != toward(first) || !equivalent_styles(&e.style, &first.style) {
                    return Ok(());
                }
            }
            lanes.push(FanLane {
                edge: id,
                tip: p,
                elbow: q,
                end,
                positive: u > t,
                distance: (q.x - p.x).abs() + (q.y - p.y).abs(),
            });
            slots.push(t);
            marked = has_arrow_to(e, n);
        }
        if lanes.len() < 2 {
            return Ok(());
        }
        slots.sort_by(f64::total_cmp);
        let repeated = slots.windows(2).any(|w| w[1] == w[0]);
        stable_sort(
            &mut lanes,
            |a, b| {
                if a.positive != b.positive {
                    return !a.positive;
                }
                if a.positive {
                    a.distance > b.distance
                } else {
                    a.distance < b.distance
                }
            },
            self.guard,
        )?;
        if lanes
            .windows(2)
            .any(|w| w[1].positive == w[0].positive && w[1].distance == w[0].distance)
        {
            return Ok(());
        }
        let original = lanes
            .iter()
            .map(|l| coord(l.tip, vertical))
            .collect::<Vec<_>>();
        if !repeated && slots == original {
            return Ok(());
        }
        let mut candidates = vec![slots.clone()];
        let (lo, hi) = face_span(bounds, face);
        let gap = if marked {
            MARKER_PITCH
        } else {
            MARKER_PITCH / 2.0
        };
        let width = (lanes.len() - 1) as f64 * gap;
        if repeated && width + MARKER_PITCH <= hi - lo {
            let start = if lanes[0].positive {
                hi - MARKER_PITCH / 2.0 - width
            } else if !lanes[lanes.len() - 1].positive {
                lo + MARKER_PITCH / 2.0
            } else {
                lo + (hi - lo - width) / 2.0
            };
            #[cfg(target_arch = "aarch64")]
            let spaced = (0..slots.len())
                .map(|i| (i as f64).mul_add(gap, start))
                .collect::<Vec<_>>();
            #[cfg(not(target_arch = "aarch64"))]
            let spaced = (0..slots.len())
                .map(|i| start + i as f64 * gap)
                .collect::<Vec<_>>();
            candidates.push(spaced);
        }
        for proposed in candidates.iter().rev() {
            if &original == proposed {
                continue;
            }
            if !self.fan_strip_clear(n, face, &lanes, proposed, marked)? {
                continue;
            }
            for (i, lane) in lanes.iter().enumerate() {
                let mut points = route(graph, lane.edge);
                let (mut tip, mut elbow) = (lane.tip, lane.elbow);
                if vertical {
                    tip.x = proposed[i];
                    elbow.x = proposed[i];
                } else {
                    tip.y = proposed[i];
                    elbow.y = proposed[i];
                }
                let index = if graph.edge_records[lane.edge.0 as usize].to == n {
                    2
                } else {
                    0
                };
                points[index] = tip;
                points[1] = elbow;
                install(graph, lane.edge, &points);
            }
            return Ok(());
        }
        Ok(())
    }

    /// fanObstacles.fanStripClear
    fn fan_strip_clear(
        &self,
        n: NodeId,
        face: Orientation,
        lanes: &[FanLane],
        slots: &[f64],
        marked: bool,
    ) -> Result<bool, RouteStageError> {
        let graph = self.graph;
        let vertical = face.is_vertical();
        let (mut tlo, mut thi, mut nlo, mut nhi) = (
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        let mut ignore = Vec::with_capacity(lanes.len());
        let mut delta = 0.0;
        let (mut before_shared, mut after_shared) = (0.0, 0.0);
        self.guard.add((lanes.len() * lanes.len()) as u64)?;
        for (i, l) in lanes.iter().enumerate() {
            let e = &graph.edge_records[l.edge.0 as usize];
            let (t, u, v) = (coord(l.tip, vertical), coord(l.end, vertical), slots[i]);
            if l.distance < CORNER_RADIUS
                || (u - v).abs().min((u - t).abs()) < 2.0 * CORNER_RADIUS
                || marked && l.distance < MARKER_PITCH
            {
                return Ok(false);
            }
            for (j, m) in lanes[..i].iter().enumerate() {
                if coord(m.tip, vertical) == t {
                    before_shared += m.distance.min(l.distance);
                }
                if slots[j] == v {
                    after_shared += m.distance.min(l.distance);
                }
            }
            if (u - v) * (u - t) <= 0.0 {
                return Ok(false);
            }
            let adjacent = if e.from == n { e.to } else { e.from };
            if has_arrow_to(e, adjacent) && (u - v).abs() < MARKER_PITCH.min((u - t).abs()) {
                return Ok(false);
            }
            delta += (u - v).abs() - (u - t).abs();
            tlo = tlo.min(t).min(v);
            thi = thi.max(t).max(v);
            let (a, b) = (coord(l.tip, !vertical), coord(l.elbow, !vertical));
            nlo = nlo.min(a).min(b);
            nhi = nhi.max(a).max(b);
            ignore.push(l.edge);
        }
        if delta > EPSILON || after_shared > before_shared + EPSILON {
            return Ok(false);
        }
        let padding = CORNER_RADIUS + 1.0;
        tlo -= padding;
        thi += padding;
        let region = if vertical {
            box_at(tlo, nlo, thi - tlo, nhi - nlo)
        } else {
            box_at(nlo, tlo, nhi - nlo, thi - tlo)
        };
        for l in lanes {
            let e = &graph.edge_records[l.edge.0 as usize];
            let adjacent = if e.from == n { e.to } else { e.from };
            if node_marker_box(e, adjacent, l.end, l.elbow)
                .ok()
                .flatten()
                .is_some_and(|marker| marker.overlaps(region))
            {
                return Ok(false);
            }
        }
        self.clear(region, n, None, &ignore)
    }

    /// fanObstacles.slideStraightFanLane
    fn slide_straight_fan_lane(&self, id: EdgeId) -> Result<(), RouteStageError> {
        let graph = self.graph;
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        if points.len() != 2
            || !free_fan_edge(graph, e)
            || !automatic_fan_face(graph, e.from)
            || !automatic_fan_face(graph, e.to)
        {
            return Ok(());
        }
        if !has_arrow_to(e, e.to) || graph.nodes[e.to.0 as usize].edges.len() < 2 {
            return Ok(());
        }
        let (p, q) = (points[0], points[1]);
        let face = fan_face(node_box(graph, e.from), p, q);
        if face == Orientation::None || fan_face(node_box(graph, e.to), q, p) != face.opposite() {
            return Ok(());
        }
        let (lo, hi) = face_span(node_box(graph, e.from), face);
        let (to_lo, to_hi) = face_span(node_box(graph, e.to), face);
        let (lo, hi) = (lo.max(to_lo), hi.min(to_hi));
        if hi - lo < MARKER_PITCH {
            return Ok(());
        }
        let mut slots = vec![lo, hi];
        let mut shared = false;
        for n in [e.from, e.to] {
            let side = if n == e.to { face.opposite() } else { face };
            let bounds = node_box(graph, n);
            for other_id in graph.nodes[n.0 as usize].edges.read() {
                self.guard.step()?;
                if other_id == id {
                    continue;
                }
                let other = &graph.edge_records[other_id.0 as usize];
                let other_points = route(graph, other_id);
                let (a, b) = fan_endpoint(other, &other_points, n);
                if fan_face(bounds, a, b) != side {
                    continue;
                }
                let t = coord(a, side.is_vertical());
                if t > lo && t < hi {
                    slots.push(t);
                }
                shared = shared || n == e.to && a == q && has_arrow_to(other, n);
            }
        }
        if !shared {
            return Ok(());
        }
        slots.sort_by(f64::total_cmp);
        for i in 1..slots.len() {
            if slots[i] - slots[i - 1] < MARKER_PITCH * 2.0 {
                continue;
            }
            let t = (slots[i] + slots[i - 1]) / 2.0;
            let (mut a, mut b) = (p, q);
            if face.is_vertical() {
                a.x = t;
                b.x = t;
            } else {
                a.y = t;
                b.y = t;
            }
            let (mut x, mut y) = (a.x.min(b.x), a.y.min(b.y));
            let (mut w, mut h) = ((a.x - b.x).abs(), (a.y - b.y).abs());
            if face.is_vertical() {
                x -= MARKER_PITCH / 2.0;
                w = MARKER_PITCH;
            } else {
                y -= MARKER_PITCH / 2.0;
                h = MARKER_PITCH;
            }
            if self.clear(box_at(x, y, w, h), e.from, Some(e.to), &[id])? {
                install(graph, id, &[a, b]);
                return Ok(());
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// RefineOrdinaryLabelRoutes (selected_label_clearance.go)

#[derive(Clone, Copy)]
struct Ink {
    rect: Rect,
    text: bool,
    shaft: bool,
}

fn edge_label_ink(e: &ArenaEdge, p: &[Point]) -> Option<Vec<Ink>> {
    edge_label_ink_at(e, p, e.label.as_ref().map(|label| label.position))
}

fn edge_label_ink_at(
    e: &ArenaEdge,
    p: &[Point],
    caption: Option<LabelPosition>,
) -> Option<Vec<Ink>> {
    let mut ink = lane_boxes_at(e, p, caption)
        .into_iter()
        .map(|rect| Ink {
            rect,
            text: true,
            shaft: false,
        })
        .collect::<Vec<_>>();
    for i in 1..p.len() {
        ink.push(Ink {
            rect: strip(p[i - 1], p[i]),
            text: false,
            shaft: true,
        });
        if let Some(corner) = corner_bounds(p, i) {
            ink.push(Ink {
                rect: corner,
                text: false,
                shaft: false,
            });
        }
    }
    let last = p.len() - 1;
    for (target, tip, next) in [(false, p[0], p[1]), (true, p[last], p[last - 1])] {
        if let Some(marker) = marker_box(e, target, tip, next).ok()? {
            ink.push(Ink {
                rect: marker,
                text: false,
                shaft: false,
            });
        }
    }
    Some(ink)
}

fn overlap_area(a: Rect, b: Rect) -> f64 {
    if !a.overlaps(b) {
        return 0.0;
    }
    let x = (a.origin.x + a.size.width).min(b.origin.x + b.size.width) - a.origin.x.max(b.origin.x);
    let y =
        (a.origin.y + a.size.height).min(b.origin.y + b.size.height) - a.origin.y.max(b.origin.y);
    x * y
}

fn same_rect(a: Rect, b: Rect) -> bool {
    a.origin == b.origin && a.size.width == b.size.width && a.size.height == b.size.height
}

/// textClearanceGain; -1 vetoes.
fn text_clearance_gain(before: &[Ink], after: &[Ink], obstacles: &[Ink]) -> i64 {
    if before.len() != after.len() {
        return -1;
    }
    let mut gain = 0;
    for (i, a) in after.iter().enumerate() {
        let b = before[i];
        for (j, other) in after[..i].iter().enumerate() {
            if (a.text || other.text)
                && overlap_area(a.rect, other.rect) > overlap_area(b.rect, before[j].rect)
            {
                return -1;
            }
        }
        if same_rect(a.rect, b.rect) {
            continue;
        }
        for o in obstacles {
            let (was, now) = (overlap_area(b.rect, o.rect), overlap_area(a.rect, o.rect));
            if now > was {
                return -1;
            }
            if was > 0.0 && now == 0.0 && (a.text || o.text) {
                gain += 1;
            }
        }
    }
    gain
}

fn node_text_box(graph: &ArenaGraph, n: NodeId) -> Option<Rect> {
    labels::positioned_node_label_rect(graph, n)
}

/// label.Position.IsOutside
fn is_outside(position: LabelPosition) -> bool {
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

fn has_node_label(graph: &ArenaGraph, n: NodeId) -> bool {
    graph.nodes[n.0 as usize].label_size.is_some()
}

fn refine_ordinary_label_routes(graph: &mut ArenaGraph) -> Result<(), LayoutError> {
    let graph = &*graph;
    if graph.node_order.len() > 32
        || graph.edge_order.len() > 32
        || shortcut::input_too_large(graph)
    {
        return crate::internal::check_cancellation();
    }
    let mut has_labels = false;
    let mut nodes = Vec::new();
    for &n in &graph.node_order {
        let node = &graph.nodes[n.0 as usize];
        if !ordinary_rectangle(graph, n)
            || node.is_container
            || node.sequence.is_some()
            || node.has_icon
        {
            return crate::internal::check_cancellation();
        }
        nodes.push(Ink {
            rect: node_box(graph, n),
            text: false,
            shaft: false,
        });
        if has_node_label(graph, n)
            && node.label_position != LabelPosition::Unset
            && let Some(rect) = node_text_box(graph, n)
        {
            nodes.push(Ink {
                rect,
                text: true,
                shaft: false,
            });
            has_labels = has_labels || is_outside(node.label_position);
        }
    }
    let ids = edges(graph);
    for &id in &ids {
        let e = &graph.edge_records[id.0 as usize];
        if e.is_invisible()
            || e.is_curve
            || e.has_table_column()
            || !shortcut::orthogonal(&e.route)
            || !standard_radius(e.style.border_radius.as_deref())
        {
            return crate::internal::check_cancellation();
        }
        has_labels = has_labels
            || e.source_arrowhead_label.is_some()
            || e.target_arrowhead_label.is_some()
            || e.from == e.to && e.label.is_some();
    }
    if !has_labels {
        return crate::internal::check_cancellation();
    }
    let mut ink = Vec::with_capacity(ids.len());
    for &id in &ids {
        let Some(paint) = edge_label_ink(&graph.edge_records[id.0 as usize], &route(graph, id))
        else {
            return crate::internal::check_cancellation();
        };
        ink.push(paint);
    }
    for loops in [true, false] {
        for (i, &id) in ids.iter().enumerate() {
            crate::internal::check_cancellation()?;
            let e = &graph.edge_records[id.0 as usize];
            if (e.from == e.to) != loops {
                continue;
            }
            let points = route(graph, id);
            let candidates = if loops {
                label_loop_corners(graph, id, &points)
            } else {
                label_port_lanes(graph, id, &points)
            };
            if candidates.is_empty() {
                continue;
            }
            let mut obstacles = nodes.clone();
            for (j, other) in ink.iter().enumerate() {
                if i != j {
                    obstacles.extend_from_slice(other);
                }
            }
            let mut best_gain = 0;
            let mut best_length = f64::INFINITY;
            let mut best = None;
            for p in candidates {
                crate::internal::check_cancellation()?;
                let Some(paint) = edge_label_ink(e, &p) else {
                    continue;
                };
                let gain = text_clearance_gain(&ink[i], &paint, &obstacles);
                let candidate_length = length(&p);
                if gain > 0
                    && (gain > best_gain || gain == best_gain && candidate_length < best_length)
                {
                    best_gain = gain;
                    best_length = candidate_length;
                    best = Some((p, paint));
                }
            }
            if let Some((p, paint)) = best {
                install(graph, id, &p);
                ink[i] = paint;
            }
        }
    }
    crate::internal::check_cancellation()
}

fn label_loop_corners(graph: &ArenaGraph, id: EdgeId, points: &[Point]) -> Vec<Vec<Point>> {
    let e = &graph.edge_records[id.0 as usize];
    if points.len() != 5
        || bends(points) != 3
        || e.label.is_none()
            && e.source_arrowhead_label.is_none()
            && e.target_arrowhead_label.is_none()
    {
        return Vec::new();
    }
    for other_id in graph.nodes[e.from.0 as usize].edges.read() {
        let other = &graph.edge_records[other_id.0 as usize];
        if other_id != id && other.from == other.to {
            return Vec::new();
        }
    }
    let b = node_box(graph, e.from);
    let c = Point {
        x: b.origin.x + b.size.width / 2.0,
        y: b.origin.y + b.size.height / 2.0,
    };
    let mut candidates = Vec::new();
    for flip in [(false, true), (true, false), (true, true)] {
        let p = points
            .iter()
            .map(|old| Point {
                x: if flip.0 { 2.0 * c.x - old.x } else { old.x },
                y: if flip.1 { 2.0 * c.y - old.y } else { old.y },
            })
            .collect::<Vec<_>>();
        candidates.push(p.clone());
        for target in [false, true] {
            let (first, elbow) = if target { (4, 3) } else { (0, 1) };
            if target && e.target_arrowhead_label.is_none()
                || !target && e.source_arrowhead_label.is_none()
            {
                continue;
            }
            let x = p[first].y == p[elbow].y;
            let mut lane = coord(p[elbow], x);
            lane += CORNER_RADIUS.copysign(lane - coord(p[first], x));
            let mut extended = p.clone();
            extended[elbow] = at(p[elbow], x, lane);
            extended[2] = at(p[2], x, lane);
            candidates.push(extended);
        }
    }
    candidates
}

fn label_port_lanes(graph: &ArenaGraph, id: EdgeId, points: &[Point]) -> Vec<Vec<Point>> {
    let e = &graph.edge_records[id.0 as usize];
    let mut candidates = Vec::new();
    for n in [e.from, e.to] {
        let bounds = node_box(graph, n);
        let (tip, next) = fan_endpoint(e, points, n);
        let face = fan_face(bounds, tip, next);
        if face == Orientation::None {
            continue;
        }
        let x = face.is_vertical();
        let slot = coord(tip, x);
        let mut slots = Vec::new();
        let node = &graph.nodes[n.0 as usize];
        if has_node_label(graph, n)
            && is_outside(node.label_position)
            && let Some(text) = node_text_box(graph, n)
        {
            let (lo, hi) = interval(text, x);
            let (perpendicular_lo, perpendicular_hi) = interval(text, !x);
            let (a, b) = (coord(tip, !x), coord(next, !x));
            if slot >= lo - MARKER_PITCH / 2.0
                && slot <= hi + MARKER_PITCH / 2.0
                && a.min(b) < perpendicular_hi
                && a.max(b) > perpendicular_lo
            {
                slots.push(lo - MARKER_PITCH / 2.0 - 1.0);
                slots.push(hi + MARKER_PITCH / 2.0 + 1.0);
            }
        }
        if let Some(own) = labels::arrowhead_label_rect_for_route(e, points, n == e.to) {
            let (a, b) = interval(own, x);
            for other_id in graph.nodes[n.0 as usize].edges.read() {
                let other = &graph.edge_records[other_id.0 as usize];
                if other_id == id || other.from == other.to {
                    continue;
                }
                let Some(text) = labels::arrowhead_label_rect_for_route(
                    other,
                    &route(graph, other_id),
                    n == other.to,
                ) else {
                    continue;
                };
                if !own.overlaps(text) {
                    continue;
                }
                let (lo, hi) = interval(text, x);
                slots.push(slot + lo - b - LABEL_PADDING);
                slots.push(slot + hi - a + LABEL_PADDING);
            }
        }
        slots.sort_by(f64::total_cmp);
        slots.dedup();
        for s in slots {
            let lane = s.round();
            let (lo, hi) = face_span(bounds, face);
            if lane < lo + MARKER_PITCH / 2.0 || lane > hi - MARKER_PITCH / 2.0 {
                continue;
            }
            let mut p = points.to_vec();
            let (first, second) = if n == e.to {
                (p.len() - 1, p.len() - 2)
            } else {
                (0, 1)
            };
            p[first] = at(p[first], x, lane);
            p[second] = at(p[second], x, lane);
            if p.len() == 2 {
                let other = if n == e.from { e.to } else { e.from };
                let other_bounds = node_box(graph, other);
                let other_face = fan_face(other_bounds, p[second], p[first]);
                let (lo, hi) = face_span(other_bounds, other_face);
                if other_face == Orientation::None
                    || lane < lo + MARKER_PITCH / 2.0
                    || lane > hi - MARKER_PITCH / 2.0
                {
                    continue;
                }
            } else {
                let i = 2 * second - first;
                if !same_direction(points[second], points[i], p[second], p[i]) {
                    continue;
                }
            }
            candidates.push(p);
        }
    }
    candidates
}

// ---------------------------------------------------------------------------
// RefineLabeledLanes (labeled_lanes.go, reciprocal_lanes.go)

fn can_refine_labeled_lanes(graph: &ArenaGraph) -> bool {
    let ids = edges(graph);
    if graph.node_order.len() != 2 || ids.len() < 2 || ids.len() > 16 {
        return false;
    }
    for &n in &graph.node_order {
        let node = &graph.nodes[n.0 as usize];
        if node.is_container
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || node.has_icon
            || node.sequence.is_some()
            || (has_node_label(graph, n) && is_outside(node.label_position))
            || !square_type(node.shape)
        {
            return false;
        }
    }
    let (first, second) = (
        &graph.edge_records[ids[0].0 as usize],
        &graph.edge_records[ids[1].0 as usize],
    );
    let reciprocal = ids.len() == 2 && first.from == second.to && first.to == second.from;
    let mut labeled = false;
    for &id in &ids {
        let e = &graph.edge_records[id.0 as usize];
        let len = e.route.len();
        if e.from == e.to
            || e.is_invisible()
            || e.is_curve
            || e.has_table_column()
            || (len != 2 && !(reciprocal && len == 4))
            || !standard_stroke(e.style.stroke_width.as_deref())
            || !standard_radius(e.style.border_radius.as_deref())
        {
            return false;
        }
        labeled = labeled
            || e.label.is_some()
            || e.source_arrowhead_label.is_some()
            || e.target_arrowhead_label.is_some();
    }
    labeled
}

struct LabeledLane {
    edge: EdgeId,
    points: Vec<Point>,
    slot: f64,
    labels: Vec<Rect>,
}

fn move_lane(lane: &LabeledLane, slot: f64, x: bool) -> Vec<Point> {
    lane.points.iter().map(|&p| at(p, x, slot)).collect()
}

fn install_lanes(graph: &ArenaGraph, lanes: &[LabeledLane], slots: &[f64], x: bool) {
    for (i, lane) in lanes.iter().enumerate() {
        if lane.slot != slots[i] {
            install(graph, lane.edge, &move_lane(lane, slots[i], x));
        }
    }
}

fn lane_labels_clear(graph: &ArenaGraph, lanes: &[LabeledLane], slots: &[f64], x: bool) -> bool {
    let (mut text, mut ink) = (Vec::new(), Vec::new());
    for (i, lane) in lanes.iter().enumerate() {
        let e = &graph.edge_records[lane.edge.0 as usize];
        let points = move_lane(lane, slots[i], x);
        for rect in lane_boxes(e, &points) {
            text.push((i, rect));
        }
        let (p, q) = (points[0], points[points.len() - 1]);
        ink.push((i, strip(p, q)));
        for n in [e.from, e.to] {
            let (tip, next) = fan_endpoint(e, &points, n);
            if let Ok(Some(marker)) = node_marker_box(e, n, tip, next) {
                ink.push((i, marker));
            }
        }
    }
    for (i, &(owner, rect)) in text.iter().enumerate() {
        if text[..i].iter().any(|(_, other)| rect.overlaps(*other)) {
            return false;
        }
        if ink
            .iter()
            .any(|&(other_owner, other)| owner != other_owner && rect.overlaps(other))
        {
            return false;
        }
        if graph
            .node_order
            .iter()
            .any(|&n| rect.overlaps(node_box(graph, n)))
        {
            return false;
        }
    }
    true
}

fn refine_labeled_lanes(graph: &mut ArenaGraph) {
    let graph = &*graph;
    if !can_refine_labeled_lanes(graph) {
        return;
    }
    let ids = edges(graph);
    for &id in &ids {
        if graph.edge_records[id.0 as usize].route.len() != 2 {
            straighten_labeled_reciprocal(graph, &ids, id);
            return;
        }
    }
    let first = &graph.edge_records[ids[0].0 as usize];
    let first_points = route(graph, ids[0]);
    let (source, target) = (first_points[0], first_points[first_points.len() - 1]);
    let x = source.x == target.x;
    let flow = |p: Point| coord(p, !x);
    let (start, end) = (flow(source), flow(target));
    if start == end {
        return;
    }
    let (lo, hi) = interval(node_box(graph, first.from), x);
    let (l, r) = interval(node_box(graph, first.to), x);
    let (lo, hi) = (lo.max(l), hi.min(r));
    let mut lanes = Vec::new();
    for &id in &ids {
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        let (a, b) = (points[0], points[points.len() - 1]);
        let slot = coord(a, x);
        if slot != coord(b, x)
            || flow(a).min(flow(b)) != start.min(end)
            || flow(a).max(flow(b)) != start.max(end)
        {
            return;
        }
        for n in [e.from, e.to] {
            let (tip, next) = fan_endpoint(e, &points, n);
            let (near, far) = interval(node_box(graph, n), !x);
            if (flow(tip) != near || flow(next) >= near) && (flow(tip) != far || flow(next) <= far)
            {
                return;
            }
            if node_marker_box(e, n, tip, next).is_err() {
                return;
            }
        }
        let labels = lane_boxes(e, &points);
        lanes.push(LabeledLane {
            edge: id,
            points,
            slot,
            labels,
        });
    }
    lanes.sort_by(|a, b| a.slot.total_cmp(&b.slot));
    let mut slots = lanes.iter().map(|lane| lane.slot).collect::<Vec<_>>();
    if lane_labels_clear(graph, &lanes, &slots, x) {
        return;
    }
    if lanes.len() == 2
        && graph.edge_records[lanes[0].edge.0 as usize].from
            != graph.edge_records[lanes[1].edge.0 as usize].from
    {
        slots.swap(0, 1);
        if lane_labels_clear(graph, &lanes, &slots, x) {
            install_lanes(graph, &lanes, &slots, x);
            return;
        }
    }
    let n = lanes.len();
    const PADDING: f64 = 2.0;
    let mut gaps = vec![vec![0.0; n]; n];
    let (mut left, mut right) = (lo, hi);
    for i in 0..n {
        let a = &lanes[i];
        for &rect in &a.labels {
            let (u, v) = interval(rect, x);
            left = left.min(u);
            right = right.max(v);
        }
        for j in i + 1..n {
            let b = &lanes[j];
            let mut gap = MARKER_PITCH;
            for &rect in &a.labels {
                let (_, v) = interval(rect, x);
                gap = gap.max(v - a.slot + PADDING);
            }
            for &rect in &b.labels {
                let (u, _) = interval(rect, x);
                gap = gap.max(b.slot - u + PADDING);
            }
            for &p in &a.labels {
                let (_, pmax) = interval(p, x);
                let (p0, p1) = interval(p, !x);
                for &q in &b.labels {
                    let (qmin, _) = interval(q, x);
                    let (q0, q1) = interval(q, !x);
                    if p1.min(q1) + PADDING > p0.max(q0) {
                        gap = gap.max(pmax - a.slot - qmin + b.slot + PADDING);
                    }
                }
            }
            gaps[i][j] = gap.ceil();
        }
    }
    let mut lower = vec![0.0; n];
    let mut pack = |growth: i64, slots: &mut Vec<f64>| -> bool {
        let growth = growth as f64;
        for i in (0..n).rev() {
            let a = &lanes[i];
            let (mut minimum, mut upper) = (
                lo + MARKER_PITCH / 2.0 + PADDING,
                hi - MARKER_PITCH / 2.0 - PADDING,
            );
            for &rect in &a.labels {
                let (u, v) = interval(rect, x);
                minimum = minimum.max(left - growth - u + a.slot);
                upper = upper.min(right + growth - v + a.slot);
            }
            for j in i + 1..n {
                upper = upper.min(slots[j] - gaps[i][j]);
            }
            lower[i] = minimum.ceil();
            slots[i] = upper.floor();
            if slots[i] < lower[i] {
                return false;
            }
        }
        for i in 0..n {
            let mut minimum = lower[i];
            for j in 0..i {
                minimum = minimum.max(slots[j] + gaps[j][i]);
            }
            slots[i] = slots[i].min(minimum.max(lanes[i].slot.round()));
        }
        true
    };
    if hi <= lo {
        return;
    }
    let max_growth = (hi - lo).ceil() as i64;
    // sort.Search(maxGrowth+1, pack): the smallest growth that packs.
    let (mut low, mut high) = (0i64, max_growth + 1);
    while low < high {
        let mid = low + (high - low) / 2;
        if !pack(mid, &mut slots) {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let growth = low;
    if growth <= max_growth
        && pack(growth, &mut slots)
        && lane_labels_clear(graph, &lanes, &slots, x)
    {
        install_lanes(graph, &lanes, &slots, x);
    }
}

fn straighten_labeled_reciprocal(graph: &ArenaGraph, ids: &[EdgeId], bent_id: EdgeId) {
    let bent_points = route(graph, bent_id);
    if ids.len() != 2 || !orthogonal(&bent_points) || !u_shaped(&bent_points) {
        return;
    }
    let straight_id = if ids[0] == bent_id { ids[1] } else { ids[0] };
    let bent = &graph.edge_records[bent_id.0 as usize];
    let straight = &graph.edge_records[straight_id.0 as usize];
    let straight_points = route(graph, straight_id);
    if straight_points.len() != 2
        || !orthogonal(&straight_points)
        || bent.from != straight.to
        || bent.to != straight.from
    {
        return;
    }
    let (from_box, to_box) = (node_box(graph, bent.from), node_box(graph, bent.to));
    if !lane_boxes(bent, &bent_points)
        .iter()
        .any(|rect| rect.overlaps(from_box) || rect.overlaps(to_box))
    {
        return;
    }
    let (a, b) = (straight_points[0], straight_points[1]);
    let face = fan_face(node_box(graph, straight.from), a, b);
    if face == Orientation::None || fan_face(node_box(graph, straight.to), b, a) != face.opposite()
    {
        return;
    }
    let x = face.is_vertical();
    let (lo, hi) = face_span(node_box(graph, straight.from), face);
    let (u, v) = face_span(node_box(graph, straight.to), face.opposite());
    let (lo, hi) = (
        (lo.max(u) + MARKER_PITCH / 2.0).ceil(),
        (hi.min(v) - MARKER_PITCH / 2.0).floor(),
    );
    if hi - lo < MARKER_PITCH {
        return;
    }
    let slot = coord(a, x);
    let proposal = vec![b, a];
    for (id, points) in [(straight_id, &straight_points), (bent_id, &proposal)] {
        let e = &graph.edge_records[id.0 as usize];
        for n in [e.from, e.to] {
            let (tip, next) = fan_endpoint(e, points, n);
            if node_marker_box(e, n, tip, next).is_err() {
                return;
            }
        }
    }
    let lanes = [
        LabeledLane {
            edge: straight_id,
            points: straight_points.clone(),
            slot,
            labels: Vec::new(),
        },
        LabeledLane {
            edge: bent_id,
            points: proposal.clone(),
            slot,
            labels: Vec::new(),
        },
    ];
    let third = ((hi - lo) / 3.0).round();
    for pair in [
        [slot, lo],
        [slot, hi],
        [lo + third, hi - third],
        [hi - third, lo + third],
        [lo, hi],
        [hi, lo],
    ] {
        if pair[0].min(pair[1]) < lo
            || pair[0].max(pair[1]) > hi
            || (pair[0] - pair[1]).abs() < MARKER_PITCH
        {
            continue;
        }
        if lane_labels_clear(graph, &lanes, &pair, x) {
            install_lanes(graph, &lanes, &pair, x);
            if lanes[1].slot == pair[1] {
                // installLanes left the proposal unmoved; bent takes it.
                install(graph, bent_id, &proposal);
            }
            return;
        }
    }
}

// ---------------------------------------------------------------------------
// refineSelectedRoutes (selected_routes.go)

/// Run the selected-route refinements and keep them only when the joint
/// inspection does not regress. Returns whether any route changed.
pub(in crate::internal) fn refine_selected_routes(
    graph: &mut ArenaGraph,
    seed: i64,
) -> Result<bool, LayoutError> {
    let hierarchy = graph
        .node_order
        .iter()
        .any(|n| graph.nodes[n.0 as usize].hierarchy.is_some());
    let pair = can_refine_labeled_lanes(graph);
    let ids = edges(graph);
    let original = ids
        .iter()
        .map(|id| graph.edge_records[id.0 as usize].route.header())
        .collect::<Vec<_>>();
    let before = ids.iter().map(|&id| route(graph, id)).collect::<Vec<_>>();
    let restore = |graph: &ArenaGraph, headers: &[_]| {
        for (id, header) in ids.iter().zip(headers) {
            graph.edge_records[id.0 as usize]
                .route
                .replace_header(std::clone::Clone::clone(header));
        }
    };
    // Go recovers a panic in any stage or inspection and restores the
    // selected layout; only caller cancellation is an error.
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let stage =
            |result: Result<(), RouteStageError>| result.map_err(|e| e.into_layout_error(seed));
        if hierarchy {
            stage(refine_hierarchy_corridors(graph))?;
            stage(refine_hierarchy_fan_ports(graph))?;
        } else if !graph.root_hierarchy
            && !graph
                .node_order
                .iter()
                .any(|n| graph.nodes[n.0 as usize].force_hierarchy)
        {
            refine_ordinary_label_routes(graph)?;
            stage(refine_ordinary_detours(graph))?;
            super::refine_fan_lanes(graph, None, seed)?;
        }
        if pair {
            refine_labeled_lanes(graph);
        }
        let changed = ids
            .iter()
            .zip(&before)
            .any(|(&id, points)| &route(graph, id) != points);
        if !changed {
            return Ok((true, false));
        }
        let refined = ids
            .iter()
            .map(|id| graph.edge_records[id.0 as usize].route.header())
            .collect::<Vec<_>>();
        let after = quality::inspect_with_terminals(graph, &RuntimeRouteContext);
        restore(graph, &original);
        let previous = quality::inspect_with_terminals(graph, &RuntimeRouteContext);
        Ok::<_, LayoutError>(match (after, previous) {
            (Ok(after), Ok(before))
                if after.crossings <= before.crossings
                    && after.interior_crossings <= before.interior_crossings
                    && after.hidden_terminals <= before.hidden_terminals
                    && after.route_obstructions <= before.route_obstructions
                    && after.text_occlusions <= before.text_occlusions =>
            {
                restore(graph, &refined);
                (true, true)
            }
            _ => (false, true),
        })
    }));
    let (accepted, changed) = match outcome {
        Ok(Ok(result)) => result,
        _ => (false, false),
    };
    if !accepted {
        restore(graph, &original);
    }
    crate::internal::check_cancellation()?;
    let mut changed = accepted && changed;
    if hierarchy {
        changed |= hierarchy_channels::refine(graph, seed)?;
    }
    Ok(changed)
}

// RefineCrowdedTreeFace (tree_caption_lanes.go, v0.10.0)

/// layoutgraph.TreeParentSpacing.
const TREE_PARENT_SPACING: f64 = 100.0;

fn strict_overlaps(a: Rect, b: Rect) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && a.origin.x + a.size.width > b.origin.x
        && a.origin.y < b.origin.y + b.size.height
        && a.origin.y + a.size.height > b.origin.y
}

/// layoutgraph.LabelBoxFits: outer completely contains inner.
fn label_box_fits(outer: Rect, inner: Rect) -> bool {
    inner.origin.x >= outer.origin.x
        && inner.origin.y >= outer.origin.y
        && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width
        && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height
}

/// shortcut_routes.go shortcutLength.
fn manhattan_length(points: &[Point]) -> f64 {
    points
        .windows(2)
        .map(|pair| (pair[1].x - pair[0].x).abs() + (pair[1].y - pair[0].y).abs())
        .sum()
}

/// balance_crossings.go balanceCollinearOverlap.
fn collinear_overlap(a: Point, b: Point, c: Point, d: Point) -> f64 {
    if a.x == b.x && c.x == d.x && a.x == c.x {
        return 0f64.max(a.y.max(b.y).min(c.y.max(d.y)) - a.y.min(b.y).max(c.y.min(d.y)));
    }
    if a.y == b.y && c.y == d.y && a.y == c.y {
        return 0f64.max(a.x.max(b.x).min(c.x.max(d.x)) - a.x.min(b.x).max(c.x.min(d.x)));
    }
    0.0
}

/// Compare shared rectilinear shafts by stable edge ID across placements.
pub(in crate::internal) fn preserves_shared_shafts(
    before: &ArenaGraph,
    after: &ArenaGraph,
) -> Result<bool, crate::internal::limits::Error> {
    use crate::internal::limits::WorkGuard;
    let context = RuntimeRouteContext;
    let mut guard = WorkGuard::new(
        Some(&context),
        "Comparing shared route shafts",
        MAX_ROUTE_STAGE_WORK_UNITS as i64,
    )?;
    let old = before
        .member_edges()
        .map(|edge| (edge.tala_id, edge))
        .collect::<crate::internal::IdHashMap<_, _>>();
    let mut seen = Vec::new();
    let shared_length = |a: &ArenaEdge, b: &ArenaEdge, guard: &mut WorkGuard<'_>| {
        let mut shared = 0.0;
        for i in 1..a.route.len() {
            for j in 1..b.route.len() {
                guard.step()?;
                shared += collinear_overlap(
                    a.route.point(i - 1),
                    a.route.point(i),
                    b.route.point(j - 1),
                    b.route.point(j),
                );
            }
        }
        Ok::<_, crate::internal::limits::Error>(shared)
    };
    for edge in after.member_edges() {
        if edge.is_invisible() {
            seen.push(None);
            continue;
        }
        let Some(&prior) = old.get(&edge.tala_id) else {
            return Ok(false);
        };
        if edge.is_curve || prior.is_curve {
            return Ok(false);
        }
        guard.add((edge.route.len() + prior.route.len()) as i64)?;
        if !shortcut::orthogonal(&edge.route) || !shortcut::orthogonal(&prior.route) {
            return Ok(false);
        }
        for &previous in &seen {
            guard.step()?;
            let Some((previous_edge, previous_prior)) = previous else {
                continue;
            };
            let next = shared_length(edge, previous_edge, &mut guard)?;
            if next > 0.0 && next > shared_length(prior, previous_prior, &mut guard)? {
                return Ok(false);
            }
        }
        seen.push(Some((edge, prior)));
    }
    guard.finish()?;
    Ok(true)
}

/// tree_routes.go treeEdgeMidpoints.
fn tree_edge_midpoints(
    parent: Rect,
    orientation: Orientation,
    port: Point,
    child: Point,
) -> (Point, Point) {
    let (mut first, mut last) = (Point::default(), Point::default());
    match orientation {
        Orientation::Left | Orientation::Right => {
            first.y = port.y;
            last.y = child.y;
            let x = if orientation == Orientation::Left {
                parent.origin.x - TREE_PARENT_SPACING / 2.0
            } else {
                parent.origin.x + parent.size.width + TREE_PARENT_SPACING / 2.0
            };
            first.x = x;
            last.x = x;
        }
        Orientation::Top | Orientation::Bottom => {
            first.x = port.x;
            last.x = child.x;
            let y = if orientation == Orientation::Top {
                parent.origin.y - TREE_PARENT_SPACING / 2.0
            } else {
                parent.origin.y + parent.size.height + TREE_PARENT_SPACING / 2.0
            };
            first.y = y;
            last.y = y;
        }
        _ => {}
    }
    (first, last)
}

fn arrowhead_caption(
    graph: &ArenaGraph,
    id: EdgeId,
    points: &[Point],
    target: bool,
) -> Option<Rect> {
    labels::arrowhead_label_rect_for_route(&graph.edge_records[id.0 as usize], points, target)
}

/// treeMarkersClear: an endpoint marker occupies more space than the centerline.
fn tree_markers_clear(graph: &ArenaGraph, id: EdgeId, points: &[Point], ink: &[Ink]) -> bool {
    let e = &graph.edge_records[id.0 as usize];
    for n in [e.from, e.to] {
        let (tip, next) = fan_endpoint(e, points, n);
        let Ok(marker) = node_marker_box(e, n, tip, next) else {
            return false;
        };
        if marker.is_some_and(|marker| ink.iter().any(|part| strict_overlaps(marker, part.rect))) {
            return false;
        }
    }
    true
}

/// tree_caption_lanes.go treeCaptionLaneClear.
fn tree_caption_lane_clear(
    graph: &ArenaGraph,
    id: EdgeId,
    points: &[Point],
    canvas: Rect,
    before: &quality::LoopInspection,
) -> bool {
    let original = route(graph, id);
    install(graph, id, points);
    let clear = tree_caption_lane_clear_installed(graph, id, points, &original, canvas, before);
    install(graph, id, &original);
    clear
}

fn tree_caption_lane_clear_installed(
    graph: &ArenaGraph,
    id: EdgeId,
    points: &[Point],
    original: &[Point],
    canvas: Rect,
    before: &quality::LoopInspection,
) -> bool {
    let edge = &graph.edge_records[id.0 as usize];
    for endpoint in [edge.from, edge.to] {
        let (tip, _) = fan_endpoint(edge, points, endpoint);
        let old = if endpoint == edge.to {
            original[original.len() - 1]
        } else {
            original[0]
        };
        if tip == old {
            continue;
        }
        for other in graph.nodes[endpoint.0 as usize].edges.read() {
            if other == id {
                continue;
            }
            let other_points = route(graph, other);
            let (port, _) = fan_endpoint(
                &graph.edge_records[other.0 as usize],
                &other_points,
                endpoint,
            );
            if hypot(tip.x - port.x, tip.y - port.y) < MARKER_PITCH {
                return false;
            }
        }
    }
    let Some(moved) = edge_label_ink(edge, points) else {
        return false;
    };
    if moved.iter().any(|part| !label_box_fits(canvas, part.rect)) {
        return false;
    }
    let ids = edges(graph);
    for &other in &ids {
        if other == id {
            continue;
        }
        let other_points = route(graph, other);
        let Some(stationary) = edge_label_ink(&graph.edge_records[other.0 as usize], &other_points)
        else {
            return false;
        };
        if !tree_markers_clear(graph, id, points, &stationary)
            || !tree_markers_clear(graph, other, &other_points, &moved)
        {
            return false;
        }
        for pair in points.windows(2) {
            for other_pair in other_points.windows(2) {
                if collinear_overlap(pair[0], pair[1], other_pair[0], other_pair[1]) > 0.0 {
                    return false;
                }
            }
        }
    }
    let mut captions: Vec<Rect> = Vec::new();
    for &e in &ids {
        let e_points = route(graph, e);
        for target in [false, true] {
            let Some(caption) = arrowhead_caption(graph, e, &e_points, target) else {
                continue;
            };
            // Keep a pixel of clearance across exporter rounding.
            let padded = box_at(
                caption.origin.x - 1.0,
                caption.origin.y - 1.0,
                caption.size.width + 2.0,
                caption.size.height + 2.0,
            );
            if graph
                .node_order
                .iter()
                .any(|&n| strict_overlaps(padded, node_box(graph, n)))
                || captions.iter().any(|other| strict_overlaps(padded, *other))
            {
                return false;
            }
            captions.push(caption);
        }
    }
    quality::inspect_loop_clearance(graph, OWNER, &RuntimeRouteContext)
        .is_ok_and(|after| after.preserves(before))
}

struct CaptionBranch {
    child: NodeId,
    edge: EdgeId,
    parent: NodeId,
    orientation: Orientation,
    face: Orientation,
    caption: Rect,
}

/// tree_caption_lanes.go RefineCrowdedTreeFace: move one of two colliding
/// upright captions from the same top or bottom face back to the side facing
/// the horizontal tree. Only a shorter or equal-length wire that clears the
/// captions and introduces no new contact is eligible. Returns whether a
/// route changed.
pub(in crate::internal) fn refine_crowded_tree_face(graph: &mut ArenaGraph) -> bool {
    let graph = &*graph;
    let ids = edges(graph);
    if graph.root_hierarchy || graph.node_order.len() > 16 || ids.len() > 16 {
        return false;
    }
    for &id in &ids {
        let e = &graph.edge_records[id.0 as usize];
        if e.label.is_some()
            || e.from == e.to
            || e.is_invisible()
            || e.is_curve
            || e.has_table_column()
            || e.route.len() > 6
        {
            return false;
        }
    }
    let mut branches: Vec<CaptionBranch> = Vec::new();
    for &n in &graph.node_order {
        let node = &graph.nodes[n.0 as usize];
        if !ordinary_rectangle(graph, n)
            || node.is_container
            || node.container.is_some()
            || node.has_icon
            || node.sequence.is_some()
            || node.force_hierarchy
        {
            return false;
        }
        if has_node_label(graph, n) {
            let Some(text) = node_text_box(graph, n) else {
                return false;
            };
            if !label_box_fits(node_box(graph, n), text) {
                return false;
            }
        }
        let Some(tree) = graph.tree_routing_nodes.get(&n) else {
            continue;
        };
        let (id, parent) = (tree.sentinel_edge, tree.parent);
        let e = &graph.edge_records[id.0 as usize];
        let points = route(graph, id);
        let Some(caption) = arrowhead_caption(graph, id, &points, parent == e.to) else {
            continue;
        };
        let (tip, next) = fan_endpoint(e, &points, parent);
        let face = fan_face(node_box(graph, parent), tip, next);
        if branches.len() == 2
            || points.len() != 3
            || !tree.orientation.is_horizontal()
            || !face.is_vertical()
        {
            return false;
        }
        branches.push(CaptionBranch {
            child: n,
            edge: id,
            parent,
            orientation: tree.orientation,
            face,
            caption,
        });
    }
    let [a, b] = &branches[..] else {
        return false;
    };
    if a.parent != b.parent
        || a.face != b.face
        || !strict_overlaps(a.caption, b.caption)
        || graph.edge_records[a.edge.0 as usize].reversed_for_layout
            != graph.edge_records[b.edge.0 as usize].reversed_for_layout
    {
        return false;
    }
    // Integer node bounds are already on the exported canvas. Keep the
    // proposed stroke, turns, markers and text within that envelope.
    let (mut left, mut top, mut right, mut bottom) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for &n in &graph.node_order {
        let body = node_box(graph, n);
        let (x, y) = (body.origin.x.trunc(), body.origin.y.trunc());
        left = left.min(x);
        top = top.min(y);
        right = right.max(x + body.size.width.trunc());
        bottom = bottom.max(y + body.size.height.trunc());
    }
    let canvas = box_at(
        left - 1.0,
        top - 1.0,
        right - left + 2.0,
        bottom - top + 2.0,
    );
    let Ok(before) = quality::inspect_loop_clearance(graph, OWNER, &RuntimeRouteContext) else {
        return false;
    };
    // An unannotated child port may also slide on its existing face when the
    // two rectangles already have enough common height for a straight wire.
    for branch in &branches {
        let e = &graph.edge_records[branch.edge.0 as usize];
        let (child, parent) = (branch.child, branch.parent);
        if (child == e.to && e.target_arrowhead_label.is_some())
            || (child == e.from && e.source_arrowhead_label.is_some())
        {
            continue;
        }
        let direction = branch.orientation;
        let current = route(graph, branch.edge);
        let (child_tip, next) = fan_endpoint(e, &current, child);
        let child_box = node_box(graph, child);
        let parent_box = node_box(graph, parent);
        if fan_face(child_box, child_tip, next) != direction.opposite() {
            continue;
        }
        let lo = parent_box.origin.y.max(child_box.origin.y) + MARKER_PITCH / 2.0;
        let hi = (parent_box.origin.y + parent_box.size.height)
            .min(child_box.origin.y + child_box.size.height)
            - MARKER_PITCH / 2.0;
        if lo.ceil() > hi.floor() {
            continue;
        }
        let y = ((lo + hi) / 2.0).round();
        let mut x = parent_box.origin.x;
        if direction == Orientation::Right {
            x += parent_box.size.width;
        }
        let mut points = vec![Point { x, y }, Point { x: child_tip.x, y }];
        if fan_face(parent_box, points[0], points[1]) != direction {
            continue;
        }
        if e.to == parent {
            points.reverse();
        }
        if manhattan_length(&points) > manhattan_length(&current) {
            continue;
        }
        if tree_caption_lane_clear(graph, branch.edge, &points, canvas, &before) {
            install(graph, branch.edge, &points);
            return true;
        }
    }
    for branch in &branches {
        let e = &graph.edge_records[branch.edge.0 as usize];
        let (child, direction) = (branch.child, branch.orientation);
        let current = route(graph, branch.edge);
        let (tip, next) = fan_endpoint(e, &current, child);
        let child_box = node_box(graph, child);
        let parent_box = node_box(graph, branch.parent);
        let child_face = fan_face(child_box, tip, next);
        if child_face != direction.opposite() {
            continue;
        }
        // Rectangles supply three ports on each side, independent of body size.
        for port in ports_by_orientation(graph, branch.parent, direction) {
            for offset in [0.0, -MARKER_PITCH, MARKER_PITCH] {
                let (mut first, mut last) = tree_edge_midpoints(parent_box, direction, port, tip);
                first.x += offset;
                last.x += offset;
                if fan_face(parent_box, port, first) != direction
                    || fan_face(child_box, tip, last) != child_face
                    || first.y == last.y
                {
                    continue;
                }
                let mut points = vec![port, first, last, tip];
                if e.to == branch.parent {
                    points.reverse();
                }
                if manhattan_length(&points) > manhattan_length(&current) {
                    continue;
                }
                if tree_caption_lane_clear(graph, branch.edge, &points, canvas, &before) {
                    install(graph, branch.edge, &points);
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    #[test]
    fn straight_run_crossings_ignore_the_rounded_corners() {
        // crossOnStraightRuns: a crossing needs a 2*radius straight run on
        // both wires; touching a bend does not count.
        let first = [p(0.0, 50.0), p(100.0, 50.0)];
        assert!(cross_on_straight_runs(
            &first,
            &[p(50.0, 0.0), p(50.0, 100.0)]
        ));
        assert!(!cross_on_straight_runs(
            &first,
            &[p(15.0, 0.0), p(15.0, 100.0)]
        ));
        assert!(!cross_on_straight_runs(
            &first,
            &[p(50.0, 40.0), p(50.0, 100.0)]
        ));
        assert!(!cross_on_straight_runs(
            &first,
            &[p(0.0, 60.0), p(100.0, 60.0)]
        ));
    }

    #[test]
    fn text_clearance_gain_counts_cleared_text_and_vetoes_new_contacts() {
        let ink = |x: f64, text: bool| Ink {
            rect: box_at(x, 0.0, 10.0, 10.0),
            text,
            shaft: false,
        };
        let obstacle = [ink(0.0, false)];
        // Moving a label off an obstacle is one gain.
        assert_eq!(
            text_clearance_gain(&[ink(5.0, true)], &[ink(20.0, true)], &obstacle),
            1
        );
        // A move onto it is vetoed, and so is a length mismatch.
        assert_eq!(
            text_clearance_gain(&[ink(20.0, true)], &[ink(5.0, true)], &obstacle),
            -1
        );
        assert_eq!(text_clearance_gain(&[], &[ink(5.0, true)], &obstacle), -1);
        // Paint that clears paint is not a text gain.
        assert_eq!(
            text_clearance_gain(&[ink(5.0, false)], &[ink(20.0, false)], &obstacle),
            0
        );
    }

    #[test]
    fn hypot_matches_go_on_axes_and_diagonals() {
        assert_eq!(hypot(0.0, -7.0), 7.0);
        assert_eq!(hypot(3.0, 4.0), 5.0);
        assert_eq!(hypot(0.0, 0.0), 0.0);
    }

    #[test]
    fn route_shapes_follow_swap_ports() {
        let u = [p(0.0, 0.0), p(0.0, 10.0), p(20.0, 10.0), p(20.0, 0.0)];
        let s = [p(0.0, 0.0), p(0.0, 10.0), p(20.0, 10.0), p(20.0, 20.0)];
        assert!(u_shaped(&u) && !s_shaped(&u));
        assert!(s_shaped(&s) && !u_shaped(&s));
        assert_eq!(bends(&s), 2);
        assert_eq!(length(&s), 40.0);
    }

    #[test]
    fn corner_bounds_cover_the_rounded_quadrant_or_a_merged_turn() {
        let points = [p(0.0, 0.0), p(0.0, 100.0), p(100.0, 100.0)];
        assert_eq!(
            corner_bounds(&points, 1),
            Some(box_at(-1.0, 89.0, 12.0, 12.0))
        );
        assert_eq!(corner_bounds(&points, 0), None);
        let short = [p(0.0, 0.0), p(0.0, 100.0), p(10.0, 100.0), p(10.0, 200.0)];
        assert_eq!(
            corner_bounds(&short, 1),
            Some(box_at(-11.0, 89.0, 22.0, 22.0))
        );
    }

    #[test]
    fn marker_boxes_reserve_the_approach_side() {
        let mut input = crate::Graph::default();
        let a = input.add_node(crate::Node::new("a", Size::default()));
        let b = input.add_node(crate::Node::new("b", Size::default()));
        input.add_edge(crate::Edge {
            source: a,
            target: b,
        });
        let graph = ArenaGraph::from_input(&input);
        let mut edge = graph.edge_records[0].clone();
        edge.target_arrow = true;
        edge.target_arrowhead = None;
        edge.source_arrow = false;
        edge.source_arrowhead = None;
        assert_eq!(
            marker_box(&edge, true, p(50.0, 100.0), p(50.0, 0.0)),
            Ok(Some(box_at(42.0, 84.0, 16.0, 16.0)))
        );
        assert_eq!(
            marker_box(&edge, false, p(50.0, 0.0), p(50.0, 100.0)),
            Ok(None)
        );
        assert_eq!(marker_box(&edge, true, p(0.0, 0.0), p(5.0, 5.0)), Err(()));
        edge.target_arrowhead = Some("diamond".into());
        assert_eq!(
            marker_box(&edge, true, p(50.0, 100.0), p(50.0, 0.0)),
            Err(())
        );
    }
}
