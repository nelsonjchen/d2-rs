// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::LABEL_PADDING;
use d2_rs_core::{
    CancellationToken, Edge, EdgeId, Graph, LabelPosition, LayoutError, LayoutResult, NodeId,
    Point, Rect, Size, connection_icon, go_fmadd, route_label,
};
use std::borrow::Cow;
use std::collections::HashMap;

#[derive(Default)]
struct Lanes {
    count: usize,
    used: usize,
    labels: usize,
    label_size: Size,
    first: Option<EdgeId>,
}

pub(super) fn route_edges(
    graph: &Graph,
    result: &mut LayoutResult,
    edges: &[(EdgeId, &Edge)],
    origin: Point,
    cancellation: Option<&CancellationToken>,
) -> Result<(), LayoutError> {
    let pair = |edge: &Edge| (edge.source.min(edge.target), edge.source.max(edge.target));
    let mut groups = HashMap::<_, Lanes>::with_capacity(edges.len());
    for &(id, edge) in edges {
        let lanes = groups.entry(pair(edge)).or_default();
        lanes.count += 1;
        if let Some(label) = graph.edge_label(id).filter(|label| !label.text.is_empty()) {
            lanes.labels += 1;
            lanes.label_size.width = lanes.label_size.width.max(label.size.width);
            lanes.label_size.height = lanes.label_size.height.max(label.size.height);
        }
    }
    for &(id, edge) in edges {
        if let Some(error) = cancellation.and_then(CancellationToken::error) {
            return Err(error);
        }
        let lanes = groups
            .get_mut(&pair(edge))
            .expect("registered routing pair");
        let source = result.boxes[&edge.source];
        let target = result.boxes[&edge.target];
        let points = route(graph, id, edge, source, target, lanes);
        let points = d2_rs_dagre::trace_placed_edge_polyline(
            graph,
            id,
            source,
            target,
            Some(&result.node_labels),
            points,
        )
        .expect("placed grid edge has both endpoints");
        result.routes.insert(id, points);
        result.route_curves.insert(id, false);
        super::set_grid_edge_label(graph, result, id);
        if lanes.labels > 1
            && edge.source != edge.target
            && graph
                .edge_label(id)
                .is_some_and(|label| !label.text.is_empty())
        {
            if lanes.count == 2 {
                if let Some(first) = lanes.first {
                    separate_captions(graph, result, first, id, origin);
                } else {
                    lanes.first = Some(id);
                }
            } else {
                fan_out_caption(graph, result, id, source, target, lanes, origin);
            }
        }
        lanes.used += 1;
    }
    Ok(())
}

fn table_port_y(graph: &Graph, node: NodeId, rect: Rect, column: Option<usize>) -> Option<f64> {
    let row_height = rect.size.height / (graph.table_column_count(node)? + 1) as f64;
    Some(go_fmadd(1.5 + column? as f64, row_height, rect.origin.y))
}

