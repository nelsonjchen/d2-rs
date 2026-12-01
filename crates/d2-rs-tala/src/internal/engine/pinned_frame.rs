// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Post-selection pinned-frame clearance, from pinned_frame.go (v0.10.0).
use super::frame_clearance::{LABEL_PADDING, NODE_GAP, overlaps, rendered_decoration_boxes};
use super::{ArenaGraph, Direction, Graph, LabelPosition, NodeId, Point, RoutePoints, ShapeKind};

fn square_type(shape: ShapeKind) -> bool {
    matches!(
        shape,
        ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
    )
}

fn plain_edge(input: &Graph) -> bool {
    input.edges().all(|(id, _)| {
        let style_empty = input
            .edge_styles
            .get(id.0 as usize)
            .is_none_or(|style| *style == crate::EdgeStyle::default());
        let validation = input
            .d2_edge_validation
            .get(id.0 as usize)
            .and_then(Option::as_ref);
        // adapter.go KeepExplicit: tooltip, link, icon, classes, arrowhead maps.
        style_empty
            && validation.is_none_or(|validation| {
                validation.attributes.style.is_empty()
                    && validation.source_arrowhead.is_none()
                    && validation.target_arrowhead.is_none()
            })
            && !input.connection_icon(id).has_icon()
            && input.edge_tooltip(id).is_none()
            && input.edge_link(id).is_none()
            && input
                .target_edge_classes
                .get(&id)
                .is_none_or(|classes| classes.is_empty())
    })
}

