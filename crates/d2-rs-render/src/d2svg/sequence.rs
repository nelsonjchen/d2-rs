// SPDX-License-Identifier: MPL-2.0
//! Sequence caption placement and lifeline knockouts from d2target.

use super::{geo::Point, label::Position};
use crate::target::{TargetConnection, TargetDiagram, TargetMotionBox, TargetShape};

#[derive(Clone, Debug, PartialEq)]
pub struct LabelGap {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub opacity: f64,
}

impl TargetDiagram {
    /// The sequence captions that mask each connection stroke in a playback pose.
    pub fn playback_lifeline_gaps(
        &self,
        sketch: bool,
        paint_visible: impl Fn(&str) -> bool,
    ) -> Vec<Vec<LabelGap>> {
        lifeline_label_gaps(
            self.shapes_slice(),
            self.connections_slice(),
            sketch,
            paint_visible,
        )
    }

    /// d2scenebuild build.go: per shape, `hasActivations &&
    /// shape.OverlaySequenceCaption(diagram.Shapes, sketch)`.
    pub fn sequence_caption_overlays(&self, sketch: bool) -> Vec<bool> {
        let shapes = self.shapes_slice();
        if !shapes
            .iter()
            .any(|shape| shape.sequence_role == "span" && shape.opacity.0 > 0.0)
        {
            return Vec::new();
        }
        shapes
            .iter()
            .map(|shape| overlay_caption(shape, shapes, sketch))
            .collect()
    }
}

pub(super) fn caption_padding(shape: &TargetShape) -> f64 {
    if shape.sequence_role == "group" && shape.label_position_str() == "INSIDE_TOP_LEFT" {
        super::label::PADDING - 1.0
    } else {
        0.0
    }
}

fn caption_top_left(shape: &TargetShape) -> Point {
    let mut position = Position::from_string(shape.label_position_str());
    if position == Position::Unset && matches!(shape.language.as_str(), "markdown" | "latex") {
        position = Position::InsideMiddleCenter;
    }
    let geometry = shape.geometry();
    let bounds = if position.is_outside() || position.is_border() {
        shape.outer_label_box(geometry.get_box())
    } else {
        geometry.get_inner_box()
    };
    shape.label_top_left(position, &bounds)
}

fn sketch_deviation(length: f64, sketch: bool, animated: bool) -> f64 {
    if !sketch || animated {
        return 0.0;
    }
    let bound = std::f64::consts::SQRT_2 + 0.75 * 0.005 * length;
    if length > 500.0 { bound * 0.4 } else { bound }
}

pub(super) fn overlay_caption(shape: &TargetShape, shapes: &[TargetShape], sketch: bool) -> bool {
    if shape.label.is_empty() || shape.opacity.0 <= 0.0 {
        return false;
    }
    if shape.sequence_role == "branch" {
        return true;
    }
    if shape.sequence_role != "group" || shape.label_fill.as_deref().is_none_or(str::is_empty) {
        return false;
    }
    if shape.opacity.0 == 1.0 {
        return true;
    }
    let pad = caption_padding(shape);
    let mut caption = caption_top_left(shape);
    if let Some(offset) = &shape.motion_offset {
        caption.x += offset.x.0;
        caption.y += offset.y.0;
    }
    shapes
        .iter()
        .filter(|bar| bar.sequence_role == "span" && bar.opacity.0 > 0.0)
        .any(|bar| {
            let dx = bar.motion_offset.as_ref().map_or(0.0, |p| p.x.0);
            let dy = bar.motion_offset.as_ref().map_or(0.0, |p| p.y.0);
            let x = bar.pos.x as f64 + dx;
            let y = bar.pos.y as f64 + dy;
            let radius = bar.rendered_stroke_width() / 2.0
                + sketch_deviation(bar.height as f64, sketch, bar.animated);
            x + bar.width as f64 + radius > caption.x - pad
                && x - radius < caption.x + shape.label_width as f64 + pad
                && y + bar.height as f64 + radius > caption.y - pad
                && y - radius < caption.y + shape.label_height as f64 + pad
        })
}

pub(super) fn label_masks_stroke(
    c: &TargetConnection,
    paint_visible: impl Fn(&str) -> bool,
) -> bool {
    c.sequence_role != "message"
        || !c.language.is_empty()
        || paint_visible(&c.get_font_color())
        || paint_visible(c.fill_str())
}

