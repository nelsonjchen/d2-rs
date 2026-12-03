// SPDX-License-Identifier: MPL-2.0
//! The d2target/d2target.go, class.go and sqltable.go methods and constants
//! that d2scenebuild calls (Diagram.BoundingBox, CalculateTooltipPosition,
//! calculateTooltipBounds, Connection label/icon/arrowhead positions,
//! Arrowhead.Dimensions, GetIconSize, BaseConnection, VisibilityToken,
//! ConstraintAbbr, DSL_SHAPE_TO_SHAPE_TYPE), over the d2-rs-target mirror.
//! Adapted from d2-rs-render's d2svg/target_methods.rs and tooltip.rs.
//!
//! d2target is compiled for ARM64 like the renderer: the `a + x*y` sums in
//! GetArrowheadLabelPosition and Arrowhead.Dimensions are FMADDD (as the
//! d2svg port already records).

use std::collections::HashMap;

use d2_rs_core::{LabelPosition, Size, connection_icon};
use d2_rs_target::{
    ClassField, ClassMethod, Connection, Diagram, GeoPoint, Point as TargetPoint, Shape, SqlColumn,
};

use crate::golib::geo::{self, Point, go_fmadd};
use crate::golib::label::{self, Position};
use crate::golib::shape::{self, D2Shape, Shape as _};
use crate::{Builder, target_geometry};

pub(crate) const DEFAULT_ICON_SIZE: i64 = 32;
pub(crate) const MAX_ICON_SIZE: i64 = 64;
pub(crate) const SHADOW_SIZE_X: i64 = 3;
pub(crate) const SHADOW_SIZE_Y: i64 = 5;
pub(crate) const THREE_DEE_OFFSET: i64 = 15;
pub(crate) const MULTIPLE_OFFSET: i64 = 10;
pub(crate) const INNER_BORDER_OFFSET: i64 = 5;
pub(crate) const BG_COLOR: &str = "N7";
pub(crate) const FG_COLOR: &str = "N1";
pub(crate) const MIN_ARROWHEAD_STROKE_WIDTH: f64 = 2.0;
pub(crate) const ARROWHEAD_PADDING: f64 = 2.0;
pub(crate) const CONNECTION_ICON_LABEL_GAP: i64 = 8;

// class.go / sqltable.go
pub(crate) const PREFIX_PADDING: f64 = 10.0;
pub(crate) const PREFIX_WIDTH: f64 = 20.0;
pub(crate) const NAME_PADDING: i64 = 10;
pub(crate) const TYPE_PADDING: i64 = 20;
pub(crate) const HEADER_PADDING: i64 = 10;
pub(crate) const HEADER_FONT_ADD: i64 = 4;

pub(crate) const SHAPE_RECTANGLE: &str = "rectangle";
pub(crate) const SHAPE_SQUARE: &str = "square";
pub(crate) const SHAPE_OVAL: &str = "oval";
pub(crate) const SHAPE_CIRCLE: &str = "circle";
pub(crate) const SHAPE_HEXAGON: &str = "hexagon";
pub(crate) const SHAPE_TEXT: &str = "text";
pub(crate) const SHAPE_CODE: &str = "code";
pub(crate) const SHAPE_CLASS: &str = "class";
pub(crate) const SHAPE_SQL_TABLE: &str = "sql-table";
pub(crate) const SHAPE_IMAGE: &str = "image";
pub(crate) const SHAPE_CLOUD: &str = "cloud";
pub(crate) const SHAPE_C4_PERSON: &str = "c4-person";
pub(crate) const SHAPE_SEQUENCE_DIAGRAM: &str = "sequence_diagram";
pub(crate) const SHAPE_HIERARCHY: &str = "hierarchy";

pub(crate) const NO_ARROWHEAD: &str = "none";

/// Go `int(math.Ceil(float64(n)/2.))`.
fn half_ceil(n: i64) -> i64 {
    (n as f64 / 2.0).ceil() as i64
}

