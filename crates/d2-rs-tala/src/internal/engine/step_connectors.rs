// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Post-selection step connector clearance, from step_connectors.go
//! (v0.10.0). A straight wire between matching chevrons can slide up or
//! down; both ends follow the same slope, so a side caption can stay
//! visible at no extra length.

use super::frame_clearance::{DecorationBoxes, overlaps, rendered_decoration_boxes};
use super::step_paths::{step_decoration_side, step_decorations, step_wedge_width};
use super::{ArenaGraph, EdgeId, Graph, LabelPosition, Point, Rect, RoutePoints, ShapeKind, Size};

struct StepRouteDecoration {
    visible: Rect,
    bounds: Rect,
    full_width: bool,
}

fn outside(position: Option<LabelPosition>) -> bool {
    position.is_some_and(ArenaGraph::label_position_is_outside)
}

/// step_connectors.go clearStepConnectorDecorations. Returns whether a route
/// changed.
pub(super) fn clear_step_connector_decorations(input: &Graph, graph: &mut ArenaGraph) -> bool {
    let node_order = graph.node_order.clone();
    let edges = graph
        .edge_order
        .header()
        .iter_slots()
        .map(|edge| edge.expect("nil graph edge"))
        .collect::<Vec<_>>();
    if node_order.len() < 2
        || node_order.len() > 16
        || graph.nodes[node_order[0].0 as usize].shape != ShapeKind::Step
        || edges.len() != node_order.len() - 1
        || input.nodes.len() != node_order.len()
        || input.edges.len() != edges.len()
        || graph.root_hierarchy
    {
        return false;
    }
    let fixed_outside = node_order.iter().any(|&n| {
        let node = &graph.nodes[n.0 as usize];
        node.label_size.is_some() && node.label_position_fixed && outside(Some(node.label_position))
            || node.has_icon
                && node.shape != ShapeKind::Image
                && node.icon_position_fixed
                && outside(node.icon_position)
    });
    if !fixed_outside || !plain_step_connections(input) {
        return false;
    }

    let mut nodes = node_order;
    if nodes.iter().any(|&n| graph.position(n).is_none()) {
        return false;
    }
    nodes.sort_by(|&a, &b| {
        let (a, b) = (graph.position(a).unwrap(), graph.position(b).unwrap());
        a.x.total_cmp(&b.x)
    });
    let first = nodes[0];
    let first_top = graph.position(first).unwrap().y;
    let first_size = graph.nodes[first.0 as usize].rect.size;
    let mut items: Vec<DecorationBoxes> = Vec::with_capacity(nodes.len());
    let mut index = std::collections::BTreeMap::new();
    let mut decorations = Vec::new();
    let mut anchored = Vec::new();
    for (i, &n) in nodes.iter().enumerate() {
        let node = &graph.nodes[n.0 as usize];
        let top_left = graph.position(n).unwrap();
        if node.shape != ShapeKind::Step
            || node.container.is_some()
            || node.sequence.is_some()
            || node.is_invisible
            || top_left.y != first_top
            || node.rect.size.height != first_size.height
            || step_wedge_width(node.rect.size.width) != step_wedge_width(first_size.width)
            || i > 0 && {
                let previous = nodes[i - 1];
                top_left.x
                    <= graph.position(previous).unwrap().x
                        + graph.nodes[previous.0 as usize].rect.size.width
            }
        {
            return false;
        }
        let Some(item) = rendered_decoration_boxes(graph, n) else {
            return false;
        };
        // Use the conservative visible band of grouping to decide whether a
        // side caption is struck through; the full measured boxes protect
        // every caption and icon at the proposed route.
        let source = graph.step_decoration_source(n);
        let visible = step_decorations(n, &source, item.body);
        let text = source.label.map_or("", |(_, _, text)| text);
        for (k, bounds) in [item.caption, item.icon].into_iter().enumerate() {
            let mut v = visible[k];
            let fixed = if k == 0 {
                node.label_position_fixed
            } else {
                node.icon_position_fixed
            };
            let Some(bounds) = bounds.filter(|_| fixed) else {
                continue;
            };
            let full_width = v.rect.is_none();
            if full_width {
                if k != 0 || !center_line_text(text) {
                    continue;
                }
                v.side = step_decoration_side(node.label_position);
                v.rect = Some(bounds);
            }
            if v.side.is_horizontal() {
                anchored.push(StepRouteDecoration {
                    visible: v.rect.unwrap(),
                    bounds,
                    full_width,
                });
            }
        }
        decorations.extend(item.caption);
        decorations.extend(item.icon);
        index.insert(n, i);
        items.push(item);
    }

    // Consecutive, non-overlapping step bodies bound each wire's corridor.
    let mut by_gap: Vec<Option<EdgeId>> = vec![None; edges.len()];
    for &edge in &edges {
        let record = &graph.edge_records[edge.0 as usize];
        let i = index.get(&record.from).copied().unwrap_or(0);
        let points = record.route.read();
        if index.get(&record.to).copied().unwrap_or(0) != i + 1
            || i >= by_gap.len()
            || by_gap[i].is_some()
            || points.len() != 2
            || record.is_curve
            || points[0].y != points[1].y
        {
            return false;
        }
        by_gap[i] = Some(edge);
    }
    let by_gap = by_gap.into_iter().map(Option::unwrap).collect::<Vec<_>>();
    let mut changed = false;
    for (i, &edge) in by_gap.iter().enumerate() {
        changed |= slide_clear_of_step_decoration(
            graph,
            edge,
            items[i].body,
            items[i + 1].body,
            &anchored,
            &decorations,
            &by_gap,
        );
    }
    changed
}