fn route(
    graph: &Graph,
    id: EdgeId,
    edge: &Edge,
    source: Rect,
    target: Rect,
    lanes: &Lanes,
) -> Vec<Point> {
    let columns = graph.edge_table_columns(id);
    let source_row = table_port_y(graph, edge.source, source, columns.source);
    let target_row = table_port_y(graph, edge.target, target, columns.target);
    let mut a = source.center();
    let mut b = target.center();
    a.y = source_row.unwrap_or(a.y);
    b.y = target_row.unwrap_or(b.y);
    let has_row = source_row.is_some() || target_row.is_some();
    let index = lanes.used;
    let reach = go_fmadd(16.0, index as f64, 24.0);
    let lane = index as f64 - (lanes.count - 1) as f64 / 2.0;
    let point = |x, y| Point { x, y };

    if edge.source == edge.target {
        let right = source.right() + reach;
        if a.y == b.y && has_row {
            let left = source.origin.x - reach;
            let top = source.origin.y - reach;
            return vec![
                a,
                point(right, a.y),
                point(right, top),
                point(left, top),
                point(left, b.y),
                b,
            ];
        }
        if a.y == b.y {
            a.y -= source.size.height / 4.0;
            b.y += source.size.height / 4.0;
        }
        return vec![a, point(right, a.y), point(right, b.y), b];
    }

    let source_right = source.right();
    let target_right = target.right();
    let source_left = source.origin.x;
    let target_left = target.origin.x;
    if has_row {
        let rightward = source_right < target_left;
        let leftward = target_right < source_left;
        if rightward || leftward {
            if source_row.is_some() {
                a.x = if rightward { source_right } else { source_left };
            }
            if target_row.is_some() {
                b.x = if leftward { target_right } else { target_left };
            }
            if lanes.count > 1 {
                let mid_x = if rightward {
                    (source_right + target_left) / 2.0
                } else {
                    (target_right + source_left) / 2.0
                };
                let mid_y = go_fmadd(30.0, lane, (a.y + b.y) / 2.0);
                return vec![a, point(mid_x, mid_y), b];
            }
        } else if source_right == target_left || target_right == source_left {
            let (start, end) = if target_right == source_left {
                (source_right + reach, target_left - reach)
            } else {
                (source_left - reach, target_right + reach)
            };
            let top = source.origin.y.min(target.origin.y) - reach;
            return vec![
                a,
                point(start, a.y),
                point(start, top),
                point(end, top),
                point(end, b.y),
                b,
            ];
        } else {
            let x = source_right.max(target_right) + reach;
            return vec![a, point(x, a.y), point(x, b.y), b];
        }
    } else if touching_faces(source, target) {
        if source_right == target_left || target_right == source_left {
            let gap = go_fmadd(
                16.0_f64.max(lanes.label_size.height + 2.0 * LABEL_PADDING),
                (index / 2) as f64,
                24.0,
            );
            let y = if index.is_multiple_of(2) {
                source.origin.y.min(target.origin.y) - gap
            } else {
                source.bottom().max(target.bottom()) + gap
            };
            return vec![a, point(a.x, y), point(b.x, y), b];
        }
        let gap = go_fmadd(
            16.0_f64.max(lanes.label_size.width + 2.0 * LABEL_PADDING),
            (index / 2) as f64,
            24.0,
        );
        let x = if index.is_multiple_of(2) {
            source_right.max(target_right) + gap
        } else {
            source_left.min(target_left) - gap
        };
        return vec![a, point(x, a.y), point(x, b.y), b];
    } else if lanes.count > 1 {
        let horizontal = (a.x - b.x).abs() >= (a.y - b.y).abs();
        let offset = lane * lane_spacing(source, target, lanes.count, horizontal);
        if horizontal {
            a.y += offset;
            b.y += offset;
        } else {
            a.x += offset;
            b.x += offset;
        }
    }
    vec![a, b]
}

fn touching_faces(a: Rect, b: Rect) -> bool {
    ((a.right() == b.origin.x || b.right() == a.origin.x)
        && a.origin.y <= b.bottom()
        && b.origin.y <= a.bottom())
        || ((a.bottom() == b.origin.y || b.bottom() == a.origin.y)
            && a.origin.x <= b.right()
            && b.origin.x <= a.right())
}

fn lane_spacing(a: Rect, b: Rect, count: usize, horizontal: bool) -> f64 {
    let span = if horizontal {
        a.size.height.min(b.size.height)
    } else {
        a.size.width.min(b.size.width)
    };
    30.0_f64.min(0.7 * span / (count - 1) as f64)
}

fn separate_captions(
    graph: &Graph,
    result: &mut LayoutResult,
    first: EdgeId,
    second: EdgeId,
    origin: Point,
) {
    use LabelPosition::{InsideMiddleCenter, OutsideBottomCenter, OutsideTopCenter};
    let positions = [InsideMiddleCenter, OutsideTopCenter, OutsideBottomCenter];
    let boxes = |id| {
        let route = local_route(&result.routes[&id], origin);
        positions.map(|position| label_box(graph, result, id, position, &route).unwrap())
    };
    let [a, b] = [boxes(first), boxes(second)];
    if !a[0].overlaps(b[0]) {
        return;
    }
    for (i, j) in [
        (1, 2),
        (2, 1),
        (1, 1),
        (2, 2),
        (0, 1),
        (0, 2),
        (1, 0),
        (2, 0),
    ] {
        if !a[i].overlaps(b[j]) {
            result.edge_labels.get_mut(&first).unwrap().position = positions[i];
            result.edge_labels.get_mut(&second).unwrap().position = positions[j];
            break;
        }
    }
}