pub(crate) fn geo_point(p: &GeoPoint) -> Point {
    Point::new(p.x, p.y)
}

/// Connection.Route as geo points; preflight rejects nil entries first.
pub(crate) fn route_points(c: &Connection) -> Vec<Point> {
    c.route()
        .iter()
        .map(|p| p.as_ref().map(geo_point).unwrap_or_default())
        .collect()
}

/// DSL_SHAPE_TO_SHAPE_TYPE[dsl] (a missing key reads "").
pub(crate) fn dsl_shape_to_shape_type(dsl: &str) -> &'static str {
    shape::dsl_shape_to_shape_type(dsl)
}

impl Builder<'_> {
    /// Connection.GetLabelTopLeft, using the current frame's endpoint strokes.
    pub(crate) fn connection_label_top_left(&self, c: &Connection) -> Option<Point> {
        connection_label_on_route(c, &route_points(c), |id| {
            self.id_to_shape
                .as_ref()
                .and_then(|shapes| shapes.get(id))
                .map_or(0.0, Shape::rendered_stroke_width)
        })
    }
}

/// Shape.LabelTopLeft: a sampled caption may keep an authored placement.
pub(crate) fn shape_label_top_left(s: &Shape, position: Position, b: &geo::Box) -> Point {
    if let Some(p) = &s.motion_label_top_left {
        return Point::new(p.x as f64, p.y as f64);
    }
    let motion = s
        .motion_label_box
        .map(|m| crate::target_geometry_at(s, m.x, m.y, m.width, m.height).get_inner_box());
    position.get_point_on_box(
        motion.as_ref().unwrap_or(b),
        label::PADDING,
        s.text.label_width as f64,
        s.text.label_height as f64,
    )
}

/// Shape.CanDrawOutline (d2target/board_outline.go): a plain rectangular
/// body with one visible solid contour.
pub(crate) fn can_draw_outline(s: &Shape) -> bool {
    if d2_rs_math::svg_color::parse_rgba(&s.stroke).is_some_and(|rgba| rgba[3] == 0) {
        return false;
    }
    (s.type_ == SHAPE_RECTANGLE || s.type_.is_empty())
        && s.width > 0
        && s.height > 0
        && s.opacity > 0.0
        && s.rendered_stroke_width() > 0.0
        && !s.stroke.is_empty()
        && !crate::golib::color::is_gradient(&s.stroke)
        && s.border_radius == 0
        && s.stroke_dash == 0.0
        && s.link.is_empty()
        && s.icon.is_none()
        && s.tooltip.is_empty()
        && !s.blend
        && !s.three_dee
        && !s.multiple
        && !s.double_border
        && !s.shadow
        && !s.animated
        && (s.fill_pattern.is_empty() || s.fill_pattern == "none")
        && (s.text.label.is_empty() || !Position::from_string(&s.label_position).is_border())
}

/// Shape.DrawingOutline: partial geometry for an intermediate frame.
pub(crate) fn drawing_outline(s: &Shape) -> bool {
    s.outline_progress.is_some_and(|p| p < 1.0) && can_draw_outline(s)
}

/// Shape.DrawnOutline: two equal-length strokes from the top center down the
/// sides, joined through the common origin into one open polyline.
pub(crate) fn drawn_outline(s: &Shape) -> Vec<Point> {
    let Some(progress) = s
        .outline_progress
        .filter(|&p| p > 0.0 && drawing_outline(s))
    else {
        return Vec::new();
    };
    let (x, y, w, h) = (
        s.pos.x as f64,
        s.pos.y as f64,
        s.width as f64,
        s.height as f64,
    );
    let top = Point::new(x + w / 2.0, y);
    let travel = progress * (w + h);
    let span = travel.min(w / 2.0);
    let drop = (travel - w / 2.0).max(0.0).min(h);
    let close_distance = (travel - w / 2.0 - h).max(0.0);
    let (left, right) = (top.x - span, top.x + span);
    let mut out = Vec::with_capacity(7);
    if close_distance > 0.0 {
        out.push(Point::new(left + close_distance, y + h));
    }
    if drop > 0.0 {
        out.push(Point::new(left, y + drop));
    }
    out.extend([Point::new(left, y), top, Point::new(right, y)]);
    if drop > 0.0 {
        out.push(Point::new(right, y + drop));
    }
    if close_distance > 0.0 {
        out.push(Point::new(right - close_distance, y + h));
    }
    out
}