/// The SVG renderer puts one equally spaced tspan on each newline-delimited
/// row. For odd counts only the middle row can be struck by a centered shaft.
fn center_line_text(text: &str) -> bool {
    if text.len() > 1024 || text.contains(['\r', '\t']) {
        return false;
    }
    let lines = text.split('\n').collect::<Vec<_>>();
    lines.len() % 2 == 1
        && lines[lines.len() / 2]
            .chars()
            .any(|r| r.is_ascii_alphanumeric())
}

/// step_connectors.go plainStepConnections.
fn plain_step_connections(input: &Graph) -> bool {
    let rules = crate::theme_rules::special_rules(input);
    if rules.outer_container_double_border || rules.c4 {
        return false;
    }
    // A graph that was not lowered from D2 objects carries no source styles.
    if !input
        .nodes()
        .all(|(_, node)| node.d2_tala_attributes.is_some())
    {
        return false;
    }
    let objects = input.nodes().all(|(id, node)| {
        let attrs = node.d2_tala_attributes.unwrap();
        !attrs.style_beyond_paint
            && !attrs.icon_style
            && !attrs.link
            && !attrs.tooltip
            && !attrs.content_aspect_ratio
            && !input.node_has_language(id)
            && input
                .target_node_classes
                .get(&id)
                .is_none_or(|classes| classes.is_empty())
    });
    objects
        && input.edges().all(|(id, _)| {
            let arrows = input.edge_arrows(id);
            let declarations = input.edge_arrowhead_declarations(id);
            // `e.Style == d2graph.Style{StrokeWidth}` with a width of 2.
            let style = input.edge_style(id);
            let style_plain = crate::EdgeStyle {
                language: None,
                stroke_width: None,
                ..style.clone()
            } == crate::EdgeStyle::default()
                && style
                    .stroke_width
                    .as_deref()
                    .is_none_or(|width| width == "2")
                && input.d2_edge_validation(id).is_none_or(|validation| {
                    validation
                        .attributes
                        .style
                        .iter()
                        .all(|(key, value)| key == "stroke-width" && value.as_slice() == b"2")
                });
            arrows.source != arrows.target
                && declarations.source.is_none()
                && declarations.target.is_none()
                && input
                    .edge_label(id)
                    .is_none_or(|label| label.text.is_empty())
                && !input.connection_icon(id).has_icon()
                && input.edge_link(id).is_none()
                && input.edge_tooltip(id).is_none()
                && input
                    .target_edge_classes
                    .get(&id)
                    .is_none_or(|classes| classes.is_empty())
                && style_plain
        })
}

fn slide_clear_of_step_decoration(
    graph: &mut ArenaGraph,
    edge: EdgeId,
    from: Rect,
    to: Rect,
    anchored: &[StepRouteDecoration],
    decorations: &[Rect],
    neighbors: &[EdgeId],
) -> bool {
    const STROKE: f64 = 2.0;
    // d2target.TriangleArrowhead.Dimensions(2).
    let marker_length = 4.0 + STROKE * 3.0;
    let marker_height = 4.0 + STROKE * 4.0;
    // Allow a stroke radius and an extra pixel for the SVG coordinate rounding.
    let clearance = marker_height / 2.0 + STROKE / 2.0 + 1.0;
    let points = graph.edge_records[edge.0 as usize].route.read().to_vec();
    let (a, b) = (points[0], points[1]);
    if b.x - a.x < 2.0 * marker_length {
        return false;
    }
    let envelope = |left: Point, right: Point| Rect {
        origin: Point {
            x: left.x - 1.0,
            y: left.y - clearance,
        },
        size: Size {
            width: right.x - left.x + 2.0,
            height: 2.0 * clearance,
        },
    };
    let shaft = Rect {
        origin: Point {
            x: a.x,
            y: a.y - STROKE / 2.0,
        },
        size: Size {
            width: b.x - a.x,
            height: STROKE,
        },
    };
    let trace = |rect: Rect, border: Point, previous: Point| {
        d2_rs_core::shape_geometry::trace_shape_border(ShapeKind::Step, rect, border, previous)
    };
    let mut best_distance = f64::INFINITY;
    let mut changed = false;
    for obstacle in anchored {
        if !overlaps(shaft, obstacle.visible) {
            continue;
        }
        let bounds = obstacle.bounds;
        if obstacle.full_width
            && (a.x > bounds.origin.x
                || b.x < bounds.origin.x + bounds.size.width
                || (a.y - (bounds.origin.y + bounds.size.height / 2.0)).abs() > 1.0)
        {
            continue;
        }
        for y in [
            (bounds.origin.y - clearance).floor(),
            (bounds.origin.y + bounds.size.height + clearance).ceil(),
        ] {
            if y < from.origin.y + clearance
                || y > from.origin.y + from.size.height - clearance
                || (y - a.y).abs() >= best_distance
            {
                continue;
            }
            let l = Point {
                x: from.origin.x + from.size.width,
                y,
            };
            let r = Point { x: to.origin.x, y };
            let left = trace(from, l, r);
            let right = trace(to, r, l);
            if right.x <= left.x || right.x - left.x > b.x - a.x {
                continue;
            }
            let ink = envelope(left, right);
            if decorations
                .iter()
                .any(|&decoration| overlaps(ink, decoration))
                || neighbors.iter().any(|&other| {
                    other != edge && {
                        let points = graph.edge_records[other.0 as usize].route.read();
                        overlaps(ink, envelope(points[0], points[1]))
                    }
                })
            {
                continue;
            }
            best_distance = (y - a.y).abs();
            graph.edge_records[edge.0 as usize]
                .route
                .replace(RoutePoints::literal(&[left, right]));
            changed = true;
        }
    }
    changed
}