fn fan_out_caption(
    graph: &Graph,
    result: &mut LayoutResult,
    id: EdgeId,
    source: Rect,
    target: Rect,
    lanes: &Lanes,
    origin: Point,
) {
    // d2grid traces and interpolates while cells still sit at (0, 0), then
    // shifts by the content origin. Subtracting that origin from a trace of
    // the already-shifted boxes is not the inverse: 22.2+40 is 62.2, but
    // 62.2-40 is one ulp above 22.2. Interpolating the recovered point stays
    // exact, and the exported terminal misses the ulp TruncateDecimals keeps
    // from the unshifted interpolation (101.2 versus 101.19999999999999).
    let unshifted = |rect: Rect| Rect {
        origin: Point {
            x: rect.origin.x - origin.x,
            y: rect.origin.y - origin.y,
        },
        size: rect.size,
    };
    let local_source = unshifted(source);
    let local_target = unshifted(target);
    let (a, b) = (local_source.center(), local_target.center());
    let horizontal = (a.x - b.x).abs() >= (a.y - b.y).abs();
    let extent = if horizontal {
        lanes.label_size.height
    } else {
        lanes.label_size.width
    };
    let step = extent + 2.0 * LABEL_PADDING;
    if step <= lane_spacing(source, target, lanes.count, horizontal) {
        return;
    }
    let Some(edge) = graph.edge(id) else {
        return;
    };
    let traced = route(graph, id, edge, local_source, local_target, lanes);
    let Some(traced) = d2_rs_dagre::trace_placed_edge_polyline(
        graph,
        id,
        local_source,
        local_target,
        Some(&result.node_labels),
        traced,
    ) else {
        return;
    };
    let columns = graph.edge_table_columns(id);
    if traced.len() != 2
        && !(traced.len() == 3 && (columns.source.is_some() || columns.target.is_some()))
    {
        return;
    }
    let p = traced[0];
    let q = traced[traced.len() - 1];
    let start_neighbor = traced[1];
    let end_neighbor = traced[traced.len() - 2];
    let mut mid = route_label::interpolate(p, q, 0.5);
    let lane = lanes.used as f64 - (lanes.count - 1) as f64 / 2.0;
    if horizontal {
        mid.y = go_fmadd(lane, step, (a.y + b.y) / 2.0);
    } else {
        mid.x = go_fmadd(lane, step, (a.x + b.x) / 2.0);
    }
    // Go inlines Interpolate at the two 15% call sites and fuses the
    // neighbor product on arm64. The other product rounds first.
    let terminal = |end: Point, neighbor: Point| Point {
        x: go_fmadd(neighbor.x, 0.15, end.x * 0.85),
        y: go_fmadd(neighbor.y, 0.15, end.y * 0.85),
    };
    let place = |point: Point| Point {
        x: point.x + origin.x,
        y: point.y + origin.y,
    };
    let route = result.routes.get_mut(&id).unwrap();
    *route = vec![
        place(p),
        place(terminal(p, start_neighbor)),
        place(mid),
        place(terminal(q, end_neighbor)),
        place(q),
    ];
    let length = route_label::length(route);
    if length > 0.0 {
        let label = result.edge_labels.get_mut(&id).unwrap();
        label.position = LabelPosition::UnlockedMiddle;
        label.percentage = route_label::length(&route[..3]) / length;
        result.edge_label_percentage_commits.insert(id);
    }
}

fn label_box(
    graph: &Graph,
    result: &LayoutResult,
    id: EdgeId,
    position: LabelPosition,
    route: &[Point],
) -> Option<Rect> {
    let label = result.edge_labels.get(&id)?;
    if label.text.is_empty() {
        return None;
    }
    let artwork = graph.connection_icon(id);
    let animated = artwork.moving_footprint() != connection_icon::MovingFootprint::None;
    let stroke = if animated {
        connection_stroke(graph, id)
    } else {
        stroke_width(graph, id)
    };
    let origin = if animated {
        let arrows = graph.edge_arrows(id);
        let (src_stroke, dst_stroke) = graph.endpoint_stroke_widths(id);
        connection_icon::label_top_left(
            route,
            position,
            stroke,
            label.percentage,
            label.size,
            artwork.moving_footprint(),
            connection_border_radius(graph, id),
            graph.edge_is_curve(id),
            connection_icon::endpoint_insets(
                stroke,
                src_stroke,
                dst_stroke,
                arrows.source,
                arrows.target,
            ),
        )
    } else {
        route_label::top_left(route, position, stroke, label.percentage, label.size)
    }?;
    Some(Rect {
        origin,
        size: label.size,
    })
}