fn connection_label_on_route(
    c: &Connection,
    route: &[Point],
    mut stroke_width: impl FnMut(&str) -> f64,
) -> Option<Point> {
    if let Some(p) = &c.motion_label {
        return Some(Point::new(p.x as f64, p.y as f64));
    }
    let position = Position::from_string(&c.label_position);
    let stroke = c.rendered_stroke_width();
    if let Some(animation) = &c.icon_animation
        && let Some(position) = match position {
            Position::OutsideTopLeft => Some(LabelPosition::OutsideTopLeft),
            Position::OutsideTopCenter => Some(LabelPosition::OutsideTopCenter),
            Position::OutsideTopRight => Some(LabelPosition::OutsideTopRight),
            Position::OutsideBottomLeft => Some(LabelPosition::OutsideBottomLeft),
            Position::OutsideBottomCenter => Some(LabelPosition::OutsideBottomCenter),
            Position::OutsideBottomRight => Some(LabelPosition::OutsideBottomRight),
            Position::UnlockedTop => Some(LabelPosition::UnlockedTop),
            Position::UnlockedBottom => Some(LabelPosition::UnlockedBottom),
            _ => None,
        }
    {
        let footprint = connection_icon::ConnectionIcon {
            url: c.icon.as_ref().map(|_| ""),
            shape: Some(&c.icon_shape),
            animation: Some(connection_icon::ConnectionIconAnimation {
                rate: animation.rate,
                duration_ms: animation.duration_ms,
            }),
        }
        .moving_footprint();
        let insets = if route.len() > 2 && !c.text.label.is_empty() {
            connection_icon::endpoint_insets(
                stroke,
                stroke_width(&c.src),
                stroke_width(&c.dst),
                c.src_arrow != NO_ARROWHEAD,
                c.dst_arrow != NO_ARROWHEAD,
            )
        } else {
            [0.0; 2]
        };
        let route: Vec<_> = route
            .iter()
            .map(|p| d2_rs_core::Point { x: p.x, y: p.y })
            .collect();
        return connection_icon::label_top_left(
            &route,
            position,
            stroke,
            c.label_percentage,
            Size {
                width: c.text.label_width as f64,
                height: c.text.label_height as f64,
            },
            footprint,
            c.border_radius,
            c.is_curve,
            insets,
        )
        .map(|p| Point::new(p.x, p.y));
    }
    position
        .try_get_point_on_route(
            route,
            stroke,
            c.label_percentage,
            c.text.label_width as f64,
            c.text.label_height as f64,
        )
        .map(|(p, _)| p)
}

/// Connection.GetIconPosition.
pub(crate) fn connection_icon_position(c: &Connection) -> Option<Point> {
    if !c.has_static_icon() {
        return None;
    }
    connection_icon_on_route(c, &route_points(c))
}

fn connection_icon_on_route(c: &Connection, route: &[Point]) -> Option<Point> {
    if !c.has_static_icon() {
        return None;
    }
    let size = c.icon_size() as f64;
    if !c.text.label.is_empty() {
        if let Some(tl) = connection_label_on_route(c, route, |_| 0.0) {
            return Some(Point::new(
                tl.x - CONNECTION_ICON_LABEL_GAP as f64 - size,
                tl.y + c.text.label_height as f64 / 2.0 - size / 2.0,
            ));
        }
    }
    Position::from_string(&c.icon_position)
        .try_get_point_on_route(route, c.rendered_stroke_width(), -1.0, size, size)
        .map(|(p, _)| p)
}

