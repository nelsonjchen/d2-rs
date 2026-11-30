// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Post-selection clearance for one isolated frame, from frame_clearance.go
//! (Go bdbd5e0fb). The frame uses its existing space: no packing, neighbor
//! or connection changes.
use super::{ArenaGraph, Graph, LabelPosition, NodeId, Point, Rect, ShapeKind, Size};

/// label.PADDING.
pub(super) const LABEL_PADDING: f64 = 5.0;
/// layoutgraph.NodeGap.
pub(super) const NODE_GAP: f64 = 20.0;
/// d2target.DEFAULT_ICON_SIZE and MAX_ICON_SIZE.
const DEFAULT_ICON_SIZE: i64 = 32;
const MAX_ICON_SIZE: i64 = 64;

/// decoration_clearance.go nodeDecorationBoxes.
pub(super) struct DecorationBoxes {
    pub(super) body: Rect,
    pub(super) caption: Option<Rect>,
    pub(super) icon: Option<Rect>,
}

pub(super) fn is_outside(position: LabelPosition) -> bool {
    ArenaGraph::label_position_is_outside(position)
}

pub(super) fn is_border(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::BorderTopLeft
            | LabelPosition::BorderTopCenter
            | LabelPosition::BorderTopRight
            | LabelPosition::BorderLeftTop
            | LabelPosition::BorderLeftMiddle
            | LabelPosition::BorderLeftBottom
            | LabelPosition::BorderRightTop
            | LabelPosition::BorderRightMiddle
            | LabelPosition::BorderRightBottom
            | LabelPosition::BorderBottomLeft
            | LabelPosition::BorderBottomCenter
            | LabelPosition::BorderBottomRight
    )
}

/// d2target.GetIconSize, in its integer arithmetic.
pub(super) fn icon_size(bounds: Rect, position: LabelPosition) -> f64 {
    let min_dimension = bounds.size.width.min(bounds.size.height) as i64;
    if min_dimension <= 0 {
        return 0.0;
    }
    let half = (0.5 * min_dimension as f64).ceil() as i64;
    let mut size = if position == LabelPosition::InsideMiddleCenter {
        half
    } else {
        min_dimension.min(DEFAULT_ICON_SIZE.max(half))
    };
    size = size.min(MAX_ICON_SIZE);
    if !is_outside(position) {
        let padding = 2 * LABEL_PADDING as i64;
        size = size.min(
            (bounds.size.width as i64 - padding)
                .max(0)
                .min((bounds.size.height as i64 - padding).max(0)),
        );
    }
    size as f64
}

pub(super) fn overlaps(a: Rect, b: Rect) -> bool {
    a.origin.x < b.origin.x + b.size.width
        && a.origin.x + a.size.width > b.origin.x
        && a.origin.y < b.origin.y + b.size.height
        && a.origin.y + a.size.height > b.origin.y
}

fn center(rect: Rect) -> Point {
    Point {
        x: rect.origin.x + rect.size.width / 2.0,
        y: rect.origin.y + rect.size.height / 2.0,
    }
}

/// decoration_clearance.go renderedDecorationBoxes: the exporter's integer
/// body and the decorations painted on it.
pub(super) fn rendered_decoration_boxes(graph: &ArenaGraph, id: NodeId) -> Option<DecorationBoxes> {
    let node = &graph.nodes[id.0 as usize];
    let position = graph.position(id)?;
    let body = Rect {
        origin: Point {
            x: position.x.trunc(),
            y: position.y.trunc(),
        },
        size: Size {
            width: node.rect.size.width.trunc(),
            height: node.rect.size.height.trunc(),
        },
    };
    let inner = ArenaGraph::shape_inner_rect(node.shape, body.origin, body.size);
    let anchor = |outer: bool| if outer { body } else { inner };
    let caption = node
        .label_size
        .filter(|_| node.label_text_present)
        .map(|size| {
            let size = Size {
                width: size.width.trunc(),
                height: size.height.trunc(),
            };
            let position = node.label_position;
            Rect {
                origin: super::labels::point_on_box(
                    position,
                    anchor(is_outside(position) || is_border(position)),
                    size,
                ),
                size,
            }
        });
    let icon = (node.has_icon && node.shape != ShapeKind::Image).then(|| {
        let position = node
            .icon_position
            .unwrap_or(LabelPosition::InsideMiddleCenter);
        let bounds = anchor(is_outside(position));
        let side = icon_size(bounds, position);
        let size = Size {
            width: side,
            height: side,
        };
        Rect {
            origin: super::labels::point_on_box(position, bounds, size),
            size,
        }
    });
    Some(DecorationBoxes {
        body,
        caption,
        icon,
    })
}

