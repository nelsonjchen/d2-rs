// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Post-selection tree caption passes, from packed_tree_tile.go and
//! packed_tree_labels.go (v0.10.0).
use super::decoration_clearance::{Pixels, decoration_pixels};
use super::frame_clearance::{
    LABEL_PADDING, NODE_GAP, overlaps, plain_caption_spacing, plain_source_styles,
    rendered_decoration_boxes,
};
use super::{ArenaGraph, Graph, NodeId, Point, Rect, ShapeKind, Size};

/// packed_tree_tile.go hasCompetingTreeCaptions.
pub(super) fn has_competing_tree_captions(graph: &ArenaGraph) -> bool {
    let edges = graph.member_edges().count();
    if graph.node_order.len() > 16 || !(2..=16).contains(&edges) {
        return false;
    }
    graph.node_order.iter().any(|&n| {
        graph.nodes[n.0 as usize]
            .edges
            .read()
            .iter()
            .filter(|&&id| {
                let e = &graph.edge_records[id.0 as usize];
                (e.from == n && e.source_arrowhead_label.is_some())
                    || (e.to == n && e.target_arrowhead_label.is_some())
            })
            .nth(1)
            .is_some()
    })
}

fn plain_style(style: Option<&d2_rs_core::D2ValidationAttributes>) -> bool {
    style.is_none_or(|attributes| {
        attributes
            .style
            .keys()
            .all(|key| key == "font-size" || key == "stroke-width")
    })
}

/// packed_tree_tile.go plain: an edge Style may retain FontSize and
/// StrokeWidth only. Font size is not stored on EdgeStyle. stroke, fill,
/// stroke-dash, font, font-color and text-transform are absent from
/// D2_VALIDATED_STYLE_KEYS, so the validation map cannot reject them.
fn caption_plain_edge_style(style: &d2_rs_core::EdgeStyle) -> bool {
    style.language.is_none()
        && style.opacity.is_none()
        && style.stroke.is_none()
        && style.fill.is_none()
        && style.stroke_dash.is_none()
        && style.border_radius.is_none()
        && style.animated.is_none()
        && style.font.is_none()
        && style.font_color.is_none()
        && style.italic.is_none()
        && style.underline.is_none()
        && style.text_transform.is_none()
        && style.filled.is_none()
}

/// packed_tree_tile.go supportsTreeCaptionComparison: endpoint coverage uses
/// the final integer shape boxes and rendered routes. Badges, custom paint
/// and animation may change the visible extent of either.
pub(super) fn supports_tree_caption_comparison(input: &Graph, graph: &ArenaGraph) -> bool {
    let rules = crate::theme_rules::special_rules(input);
    if rules.outer_container_double_border || rules.c4 {
        return false;
    }
    if !plain_source_styles(input) {
        return false;
    }
    if input.source_metadata.as_deref().is_some_and(|source| {
        source
            .objects
            .values()
            .any(|object| object.value["zIndex"].as_i64().unwrap_or(0) != 0)
            || source.edges.values().any(|edge| {
                let attrs = &edge["attributes"];
                ["icon", "tooltip", "link"]
                    .iter()
                    .any(|key| !attrs[key].is_null())
                    || edge["zIndex"].as_i64().unwrap_or(0) != 0
            })
    }) {
        return false;
    }
    let objects = input.nodes().all(|(_, node)| {
        !node.has_icon
            && !matches!(node.shape, ShapeKind::Class | ShapeKind::SqlTable)
            && !node.d2_authored_geometry.as_ref().is_some_and(|geometry| {
                geometry
                    .attributes
                    .as_ref()
                    .is_some_and(|raw| raw.attributes.style.contains_key("stroke-width"))
            })
    });
    if !objects {
        return false;
    }
    let edges = input.edges().all(|(id, _)| {
        let validation = input
            .d2_edge_validation
            .get(id.0 as usize)
            .and_then(Option::as_ref);
        let style = input.edge_styles.get(id.0 as usize);
        input.edge_icon(id).is_none()
            && input.edge_tooltip(id).is_none()
            && input.edge_link(id).is_none()
            && input
                .target_edge_classes
                .get(&id)
                .is_none_or(|classes| classes.is_empty())
            && style.is_none_or(caption_plain_edge_style)
            && validation.is_none_or(|validation| {
                plain_style(Some(&validation.attributes))
                    && plain_style(validation.source_arrowhead.as_ref())
                    && plain_style(validation.target_arrowhead.as_ref())
            })
    });
    edges
        && graph.member_edges().all(|edge| {
            [&edge.source_arrowhead_label, &edge.target_arrowhead_label]
                .into_iter()
                .flatten()
                .all(|label| label.text.len() <= 1024 && plain_caption_spacing(&label.text))
        })
}