/// Connection.GetArrowheadLabelPosition. Go dereferences the label pointer and
/// route unconditionally; callers guarantee both.
pub(crate) fn connection_arrowhead_label_position(c: &Connection, is_dst: bool) -> Point {
    let text = if is_dst {
        c.dst_label.as_ref()
    } else {
        c.src_label.as_ref()
    }
    .expect("arrowhead label");
    let (width, height) = (text.label_width as f64, text.label_height as f64);
    let route = route_points(c);
    let index = if is_dst { route.len() - 2 } else { 0 };
    let (start, end) = (route[index], route[index + 1]);
    let (normal_x, normal_y) = geo::get_unit_normal_vector(end.x, end.y, start.x, start.y);
    // ARM64: the second product is fused into the sum.
    let shift = go_fmadd(
        normal_y.abs(),
        width / 2.0 + label::PADDING,
        normal_x.abs() * (height / 2.0 + label::PADDING),
    );
    let length = geo::route_length(&route);
    let position = if is_dst {
        let mut position = 1.0;
        if length > 0.0 {
            position -= shift / length;
        }
        position
    } else if length > 0.0 {
        shift / length
    } else {
        0.0
    };
    let stroke_width = c.rendered_stroke_width();
    let (mut label_tl, _) =
        Position::UnlockedTop.get_point_on_route(&route, stroke_width, position, width, height);
    let mut arrow_size = 0.0;
    if is_dst && c.dst_arrow != NO_ARROWHEAD {
        arrow_size = arrowhead_dimensions(&c.dst_arrow, stroke_width).1;
    } else if c.src_arrow != NO_ARROWHEAD {
        arrow_size = arrowhead_dimensions(&c.src_arrow, stroke_width).1;
    }
    if arrow_size > 0.0 {
        let offset = (arrow_size / 2.0 + ARROWHEAD_PADDING) - stroke_width / 2.0 - label::PADDING;
        if offset > 0.0 {
            label_tl.x = go_fmadd(normal_x, offset, label_tl.x);
            label_tl.y = go_fmadd(normal_y, offset, label_tl.y);
        }
    }
    label_tl
}