/// frame_clearance.go frameContains: the farthest padded corner suffices for
/// both a rectangle and an ellipse.
fn frame_contains(frame: Rect, content: Rect, delta: Point, oval: bool, margin: f64) -> bool {
    let rx = frame.size.width / 2.0;
    let ry = frame.size.height / 2.0;
    let frame_center = center(frame);
    let point = center(content);
    let dx = (point.x + delta.x - frame_center.x).abs() + content.size.width / 2.0 + margin;
    let dy = (point.y + delta.y - frame_center.y).abs() + content.size.height / 2.0 + margin;
    if oval {
        dx * dx / (rx * rx) + dy * dy / (ry * ry) <= 1.0
    } else {
        dx <= rx && dy <= ry
    }
}

/// layoutgraph.PlainCaptionSpacing.
pub(super) fn plain_caption_spacing(text: &str) -> bool {
    text.trim() == text && !text.contains("  ") && !text.contains(['\r', '\n', '\t'])
}

/// Source objects whose style is font size alone, with no icon style,
/// tooltip, link, language, classes, grid or content aspect ratio.
pub(super) fn plain_source_styles(input: &Graph) -> bool {
    let lowered = input
        .nodes()
        .all(|(_, node)| node.d2_tala_attributes.is_some());
    if !lowered && !super::has_complete_refinement_styles(input) {
        return false;
    }
    if input.source_metadata.as_deref().is_some_and(|source| {
        source.objects.values().any(|object| {
            let attrs = &object.value["attributes"];
            ["tooltip", "link", "language"]
                .iter()
                .any(|key| !attrs[key].is_null())
                || !object.value["contentAspectRatio"].is_null()
                || attrs["style"].as_object().is_some_and(|style| {
                    style
                        .iter()
                        .any(|(key, value)| key != "fontSize" && !value.is_null())
                })
                || attrs["iconStyle"]
                    .as_object()
                    .is_some_and(|style| style.values().any(|value| !value.is_null()))
        })
    }) {
        return false;
    }
    input.nodes().all(|(id, node)| {
        node.grid_rows.is_none()
            && node.grid_columns.is_none()
            && !node.d2_tala_attributes.is_some_and(|attrs| {
                attrs.link || attrs.tooltip || attrs.style_beyond_font_size || attrs.icon_style
            })
            && !input.node_has_language(id)
            && input
                .target_node_classes
                .get(&id)
                .is_none_or(|classes| classes.is_empty())
    })
}

/// The source-object gate: font size is already measured; other
/// presentation styles can change the painted or visible footprint.
fn plain_source_objects(input: &Graph) -> bool {
    if !plain_source_styles(input) {
        return false;
    }
    input.nodes().all(|(id, node)| {
        node.d2_near_key.is_none()
            && node.near.is_none()
            && node.canvas_position.is_none()
            && node.locked_position.is_none()
            && node.constrained_x.is_none()
            && node.constrained_y.is_none()
            && !node
                .d2_authored_geometry
                .as_ref()
                .is_some_and(|geometry| geometry.left.is_some() || geometry.top.is_some())
            && plain_caption_spacing(input.node_labels.get(&id).map_or("", String::as_str))
    })
}