/// geo.TruncateDecimals.
fn truncate_decimals(v: f64) -> f64 {
    (v * 1000.0) as i64 as f64 / 1000.0
}

/// packed_tree_labels.go packedTreeCaptionBoxes: connector text at its final
/// exported position, after routing and packing.
fn packed_tree_caption_boxes(graph: &ArenaGraph) -> Option<(Vec<Rect>, Vec<Rect>)> {
    let edge_count = graph.member_edges().count();
    if graph.root_hierarchy || graph.node_order.len() > 16 || !(2..=16).contains(&edge_count) {
        return None;
    }
    let mut endpoints = Vec::new();
    let mut other = Vec::new();
    for e in graph.member_edges() {
        if e.is_invisible() {
            continue;
        }
        let points = e.route.read();
        if e.is_curve || points.len() < 2 || points.len() > 128 {
            return None;
        }
        let texts = [
            e.label.as_ref().map(|label| label.text.as_str()),
            e.source_arrowhead_label
                .as_ref()
                .map(|label| label.text.as_str()),
            e.target_arrowhead_label
                .as_ref()
                .map(|label| label.text.as_str()),
        ];
        if texts
            .iter()
            .flatten()
            .any(|text| text.len() > 1024 || !plain_caption_spacing(text))
        {
            return None;
        }
        if texts.iter().all(Option::is_none) {
            continue;
        }
        // Match the polyline written by the patch and D2 exporter, including
        // decimal and float32 rounding of each coordinate.
        let mut route = Vec::with_capacity(points.len());
        for (i, point) in points.iter().enumerate() {
            if i > 0 && *point == points[i - 1] {
                continue;
            }
            route.push(Point {
                x: f64::from(truncate_decimals(point.x) as f32),
                y: f64::from(truncate_decimals(point.y) as f32),
            });
        }
        if route.len() < 2 {
            return None;
        }
        for (target, label) in [
            (false, e.source_arrowhead_label.as_ref()),
            (true, e.target_arrowhead_label.as_ref()),
        ] {
            let Some(label) = label else {
                continue;
            };
            if label.size.width >= 1.0
                && label.size.height >= 1.0
                && let Some(rect) =
                    crate::internal::labels::arrowhead_label_rect_for_route(e, &route, target)
            {
                endpoints.push(Rect {
                    origin: rect.origin,
                    size: Size {
                        width: label.size.width.trunc(),
                        height: label.size.height.trunc(),
                    },
                });
            }
        }
        if let Some(label) = &e.label {
            let stroke_width = e
                .style
                .stroke_width
                .as_deref()
                .and_then(|value| value.parse::<i64>().ok())
                .map_or(2.0, |value| value as f64);
            let (mut position, mut percentage) = (label.position, label.percentage);
            if e.reversed_for_layout {
                position = position.mirrored();
                percentage = 1.0 - percentage;
                route.reverse();
            }
            let (width, height) = (label.size.width.trunc(), label.size.height.trunc());
            let origin =
                if e.moving_icon.footprint != d2_rs_core::connection_icon::MovingFootprint::None {
                    // packed_tree_labels.go: the route and percentage are already
                    // reversed, so LabelTopLeft must not reverse them again.
                    d2_rs_core::connection_icon::label_top_left(
                        &route,
                        position,
                        e.moving_icon.stroke_width,
                        f64::from(percentage as f32),
                        Size { width, height },
                        e.moving_icon.footprint,
                        e.moving_icon.border_radius,
                        false,
                        e.moving_icon.insets,
                    )?
                } else {
                    crate::internal::labels::route_label_top_left(
                        &route,
                        position,
                        f64::from(percentage as f32),
                        width,
                        height,
                        stroke_width,
                    )?
                };
            other.push(Rect {
                origin,
                size: Size { width, height },
            });
        }
    }
    Some((endpoints, other))
}

/// Round obstructions outwards. Rendered node bodies already use integers.
fn pixels(b: Rect) -> Pixels {
    Pixels::new(
        b.origin.x.floor() as i64,
        b.origin.y.floor() as i64,
        (b.origin.x + b.size.width).ceil() as i64,
        (b.origin.y + b.size.height).ceil() as i64,
    )
}