/// Arrowhead.Dimensions.
pub(crate) fn arrowhead_dimensions(arrowhead: &str, stroke_width: f64) -> (f64, f64) {
    let (base_width, base_height, width_multiplier, height_multiplier) = match arrowhead {
        "arrow" => (4.0, 4.0, 4.0, 4.0),
        "triangle" => (4.0, 4.0, 3.0, 4.0),
        "unfilled-triangle" => (7.0, 7.0, 3.0, 4.0),
        "line" => (0.0, 0.0, 5.0, 8.0),
        "filled-diamond" => (11.0, 7.0, 5.5, 3.5),
        "diamond" => (11.0, 9.0, 5.5, 4.5),
        "cross" => (7.0, 7.0, 5.0, 5.0),
        "filled-circle" | "circle" => (8.0, 8.0, 5.0, 5.0),
        "filled-box" | "box" => (6.0, 6.0, 5.0, 5.0),
        "cf-one" | "cf-many" | "cf-one-required" | "cf-many-required" => (9.0, 9.0, 4.5, 4.5),
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    let clipped = geo::go_max(MIN_ARROWHEAD_STROKE_WIDTH, stroke_width);
    (
        go_fmadd(clipped, width_multiplier, base_width),
        go_fmadd(clipped, height_multiplier, base_height),
    )
}

/// d2target.GetIconSize.
fn get_icon_size(b: &geo::Box, icon_position: Position) -> i64 {
    let min_dimension = geo::go_min(b.width, b.height) as i64;
    if min_dimension <= 0 {
        return 0;
    }
    let half_min_dimension = (0.5 * min_dimension as f64).ceil() as i64;
    let mut size = if icon_position == Position::InsideMiddleCenter {
        half_min_dimension
    } else {
        min_dimension.min(DEFAULT_ICON_SIZE.max(half_min_dimension))
    };
    size = size.min(MAX_ICON_SIZE);
    if !icon_position.is_outside() {
        let padding = label::PADDING as i64;
        size = size.min(
            ((b.width as i64) - 2 * padding)
                .max(0)
                .min(((b.height as i64) - 2 * padding).max(0)),
        );
    }
    size
}

/// Shape.IconBounds for ordinary shapes.
pub(crate) fn shape_icon_bounds(geometry: &D2Shape, position: Position) -> geo::Box {
    let bounds = if position.is_outside() {
        geometry.get_box()
    } else {
        geometry.get_inner_box()
    };
    icon_on_box(&bounds, position)
}

pub(crate) fn icon_on_box(bounds: &geo::Box, position: Position) -> geo::Box {
    let size = get_icon_size(bounds, position) as f64;
    let top_left = position.get_point_on_box(bounds, label::PADDING, size, size);
    geo::Box::new(top_left, size, size)
}

/// d2target.CalculateTooltipPosition.
pub(crate) fn calculate_tooltip_position(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    tooltip_width: i64,
    tooltip_height: i64,
    position: &str,
) -> (f64, f64) {
    let padding = 10.0;
    let (tw, th) = (tooltip_width as f64, tooltip_height as f64);
    match position {
        "top-left" => (x, y - th - padding),
        "top-center" => (x + width / 2. - tw / 2., y - th - padding),
        "top-right" => (x + width - tw, y - th - padding),
        "center-left" => (x - tw - padding, y + height / 2. - th / 2.),
        "center-right" => (x + width + padding, y + height / 2. - th / 2.),
        "bottom-left" => (x, y + height + padding),
        "bottom-center" => (x + width / 2. - tw / 2., y + height + padding),
        "bottom-right" => (x + width - tw, y + height + padding),
        _ => (x + width / 2. - tw / 2., y - th - padding),
    }
}

/// d2target.calculateTooltipBounds (textmeasure.MeasureMarkdown is
/// LayoutMarkdown's content size).
fn calculate_tooltip_bounds(
    s: &Shape,
    font_family: Option<&str>,
    mono_font_family: Option<&str>,
) -> (i64, i64, i64, i64) {
    if s.tooltip.is_empty() || s.tooltip_position.is_empty() {
        return (0, 0, 0, 0);
    }
    let fallback = || ((s.tooltip.len() as i64 * 8 + 20).min(200), 30);
    let (width, height) = match crate::markdown::measure_markdown(
        &s.tooltip,
        font_family,
        mono_font_family,
        &s.text.font_family,
        16,
    ) {
        Ok((w, h)) => (w + 20, h + 20),
        Err(_) => fallback(),
    };
    let (x, y) = calculate_tooltip_position(
        s.pos.x as f64,
        s.pos.y as f64,
        s.width as f64,
        s.height as f64,
        width,
        height,
        &s.tooltip_position,
    );
    (
        x.floor() as i64,
        y.floor() as i64,
        x.ceil() as i64 + width,
        y.ceil() as i64 + height,
    )
}

/// Shape.OuterLabelBox, including the painted extent of stacked shapes.
pub(crate) fn outer_label_box(s: &Shape, mut bounds: geo::Box) -> geo::Box {
    let (dx, dy) = if s.three_dee {
        let dy = if s.type_ == SHAPE_HEXAGON {
            THREE_DEE_OFFSET / 2
        } else {
            THREE_DEE_OFFSET
        };
        (THREE_DEE_OFFSET, dy)
    } else if s.multiple {
        (MULTIPLE_OFFSET, MULTIPLE_OFFSET)
    } else {
        return bounds;
    };
    bounds.top_left.y -= dy as f64;
    bounds.width += dx as f64;
    bounds.height += dy as f64;
    bounds
}

/// Diagram.BoundingBox.
pub(crate) fn bounding_box(diagram: &Diagram) -> (TargetPoint, TargetPoint) {
    let shapes = diagram.shapes();
    if shapes.is_empty() {
        return (TargetPoint::default(), TargetPoint::default());
    }
    let (mut left, mut top) = (i64::from(i32::MAX), i64::from(i32::MAX));
    let (mut right, mut bottom) = (i64::from(i32::MIN), i64::from(i32::MIN));
    for s in shapes {
        let stroke = d2_rs_target::stroke_width_extent(s.stroke_width, s.stroke_width_offset);
        let half = half_ceil(stroke);
        let (mut x1, mut y1) = (s.pos.x - half, s.pos.y - half);
        let (mut x2, mut y2) = (s.pos.x + s.width + half, s.pos.y + s.height + half);
        if s.type_ == SHAPE_C4_PERSON {
            let head_radius = (s.width as f64 * 0.22) as i64;
            let head_center_y = (s.height as f64 * 0.18) as i64;
            let head_top = s.pos.y + head_center_y - head_radius;
            y1 = y1.min(head_top - stroke);
        }
        if !s.tooltip.is_empty() || !s.link.is_empty() {
            if !s.tooltip_position.is_empty() {
                let (min_x, min_y, max_x, max_y) = calculate_tooltip_bounds(
                    s,
                    diagram.font_family.as_deref(),
                    diagram.mono_font_family.as_deref(),
                );
                x1 = x1.min(min_x);
                y1 = y1.min(min_y);
                x2 = x2.max(max_x);
                y2 = y2.max(max_y);
            } else {
                y1 = y1.min(s.pos.y - stroke - 16);
                x2 = x2.max(s.pos.x + stroke + s.width + 16);
            }
        }
        if s.shadow {
            y2 = y2.max(s.pos.y + s.height + half + SHADOW_SIZE_Y);
            x2 = x2.max(s.pos.x + s.width + half + SHADOW_SIZE_X);
        }
        if s.three_dee {
            let offset_y = if s.type_ == SHAPE_HEXAGON {
                THREE_DEE_OFFSET / 2
            } else {
                THREE_DEE_OFFSET
            };
            y1 = y1.min(s.pos.y - offset_y - stroke);
            x2 = x2.max(s.pos.x + THREE_DEE_OFFSET + s.width + stroke);
        }
        if s.multiple {
            y1 = y1.min(s.pos.y - MULTIPLE_OFFSET - stroke);
            x2 = x2.max(s.pos.x + MULTIPLE_OFFSET + s.width + stroke);
        }
        let icon_position = Position::from_string(&s.icon_position);
        if s.icon.is_some()
            && s.type_ != SHAPE_IMAGE
            && (icon_position.is_outside() || icon_position.is_border())
        {
            let icon = shape_icon_bounds(&target_geometry(s), icon_position);
            x1 = x1.min(icon.top_left.x.floor() as i64);
            y1 = y1.min(icon.top_left.y.floor() as i64);
            x2 = x2.max((icon.top_left.x + icon.width).ceil() as i64);
            y2 = y2.max((icon.top_left.y + icon.height).ceil() as i64);
        }
        if !s.text.label.is_empty() {
            let position = Position::from_string(&s.label_position);
            let is_border = position.is_border();
            let mut bounds = geo::Box::new(
                Point::new(s.pos.x as f64, s.pos.y as f64),
                s.width as f64,
                s.height as f64,
            );
            if position.is_outside() || is_border {
                bounds = outer_label_box(s, bounds);
            }
            let tl = position.get_point_on_box(
                &bounds,
                label::PADDING,
                s.text.label_width as f64,
                s.text.label_height as f64,
            );
            let (mut left, mut top) = (tl.x as i64, tl.y as i64);
            let (mut right, mut bottom) = (left + s.text.label_width, top + s.text.label_height);
            if is_border {
                (left, top) = (tl.x.floor() as i64, tl.y.floor() as i64);
                right = (tl.x + s.text.label_width as f64).ceil() as i64;
                bottom = (tl.y + s.text.label_height as f64).ceil() as i64;
            }
            x1 = x1.min(left);
            y1 = y1.min(top);
            x2 = x2.max(right);
            y2 = y2.max(bottom);
        }
        if let Some(offset) = s.motion_offset {
            x1 += offset.x.floor() as i64;
            y1 += offset.y.floor() as i64;
            x2 += offset.x.ceil() as i64;
            y2 += offset.y.ceil() as i64;
        }
        left = left.min(x1);
        top = top.min(y1);
        right = right.max(x2);
        bottom = bottom.max(y2);
    }
    let (mut x1, mut y1, mut x2, mut y2) = (left, top, right, bottom);
    let mut stroke_widths = None;
    let mut stroke_width = |id: &str| {
        stroke_widths
            .get_or_insert_with(|| {
                shapes
                    .iter()
                    .map(|s| (s.id.as_str(), s.rendered_stroke_width()))
                    .collect::<HashMap<_, _>>()
            })
            .get(id)
            .copied()
            .unwrap_or(0.0)
    };
    for c in diagram.connections() {
        let half = half_ceil(d2_rs_target::stroke_width_extent(
            c.stroke_width,
            c.stroke_width_offset,
        ));
        let half = if c.icon_animation.is_some() {
            half.max(c.icon_size() / 2)
        } else {
            half
        };
        let route = route_points(c);
        for point in &route {
            x1 = x1.min(point.x.floor() as i64 - half);
            y1 = y1.min(point.y.floor() as i64 - half);
            x2 = x2.max(point.x.ceil() as i64 + half);
            y2 = y2.max(point.y.ceil() as i64 + half);
        }
        if !c.text.label.is_empty() {
            // Go dereferences the nil point for a non-edge position (a panic);
            // preflight rejects those positions first.
            let tl = connection_label_on_route(c, &route, &mut stroke_width).unwrap_or_default();
            x1 = x1.min(tl.x as i64);
            y1 = y1.min(tl.y as i64);
            x2 = x2.max(tl.x as i64 + c.text.label_width);
            y2 = y2.max(tl.y as i64 + c.text.label_height);
        }
        if let Some(icon) = connection_icon_on_route(c, &route) {
            x1 = x1.min(icon.x.floor() as i64);
            y1 = y1.min(icon.y.floor() as i64);
            x2 = x2.max(icon.x.ceil() as i64 + c.icon_size());
            y2 = y2.max(icon.y.ceil() as i64 + c.icon_size());
        }
        for (is_dst, text) in [(false, &c.src_label), (true, &c.dst_label)] {
            if let Some(text) = text.as_ref().filter(|text| !text.label.is_empty()) {
                let tl = connection_arrowhead_label_position(c, is_dst);
                x1 = x1.min(tl.x as i64);
                y1 = y1.min(tl.y as i64);
                x2 = x2.max(tl.x as i64 + text.label_width);
                y2 = y2.max(tl.y as i64 + text.label_height);
            }
        }
    }
    (TargetPoint { x: x1, y: y1 }, TargetPoint { x: x2, y: y2 })
}

/// d2target.BaseConnection.
pub(crate) fn base_connection() -> Connection {
    let mut c = Connection {
        src_arrow: NO_ARROWHEAD.into(),
        dst_arrow: NO_ARROWHEAD.into(),
        route: Some(Vec::new()),
        opacity: 1.0,
        stroke_width: 2,
        border_radius: 10.0,
        ..Default::default()
    };
    c.text.italic = true;
    c.text.font_family = "DEFAULT".into();
    c
}

/// Connection.GetFontColor.
pub(crate) fn connection_font_color(c: &Connection) -> String {
    if !c.text.color.is_empty() {
        return c.text.color.clone();
    }
    "N1".into()
}

fn visibility_token(visibility: &str) -> &'static str {
    match visibility {
        "protected" => "#",
        "private" => "-",
        _ => "+",
    }
}