/// pinned_frame.go clearPinnedFrameNeighbor: a pinned frame can have enough
/// authored height for its two connected children even though their selected
/// row covers a neighboring pin. Returns whether the frame changed.
pub(super) fn clear_pinned_frame_neighbor(input: &Graph, graph: &mut ArenaGraph) -> bool {
    let edges = graph
        .edge_order
        .header()
        .iter_slots()
        .map(|edge| edge.expect("nil graph edge"))
        .collect::<Vec<_>>();
    let roots = graph
        .containers
        .get(&None)
        .map(|roots| roots.into_iter().collect::<Vec<_>>())
        .unwrap_or_default();
    if input.nodes.len() != 4
        || graph.node_order.len() != 4
        || input.edges.len() != 1
        || edges.len() != 1
        || roots.len() != 2
        || graph.root_hierarchy
        || crate::theme_rules::special_rules(input).outer_container_double_border
    {
        return false;
    }
    let edge_index = edges[0].0 as usize;
    let edge = &graph.edge_records[edge_index];
    let (a, b) = (edge.from, edge.to);
    let Some(frame) = graph.nodes[a.0 as usize].container else {
        return false;
    };
    let frame_node = &graph.nodes[frame.0 as usize];
    let children = graph
        .containers
        .get(&Some(frame))
        .map_or(0, |children| children.len());
    if a == b
        || graph.nodes[b.0 as usize].container != Some(frame)
        || frame_node.container.is_some()
        || frame_node.fixed_top_left.is_none()
        || frame_node.desired_height != Some(frame_node.rect.size.height)
        || frame_node.desired_width.is_some()
        || graph.nodes[a.0 as usize].fixed_top_left.is_some()
        || graph.nodes[b.0 as usize].fixed_top_left.is_some()
        || children != 2
    {
        return false;
    }
    let points = edge.route.read().to_vec();
    if edge.reversed_for_layout
        || edge.source_arrow
        || !edge.target_arrow
        || !plain_edge(input)
        || edge.label.is_some()
        || edge.is_curve
        || points.len() != 2
    {
        return false;
    }
    let neighbor = if roots[0] == frame {
        roots[1]
    } else {
        roots[0]
    };
    let body = |graph: &ArenaGraph, n: NodeId| crate::Rect {
        origin: graph.position(n).expect("positioned node"),
        size: graph.nodes[n.0 as usize].rect.size,
    };
    if graph.nodes[neighbor.0 as usize].fixed_top_left.is_none()
        || !overlaps(body(graph, frame), body(graph, neighbor))
    {
        return false;
    }
    if !super::frame_clearance::plain_source_styles(input)
        || input.source_metadata.as_deref().is_some_and(|source| {
            source
                .objects
                .values()
                .any(|object| !object.value["attributes"]["icon"].is_null())
        })
    {
        return false;
    }
    for (_, node) in input.nodes() {
        if !matches!(node.shape, ShapeKind::Rectangle)
            || node
                .direction
                .is_some_and(|direction| direction != Direction::Down)
            || node.d2_near_key.is_some()
            || node.has_icon
            || node
                .d2_authored_geometry
                .as_ref()
                .is_some_and(|geometry| geometry.left.is_some() != geometry.top.is_some())
        {
            return false;
        }
    }
    if input
        .explicit_direction
        .is_some_and(|direction| direction != Direction::Down)
    {
        return false;
    }
    for &n in &graph.node_order {
        let node = &graph.nodes[n.0 as usize];
        if !square_type(node.shape)
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || node.sequence.is_some()
            || node.rect.size.width != node.rect.size.width.trunc()
            || node.rect.size.height != node.rect.size.height.trunc()
        {
            return false;
        }
    }
    for n in [a, b] {
        let node = &graph.nodes[n.0 as usize];
        if let Some(label) = node.label_size
            && (node.label_position != LabelPosition::InsideMiddleCenter
                || label.width + 2.0 * LABEL_PADDING > node.rect.size.width
                || label.height + 2.0 * LABEL_PADDING > node.rect.size.height)
        {
            return false;
        }
    }
    // Keep a straight, center-to-center connection with exactly the same
    // length. Put the two tiles on a common centerline and retain the side
    // margins they had in the row.
    let (a_box, b_box, frame_box) = (body(graph, a), body(graph, b), body(graph, frame));
    let (start, end) = (points[0], points[1]);
    let a_center_y = a_box.origin.y + a_box.size.height / 2.0;
    let b_center_y = b_box.origin.y + b_box.size.height / 2.0;
    if start.x != a_box.origin.x + a_box.size.width
        || start.y != a_center_y
        || end.x != b_box.origin.x
        || end.y != b_center_y
        || start.y != end.y
        || end.x <= start.x
    {
        return false;
    }
    let gap = end.x - start.x;
    let span = a_box.size.width.max(b_box.size.width);
    let width = frame_box.size.width - (b_box.origin.x + b_box.size.width - a_box.origin.x) + span;
    let right = frame_box.origin.x + width;
    let neighbor_box = body(graph, neighbor);
    if right + NODE_GAP > neighbor_box.origin.x {
        return false;
    }
    if let Some(caption) =
        rendered_decoration_boxes(graph, neighbor).and_then(|boxes| boxes.caption)
        && right + NODE_GAP > caption.origin.x
    {
        return false;
    }
    let x = a_box.origin.x + span / 2.0;
    let y = a_box.origin.y.min(b_box.origin.y);
    // The exporter uses integer tile origins. Keep both center ports exact
    // after export, including for rectangles of odd width.
    let a_left = x - a_box.size.width / 2.0;
    let b_left = x - b_box.size.width / 2.0;
    if a_left.trunc() != a_left || b_left.trunc() != b_left || y.trunc() != y || gap.trunc() != gap
    {
        return false;
    }
    let bottom = y + a_box.size.height + gap + b_box.size.height;
    if bottom + NODE_GAP.max(y - frame_box.origin.y) > frame_box.origin.y + frame_box.size.height {
        return false;
    }
    if frame_node.label_size.is_some() {
        let label = frame_node.label_size.expect("frame label");
        if frame_node.label_position != LabelPosition::InsideTopCenter
            || label.width + 2.0 * NODE_GAP > width
        {
            return false;
        }
        if let Some(title) = rendered_decoration_boxes(graph, frame).and_then(|boxes| boxes.caption)
            && title.origin.y + title.size.height + LABEL_PADDING > y
        {
            return false;
        }
    }
    graph.nodes[frame.0 as usize].rect.size.width = width;
    graph.set_position(a, Point { x: a_left, y });
    graph.set_position(
        b,
        Point {
            x: b_left,
            y: y + a_box.size.height + gap,
        },
    );
    graph.edge_records[edge_index]
        .route
        .replace(RoutePoints::literal(&[
            Point {
                x,
                y: y + a_box.size.height,
            },
            Point {
                x,
                y: y + a_box.size.height + gap,
            },
        ]));
    true
}