/// frame_clearance.go clearIsolatedFrameDecoration. Returns the moved child.
pub(super) fn clear_isolated_frame_decoration(
    input: &Graph,
    graph: &mut ArenaGraph,
) -> Option<NodeId> {
    if input.nodes.len() != 2
        || !input.edges.is_empty()
        || graph.node_order.len() != 2
        || graph.root_hierarchy
    {
        return None;
    }
    let roots = graph.containers.get(&None)?.into_iter().collect::<Vec<_>>();
    let [frame] = roots[..] else {
        return None;
    };
    let children = graph
        .containers
        .get(&Some(frame))?
        .into_iter()
        .collect::<Vec<_>>();
    let [child] = children[..] else {
        return None;
    };
    let frame_node = &graph.nodes[frame.0 as usize];
    let child_node = &graph.nodes[child.0 as usize];
    let oval = matches!(frame_node.shape, ShapeKind::Oval | ShapeKind::Circle);
    let rectangular = |shape: ShapeKind| {
        matches!(
            shape,
            ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
        )
    };
    if (!rectangular(frame_node.shape) && !oval)
        || !rectangular(child_node.shape)
        || frame_node.force_hierarchy
        || child_node.force_hierarchy
        || child_node.has_icon
    {
        return None;
    }
    if !plain_source_objects(input) {
        return None;
    }

    let child_paint = rendered_decoration_boxes(graph, child)?;
    let mut content = child_paint.body;
    if let Some(caption) = child_paint.caption {
        let left = content.origin.x.min(caption.origin.x);
        let top = content.origin.y.min(caption.origin.y);
        let right =
            (content.origin.x + content.size.width).max(caption.origin.x + caption.size.width);
        let bottom =
            (content.origin.y + content.size.height).max(caption.origin.y + caption.size.height);
        content = Rect {
            origin: Point { x: left, y: top },
            size: Size {
                width: right - left,
                height: bottom - top,
            },
        };
    }
    let frame_paint = rendered_decoration_boxes(graph, frame)?;
    // Set the moving coordinate from its exported origin.
    let move_child = |graph: &mut ArenaGraph, delta: Point| {
        let mut position = graph.position(child).expect("positioned child");
        if delta.x != 0.0 {
            position.x = child_paint.body.origin.x + delta.x;
        }
        if delta.y != 0.0 {
            position.y = child_paint.body.origin.y + delta.y;
        }
        graph.set_position(child, position);
    };

    let frame_label = frame_node.label_size.is_some();
    // A wide anchored caption can escape a wall while there is still room
    // on the opposite side: center the visible footprint along one axis
    // before moving the tile on both axes.
    if !frame_label
        && !frame_node.has_icon
        && let Some(caption) = child_paint.caption
        && child_node.label_size.is_some()
        && child_node.label_position_fixed
        && !is_outside(child_node.label_position)
    {
        if frame_contains(frame_paint.body, caption, Point::default(), oval, 0.0) {
            return None;
        }
        let dx = (center(frame_paint.body).x - center(content).x).round();
        let dy = (center(frame_paint.body).y - center(content).y).round();
        for delta in [
            Point { x: dx, y: 0.0 },
            Point { x: 0.0, y: dy },
            Point { x: dx, y: dy },
        ] {
            if frame_contains(frame_paint.body, content, delta, oval, NODE_GAP) {
                move_child(graph, delta);
                return Some(child);
            }
        }
        return None;
    }

    // One fixed interior decoration is checked against the tile and its
    // caption separately: their bounding union can have empty space.
    let mut obstacle = None;
    if frame_label && !is_outside(frame_node.label_position) {
        if !frame_node.label_position_fixed {
            return None;
        }
        obstacle = frame_paint.caption;
    }
    if frame_node.has_icon {
        let position = frame_node
            .icon_position
            .unwrap_or(LabelPosition::InsideMiddleCenter);
        if !is_outside(position) {
            if obstacle.is_some() || !frame_node.icon_position_fixed {
                return None;
            }
            obstacle = frame_paint.icon;
        }
    }
    let obstacle = obstacle?;
    if !overlaps(obstacle, child_paint.body)
        && child_paint
            .caption
            .is_none_or(|caption| !overlaps(obstacle, caption))
    {
        return None;
    }

    // Separate along the nearest feasible side. The gutter keeps the child
    // clear of the wall, including on an ellipse.
    let mut best = Point::default();
    let mut best_distance = f64::INFINITY;
    for delta in [
        Point {
            x: 0.0,
            y: (obstacle.origin.y + obstacle.size.height + LABEL_PADDING - content.origin.y).ceil(),
        },
        Point {
            x: 0.0,
            y: (obstacle.origin.y - LABEL_PADDING - content.origin.y - content.size.height).floor(),
        },
        Point {
            x: (obstacle.origin.x + obstacle.size.width + LABEL_PADDING - content.origin.x).ceil(),
            y: 0.0,
        },
        Point {
            x: (obstacle.origin.x - LABEL_PADDING - content.origin.x - content.size.width).floor(),
            y: 0.0,
        },
    ] {
        let distance = delta.x.abs() + delta.y.abs();
        if distance < best_distance
            && frame_contains(frame_paint.body, content, delta, oval, NODE_GAP)
        {
            best = delta;
            best_distance = distance;
        }
    }
    if best_distance < f64::INFINITY {
        move_child(graph, best);
        return Some(child);
    }
    None
}