/// ClassField.VisibilityToken.
pub(crate) fn field_visibility_token(field: &ClassField) -> &'static str {
    visibility_token(&field.visibility)
}

/// ClassMethod.VisibilityToken.
pub(crate) fn method_visibility_token(method: &ClassMethod) -> &'static str {
    visibility_token(&method.visibility)
}

/// SQLColumn.ConstraintAbbr.
pub(crate) fn constraint_abbr(column: &SqlColumn) -> String {
    column
        .constraint
        .iter()
        .flatten()
        .map(|constraint| match constraint.as_str() {
            "primary_key" | "primary-key" => "PK",
            "foreign_key" | "foreign-key" => "FK",
            "unique" => "UNQ",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// d2target.SQLPrimaryKeyLayout.
#[derive(Default)]
pub(crate) struct SqlPrimaryKeyLayout {
    first: i64,
    count: i64,
    label_width: i64,
    ordinals: std::collections::HashMap<i64, i64>,
}

/// d2target.SQLTable.PrimaryKeyLayout: a shared constraint cell when the key
/// follows the row order and those rows have no constraints of their own.
pub(crate) fn primary_key_layout(s: &Shape) -> SqlPrimaryKeyLayout {
    let keys = s.primary_key.as_deref().unwrap_or_default();
    if keys.len() < 2 {
        return SqlPrimaryKeyLayout::default();
    }
    let columns = s.columns.as_deref().unwrap_or_default();
    let first = keys[0];
    let mut shared = true;
    for (ordinal, &row) in keys.iter().enumerate() {
        if row < 0 || row as usize >= columns.len() {
            return SqlPrimaryKeyLayout::default();
        }
        let constraints = columns[row as usize]
            .constraint
            .as_deref()
            .map_or(0, <[_]>::len);
        if row != first + ordinal as i64 || constraints != 0 {
            shared = false;
        }
    }
    if shared {
        return SqlPrimaryKeyLayout {
            first,
            count: keys.len() as i64,
            label_width: s.primary_key_label_width,
            ordinals: Default::default(),
        };
    }
    SqlPrimaryKeyLayout {
        ordinals: keys
            .iter()
            .enumerate()
            .map(|(ordinal, &row)| (row, ordinal as i64 + 1))
            .collect(),
        ..Default::default()
    }
}

impl SqlPrimaryKeyLayout {
    /// The constraint text and the number of consecutive rows its cell spans.
    pub(crate) fn constraint(&self, index: i64, text: &str) -> (String, i64) {
        if self.count != 0 && index >= self.first && index < self.first + self.count {
            if index == self.first {
                return ("PK".into(), self.count);
            }
            return (String::new(), 0);
        }
        if let Some(&ordinal) = self.ordinals.get(&index).filter(|&&o| o != 0) {
            let mut key = format!("PK\u{00B7}{ordinal}");
            if !text.is_empty() {
                key.push_str(", ");
                key.push_str(text);
            }
            return (key, 1);
        }
        (text.to_owned(), 1)
    }

    /// DividerInset shortens only dividers inside the shared constraint cell.
    pub(crate) fn divider_inset(&self, index: i64, font_size: i64) -> f64 {
        if index < self.first || index >= self.first + self.count - 1 {
            return 0.0;
        }
        let width = if self.label_width == 0 {
            2 * font_size
        } else {
            self.label_width
        };
        20.0 + width as f64
    }
}