// Go lays out the grid at (0, 0) and rounds captions before applying padding.
// Rounding in the eventual frame changes half-integers crossing zero.
fn local_route(route: &[Point], origin: Point) -> Cow<'_, [Point]> {
    if origin == Point::default() {
        return Cow::Borrowed(route);
    }
    Cow::Owned(
        route
            .iter()
            .map(|point| Point {
                x: point.x - origin.x,
                y: point.y - origin.y,
            })
            .collect(),
    )
}

// d2grid.routeBounds fits the decorated route using the same route-label
// geometry as target export. Route coordinates here are still unrounded.
pub(super) fn bounds(
    graph: &Graph,
    result: &LayoutResult,
    id: EdgeId,
    bounds: Rect,
    origin: Point,
) -> Rect {
    let mut left = bounds.origin.x;
    let mut top = bounds.origin.y;
    let mut right = bounds.right();
    let mut bottom = bounds.bottom();
    let route = &result.routes[&id];
    let mut include = |origin: Point, size: Size| {
        left = left.min(origin.x);
        top = top.min(origin.y);
        right = right.max(origin.x + size.width);
        bottom = bottom.max(origin.y + size.height);
    };
    for &point in route {
        include(point, Size::default());
    }
    let label = result
        .edge_labels
        .get(&id)
        .filter(|label| !label.text.is_empty());
    let artwork = graph.connection_icon(id);
    let arrowhead_labels = graph
        .edge_arrowhead_labels
        .get(id.0 as usize)
        .filter(|labels| labels.source.is_some() || labels.target.is_some());
    if label.is_some() || artwork.has_icon() || arrowhead_labels.is_some() {
        if artwork.animation.is_some() && route.len() >= 2 {
            let radius = artwork.size() / 2.0;
            let (mut route_left, mut route_top) = (f64::INFINITY, f64::INFINITY);
            let (mut route_right, mut route_bottom) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
            for &point in route {
                route_left = route_left.min(point.x);
                route_top = route_top.min(point.y);
                route_right = route_right.max(point.x);
                route_bottom = route_bottom.max(point.y);
            }
            include(
                Point {
                    x: route_left - radius,
                    y: route_top - radius,
                },
                Size::default(),
            );
            include(
                Point {
                    x: route_right + radius,
                    y: route_bottom + radius,
                },
                Size::default(),
            );
        }
        let route = local_route(route, origin);
        let route = route.as_ref();
        let mut include_local = |point: Point, size| {
            include(
                Point {
                    x: point.x + origin.x,
                    y: point.y + origin.y,
                },
                size,
            );
        };
        let label = label.and_then(|label| label_box(graph, result, id, label.position, route));
        if let Some(rect) = label {
            include_local(rect.origin, rect.size);
        }
        if artwork.has_static_icon() {
            let extent = artwork.size();
            let size = Size {
                width: extent,
                height: extent,
            };
            let icon_origin = if let Some(label) = label {
                Some(Point {
                    x: label.origin.x - connection_icon::ICON_LABEL_GAP - size.width,
                    y: label.origin.y + label.size.height / 2.0 - size.height / 2.0,
                })
            } else {
                route_label::top_left(
                    route,
                    graph
                        .edge_icon_position(id)
                        .unwrap_or(LabelPosition::InsideMiddleCenter),
                    stroke_width(graph, id),
                    -1.0,
                    size,
                )
            };
            if let Some(icon_origin) = icon_origin {
                include_local(icon_origin, size);
            }
        }
        if let Some(labels) = arrowhead_labels {
            for (label, target) in [
                (labels.source.as_ref(), false),
                (labels.target.as_ref(), true),
            ] {
                if let Some(label) = label.filter(|label| !label.text.is_empty())
                    && let Some(caption) = arrowhead_caption(graph, id, route, label.size, target)
                {
                    include_local(caption, label.size);
                }
            }
        }
    }
    if (left, top, right, bottom)
        == (
            bounds.origin.x,
            bounds.origin.y,
            bounds.right(),
            bounds.bottom(),
        )
    {
        return bounds;
    }
    Rect {
        origin: Point { x: left, y: top },
        size: Size {
            width: right - left,
            height: bottom - top,
        },
    }
}