pub(super) fn lifeline_label_gaps(
    shapes: &[TargetShape],
    connections: &[TargetConnection],
    sketch: bool,
    paint_visible: impl Fn(&str) -> bool,
) -> Vec<Vec<LabelGap>> {
    struct Segment {
        edge: usize,
        x: f64,
        top: f64,
        bottom: f64,
        radius: f64,
    }
    let mut segments = Vec::new();
    let mut max_radius = 0.0_f64;
    for (edge, connection) in connections.iter().enumerate() {
        if connection.sequence_role != "lifeline"
            || connection.opacity.0 <= 0.0
            || connection.rendered_stroke_width() <= 0.0
            || !paint_visible(&connection.stroke)
        {
            continue;
        }
        let route = connection.route_points();
        let [a, b] = route.as_slice() else { continue };
        if a.x != b.x {
            continue;
        }
        let radius = connection.rendered_stroke_width() / 2.0
            + sketch_deviation((a.y - b.y).abs(), sketch, connection.animated);
        max_radius = max_radius.max(radius);
        segments.push(Segment {
            edge,
            x: a.x,
            top: a.y.min(b.y),
            bottom: a.y.max(b.y),
            radius,
        });
    }
    if segments.is_empty() {
        return Vec::new();
    }
    segments.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.top.total_cmp(&b.top)));
    let mut gaps = vec![Vec::new(); connections.len()];
    let mut add = |tl: Point,
                   width: i64,
                   height: i64,
                   opacity: f64,
                   clip: Option<&TargetMotionBox>| {
        if width <= 0 || height <= 0 {
            return;
        }
        let (mut left, mut top) = (tl.x - 2.0, tl.y - 2.0);
        let (mut right, mut bottom) = (tl.x + width as f64 + 2.0, tl.y + height as f64 + 2.0);
        if let Some(clip) = clip {
            left = left.max(clip.x as f64);
            top = top.max(clip.y as f64);
            right = right.min(clip.x as f64 + clip.width as f64);
            bottom = bottom.min(clip.y as f64 + clip.height as f64);
            if left >= right || top >= bottom {
                return;
            }
        }
        let start = segments.partition_point(|s| s.x < left - max_radius);
        for s in &segments[start..] {
            if s.x - max_radius >= right {
                break;
            }
            if s.bottom > top && s.top < bottom && s.x + s.radius > left && s.x - s.radius < right {
                gaps[s.edge].push(LabelGap {
                    x: left,
                    y: top,
                    width: right - left,
                    height: bottom - top,
                    opacity,
                });
            }
        }
    };
    for shape in shapes {
        if !shape.sequence_role.is_empty()
            && !shape.label.is_empty()
            && shape.opacity.0 > 0.0
            && paint_visible(&shape.get_font_color())
        {
            add(
                caption_top_left(shape),
                shape.label_width,
                shape.label_height,
                shape.opacity.0,
                shape.motion_clip.as_deref(),
            );
        }
    }
    for connection in connections
        .iter()
        .filter(|c| c.sequence_role == "message" && c.opacity.0 > 0.0)
    {
        let route = connection.route_points();
        if route.len() < 2 {
            continue;
        }
        let opacity = connection.opacity.0
            * connection
                .motion_label
                .as_ref()
                .map_or(1.0, |label| label.opacity.0);
        if opacity > 0.0
            && (!connection.label.is_empty() || connection.sequence_number > 0)
            && label_masks_stroke(connection, &paint_visible)
            && let Some(tl) = connection.try_get_label_top_left(&route)
        {
            add(
                Point::new(tl.x.round(), tl.y.round()),
                connection.label_width,
                connection.label_height,
                opacity,
                connection.motion_clip.as_deref(),
            );
        }
        for (index, text) in [&connection.src_label, &connection.dst_label]
            .into_iter()
            .enumerate()
        {
            if let Some(text) = text
                && !text.label.is_empty()
                && (text.color.is_empty() || paint_visible(&text.color))
            {
                add(
                    connection.get_arrowhead_label_position(index == 1),
                    text.label_width,
                    text.label_height,
                    connection.opacity.0,
                    connection.motion_clip.as_deref(),
                );
            }
        }
    }
    gaps
}