/// packed_tree_tile.go clearPackedTreeTile: keep both the selected ports and
/// their placement when a single free tile can slide clear of the captions
/// inside the existing canvas. Returns the moved tile.
pub(super) fn clear_packed_tree_tile(input: &Graph, graph: &mut ArenaGraph) -> Option<NodeId> {
    let roots = graph.containers.get(&None).map_or(0, |roots| roots.len());
    if roots != graph.node_order.len() || input.nodes.len() != graph.node_order.len() {
        return None;
    }
    if input.nodes().any(|(_, node)| {
        node.d2_near_key.is_some()
            || node
                .d2_authored_geometry
                .as_ref()
                .is_some_and(|geometry| geometry.left.is_some() != geometry.top.is_some())
    }) {
        return None;
    }
    let mut tile = None;
    let mut body = Pixels::default();
    let mut envelope = Pixels::default();
    let mut siblings = Vec::new();
    let mut blocks = Vec::new();
    for &n in &graph.node_order {
        let node = &graph.nodes[n.0 as usize];
        let square = matches!(
            node.shape,
            ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
        );
        if !(square
            || matches!(
                node.shape,
                ShapeKind::Oval | ShapeKind::Circle | ShapeKind::Document
            ))
            || !node.nears.is_empty()
            || node.hierarchy.is_some()
            || node.sequence.is_some()
            || node.is_invisible
            || node.cluster.is_some()
            || node.has_icon
            || node.is_multiple
            || node.is_3d
        {
            return None;
        }
        let d = rendered_decoration_boxes(graph, n)?;
        let b = decoration_pixels(d.body);
        envelope = envelope.union(b);
        if node.edges.is_empty() {
            if tile.is_some()
                || !square
                || node.fixed_top_left.is_some()
                || d.caption.is_some_and(|caption| !pixels(caption).within(b))
            {
                return None;
            }
            tile = Some(n);
            body = b;
        } else {
            siblings.push(b);
            blocks.push(b.inset(-(NODE_GAP as i64)));
            if let Some(caption) = d.caption {
                blocks.push(pixels(caption).inset(-(LABEL_PADDING as i64)));
            }
        }
    }
    let tile = tile?;
    let (endpoints, other) = packed_tree_caption_boxes(graph)?;
    let tile_box = Rect {
        origin: Point {
            x: body.min_x as f64,
            y: body.min_y as f64,
        },
        size: Size {
            width: body.dx() as f64,
            height: body.dy() as f64,
        },
    };
    if !endpoints.iter().any(|caption| overlaps(tile_box, *caption)) {
        return None;
    }
    let text = endpoints.into_iter().chain(other).collect::<Vec<_>>();
    for caption in &text {
        blocks.push(pixels(*caption).inset(-(LABEL_PADDING as i64)));
    }
    let mut segments = 0;
    for e in graph.member_edges() {
        let points = e.route.read();
        segments += points.len().saturating_sub(1);
        if points.len() < 2 || segments > 128 {
            return None;
        }
        for head in [&e.source_arrowhead, &e.target_arrowhead] {
            if head
                .as_deref()
                .is_some_and(|head| !head.is_empty() && head != "none" && head != "triangle")
            {
                return None;
            }
        }
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let p = Rect {
                origin: Point {
                    x: a.x.min(b.x),
                    y: a.y.min(b.y),
                },
                size: Size {
                    width: (a.x - b.x).abs(),
                    height: (a.y - b.y).abs(),
                },
            };
            blocks.push(pixels(p).inset(-(NODE_GAP as i64)));
        }
    }
    let align = |a0: i64, a1: i64, b0: i64, b1: i64| {
        if a0 + a1 == b0 + b1 {
            2
        } else if a0 == b0 || a1 == b1 {
            1
        } else {
            0
        }
    };
    let mut best = body;
    let mut distance = i64::MAX;
    let mut try_shift = |dx: i64, dy: i64| {
        let shift = dx.max(-dx).max(dy).max(-dy);
        if shift == 0 || shift >= distance || shift > body.dx().max(body.dy()) {
            return;
        }
        let candidate = body.add(dx, dy);
        if !candidate.within(envelope) || blocks.iter().any(|block| candidate.overlaps(*block)) {
            return;
        }
        for b in &siblings {
            if align(candidate.min_x, candidate.max_x, b.min_x, b.max_x)
                < align(body.min_x, body.max_x, b.min_x, b.max_x)
                || align(candidate.min_y, candidate.max_y, b.min_y, b.max_y)
                    < align(body.min_y, body.max_y, b.min_y, b.max_y)
            {
                return;
            }
        }
        best = candidate;
        distance = shift;
    };
    // Try just the sides of obstructed text and pre-existing rows or columns.
    for caption in &text {
        let b = pixels(*caption).inset(-(LABEL_PADDING as i64));
        if !b.overlaps(body) {
            continue;
        }
        try_shift(b.min_x - body.max_x, 0);
        try_shift(b.max_x - body.min_x, 0);
        try_shift(0, b.min_y - body.max_y);
        try_shift(0, b.max_y - body.min_y);
    }
    for b in &siblings {
        try_shift(b.min_x - body.min_x, 0);
        try_shift(b.max_x - body.max_x, 0);
        try_shift(0, b.min_y - body.min_y);
        try_shift(0, b.max_y - body.max_y);
    }
    if best == body {
        return None;
    }
    graph.set_position(
        tile,
        Point {
            x: best.min_x as f64,
            y: best.min_y as f64,
        },
    );
    Some(tile)
}