fn arrowhead_caption(
    graph: &Graph,
    id: EdgeId,
    route: &[Point],
    size: Size,
    target: bool,
) -> Option<Point> {
    let index = if target { route.len() - 2 } else { 0 };
    let (start, end) = (route[index], route[index + 1]);
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let length = (dx * dx + dy * dy).sqrt();
    let (nx, ny) = (dy / length, -dx / length);
    let shift = go_fmadd(
        ny.abs(),
        size.width / 2.0 + LABEL_PADDING,
        nx.abs() * (size.height / 2.0 + LABEL_PADDING),
    );
    let length = route_label::length(route);
    let fraction = if length > 0.0 { shift / length } else { 0.0 };
    let percentage = if target { 1.0 - fraction } else { fraction };
    let stroke = stroke_width(graph, id);
    let mut origin =
        route_label::top_left(route, LabelPosition::UnlockedTop, stroke, percentage, size)?;
    let arrows = graph.edge_arrows(id);
    let shapes = graph.edge_arrowheads(id);
    fn arrow(enabled: bool, shape: Option<&str>) -> Option<&str> {
        enabled
            .then(|| shape.unwrap_or("triangle"))
            .filter(|shape| *shape != "none")
    }
    let target_shape = if target {
        arrow(arrows.target, shapes.target.as_deref())
    } else {
        None
    };
    let shape = target_shape.or_else(|| arrow(arrows.source, shapes.source.as_deref()));
    let (base, multiplier) = match shape {
        Some("triangle" | "arrow") => (4.0, 4.0),
        Some("unfilled-triangle") => (7.0, 4.0),
        Some("line") => (0.0, 8.0),
        Some("filled-diamond") => (7.0, 3.5),
        Some("diamond") => (9.0, 4.5),
        Some("cross") => (7.0, 5.0),
        Some("filled-circle" | "circle") => (8.0, 5.0),
        Some("filled-box" | "box") => (6.0, 5.0),
        Some("cf-one" | "cf-many" | "cf-one-required" | "cf-many-required") => (9.0, 4.5),
        _ => (0.0, 0.0),
    };
    let arrow_size = go_fmadd(stroke.max(2.0), multiplier, base);
    let offset = arrow_size / 2.0 + 2.0 - stroke / 2.0 - LABEL_PADDING;
    if offset > 0.0 {
        origin.x = go_fmadd(nx, offset, origin.x);
        origin.y = go_fmadd(ny, offset, origin.y);
    }
    Some(origin)
}

fn stroke_width(graph: &Graph, id: EdgeId) -> f64 {
    graph
        .edge_styles
        .get(id.0 as usize)
        .and_then(|style| style.stroke_width.as_deref())
        .and_then(d2_rs_core::parse_d2_float)
        .map_or(2.0, f64::round)
}

fn connection_stroke(graph: &Graph, id: EdgeId) -> f64 {
    // d2exporter.ToConnection uses strconv.Atoi, not the rounded label stroke.
    graph
        .edge_styles
        .get(id.0 as usize)
        .and_then(|style| style.stroke_width.as_deref())
        .map_or(2.0, |value| value.parse::<i64>().unwrap_or(0) as f64)
}

fn connection_border_radius(graph: &Graph, id: EdgeId) -> f64 {
    // routeBounds calls ToConnection with a nil theme, so the default radius stays 10.
    graph
        .edge_styles
        .get(id.0 as usize)
        .and_then(|style| style.border_radius.as_deref())
        .map_or(10.0, |value| value.parse().unwrap_or(0.0))
}

#[cfg(test)]
mod tests {
    use super::bounds;
    use d2_rs_core::connection_icon::ConnectionIconAnimation;
    use d2_rs_core::{Edge, Graph, LayoutReport, LayoutResult, Node, Point, Rect, Score, Size};
    use std::collections::BTreeMap;

    fn routed(shape: Option<&str>, animated: bool) -> (Graph, LayoutResult, d2_rs_core::EdgeId) {
        let mut graph = Graph::default();
        let source = graph.add_node(Node::new(
            "a",
            Size {
                width: 40.0,
                height: 40.0,
            },
        ));
        let target = graph.add_node(Node::new(
            "b",
            Size {
                width: 40.0,
                height: 40.0,
            },
        ));
        let id = graph.add_edge(Edge { source, target });
        graph.set_edge_icon_shape(id, shape.map(str::to_owned));
        if animated {
            graph.set_edge_icon_animation(
                id,
                Some(ConnectionIconAnimation {
                    rate: Some(2.0),
                    duration_ms: 0,
                }),
            );
        }
        let result = LayoutResult {
            node_motion_offsets: Default::default(),
            content_aspect_ratios: BTreeMap::new(),
            removed_edges: Default::default(),
            source_edge_storage: Default::default(),
            synthetic_root: None,
            route_curves: BTreeMap::new(),
            sequence_lifelines: Vec::new(),
            sequence_v2: Default::default(),
            edge_label_percentage_commits: Default::default(),
            boxes: BTreeMap::new(),
            routes: BTreeMap::from([(
                id,
                vec![Point { x: 0.0, y: 0.0 }, Point { x: 100.0, y: 0.0 }],
            )]),
            edge_labels: BTreeMap::new(),
            node_labels: BTreeMap::new(),
            report: LayoutReport {
                selected_seed: 0,
                selected_pass: 0,
                score: Score::default(),
                improvement_passes: 0,
                candidates: Vec::new(),
                warnings: Vec::new(),
            },
        };
        (graph, result, id)
    }

    #[test]
    fn route_bounds_include_connection_icon() {
        // d2layouts/d2grid/edges_test.go TestRouteBoundsIncludeConnectionIcon.
        let cases = [
            (
                Some("square"),
                false,
                Rect {
                    origin: Point { x: 0.0, y: -5.0 },
                    size: Size {
                        width: 100.0,
                        height: 10.0,
                    },
                },
            ),
            (
                Some("triangle"),
                false,
                Rect {
                    origin: Point { x: 0.0, y: -8.0 },
                    size: Size {
                        width: 100.0,
                        height: 16.0,
                    },
                },
            ),
            (
                Some("diamond"),
                true,
                Rect {
                    origin: Point { x: -8.0, y: -8.0 },
                    size: Size {
                        width: 116.0,
                        height: 16.0,
                    },
                },
            ),
        ];
        for (shape, animated, want) in cases {
            let (graph, result, id) = routed(shape, animated);
            let got = bounds(
                &graph,
                &result,
                id,
                Rect {
                    origin: Point { x: 0.0, y: 0.0 },
                    size: Size {
                        width: 100.0,
                        height: 0.0,
                    },
                },
                Point::default(),
            );
            assert_eq!(got, want, "{shape:?} animated={animated}");
        }
    }

    #[test]
    fn short_elbow_caption_uses_endpoint_shape_strokes() {
        // G2137 endpoint witness, through the grid label box. 15px shape
        // strokes place the caption at (152, 310); 2px endpoint strokes do not.
        use d2_rs_core::{EdgeArrows, EdgeLabel, EdgeStyle, LabelPosition};
        let (mut graph, mut result, id) = routed(None, true);
        let (source, target) = {
            let edge = graph.edge(id).unwrap();
            (edge.source, edge.target)
        };
        graph.set_node_shape_stroke(source, 15, 0.0);
        graph.set_node_shape_stroke(target, 15, 0.0);
        graph.set_edge_style(
            id,
            EdgeStyle {
                stroke_width: Some("15".into()),
                ..EdgeStyle::default()
            },
        );
        graph.set_edge_arrows(
            id,
            EdgeArrows {
                source: false,
                target: true,
            },
        );
        graph.set_edge_icon(id, Some("icon.svg".into()), None, 0.0);
        result.edge_labels.insert(
            id,
            EdgeLabel {
                text: "Data in".into(),
                size: Size {
                    width: 47.0,
                    height: 21.0,
                },
                position: LabelPosition::OutsideBottomCenter,
                percentage: 0.0,
            },
        );
        let route = [
            Point { x: 129.0, y: 278.0 },
            Point { x: 202.0, y: 278.0 },
            Point { x: 202.0, y: 259.0 },
        ];
        let rect = super::label_box(
            &graph,
            &result,
            id,
            LabelPosition::OutsideBottomCenter,
            &route,
        )
        .unwrap();
        assert_eq!(rect.origin, Point { x: 152.0, y: 310.0 });
    }
}
