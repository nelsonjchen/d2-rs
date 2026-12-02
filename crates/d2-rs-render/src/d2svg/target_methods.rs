// SPDX-License-Identifier: MPL-2.0
// Port of the d2target/d2target.go methods d2svg renders with: BoundingBox,
// GetCorpus, label/icon positions, CSSStyle, GetFontColor, Arrowhead
// Dimensions, GetIconSize and the exported constants.

use super::geo::{self, Point};
use super::label::{self, Position};
use super::shape::{self, Shape as _};
use super::svgpath::get_stroke_dash_attributes;
use super::svgtext::format_float;
use crate::target::{TargetConnection, TargetDiagram, TargetShape};
use std::borrow::Cow;
use std::collections::HashMap;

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

/// StrokeWidthExtent rounds a validated fractional stroke outward for integer bounds.
pub(super) fn stroke_width_extent(width: i64, offset: f64) -> i64 {
    width + i64::from(offset > 0.0)
}

fn half_ceil(n: i64) -> i64 {
    n / 2 + n % 2
}

impl TargetShape {
    /// Shape.CanDrawOutline: a plain rectangular body with one visible solid
    /// contour.
    pub(crate) fn can_draw_outline(&self) -> bool {
        matches!(self.shape_type.as_str(), "rectangle" | "")
            && self.width > 0
            && self.height > 0
            && self.opacity.0 > 0.0
            && self.rendered_stroke_width() > 0.0
            && !self.stroke.is_empty()
            && !super::color::is_gradient(&self.stroke)
            && !d2_rs_math::svg_color::parse_rgba(&self.stroke).is_some_and(|rgba| rgba[3] == 0)
            && self.border_radius == 0
            && self.stroke_dash.0 == 0.0
            && self.link.is_empty()
            && self.icon.is_none()
            && self.tooltip.is_empty()
            && !self.blend
            && !self.three_dee
            && !self.multiple
            && !self.double_border
            && !self.shadow
            && !self.animated
            && matches!(self.fill_pattern_str(), "" | "none")
            && (self.label.is_empty()
                || !Position::from_string(self.label_position_str()).is_border())
    }

    pub(crate) fn drawing_outline(&self) -> Option<f64> {
        let progress = self.outline_progress?.0;
        (progress < 1.0 && self.can_draw_outline()).then_some(progress)
    }

    pub(crate) fn sql_row_height(&self) -> f64 {
        let height = self
            .row_reveal
            .map_or(self.height, |reveal| reveal.full_height);
        height as f64 / (1 + self.columns.as_deref().unwrap_or_default().len()) as f64
    }

    /// Shape.PrimaryKeyLayout. A shared constraint cell when the key follows
    /// row order and those cells have no individual constraints; otherwise
    /// ordinals identify row membership and key order.
    pub(crate) fn primary_key_layout(&self) -> SqlPrimaryKeyLayout {
        let keys = self.primary_key.as_ref();
        if keys.len() < 2 {
            return SqlPrimaryKeyLayout::default();
        }
        let columns = self.columns.as_deref().unwrap_or_default();
        let first = keys[0];
        let mut shared = true;
        for (ordinal, &row) in keys.iter().enumerate() {
            if row < 0 || row as usize >= columns.len() {
                return SqlPrimaryKeyLayout::default();
            }
            let constraints = columns[row as usize]
                .constraint
                .as_deref()
                .map(<[_]>::len)
                .unwrap_or(0);
            if row != first + ordinal as i64 || constraints != 0 {
                shared = false;
            }
        }
        if shared {
            return SqlPrimaryKeyLayout {
                first,
                count: keys.len() as i64,
                label_width: self.primary_key_label_width,
                ordinals: HashMap::new(),
            };
        }
        let mut ordinals = HashMap::with_capacity(keys.len());
        for (ordinal, &row) in keys.iter().enumerate() {
            ordinals.insert(row, ordinal as i64 + 1);
        }
        SqlPrimaryKeyLayout {
            ordinals,
            ..SqlPrimaryKeyLayout::default()
        }
    }

    pub(crate) fn rendered_stroke_width(&self) -> f64 {
        self.stroke_width as f64 + self.stroke_width_offset.0
    }

    /// Shape.LabelTopLeft also covers captions held at their authored placement.
    pub(crate) fn label_top_left(&self, position: Position, bounds: &geo::Box) -> Point {
        if let Some(p) = &self.motion_label_top_left {
            return Point::new(p.x as f64, p.y as f64);
        }
        let motion_bounds = self.motion_label_box.as_ref().map(|b| {
            let mut shape = shape::new_d2_shape(
                shape::dsl_shape_to_shape_type(&self.shape_type),
                geo::Box::new(
                    Point::new(b.x as f64, b.y as f64),
                    b.width as f64,
                    b.height as f64,
                ),
            );
            if self.shape_type == "cloud"
                && let Some(ratio) = self.content_aspect_ratio
            {
                shape.set_inner_box_aspect_ratio(ratio.0);
            }
            shape.get_inner_box()
        });
        position.get_point_on_box(
            motion_bounds.as_ref().unwrap_or(bounds),
            label::PADDING,
            self.label_width as f64,
            self.label_height as f64,
        )
    }

    /// Shape.CSSStyle.
    pub(crate) fn css_style(&self) -> String {
        let stroke_width = self.rendered_stroke_width();
        let mut out = format!("stroke-width:{};", format_float(stroke_width));
        if self.stroke_dash.0 != 0.0 {
            let (dash, gap) = get_stroke_dash_attributes(stroke_width, self.stroke_dash.0);
            out += &format!(
                "stroke-dasharray:{},{};",
                format_float(dash),
                format_float(gap)
            );
        }
        out
    }

    /// Shape.GetFontColor.
    pub(crate) fn get_font_color(&self) -> String {
        if self.shape_type == "class" || self.shape_type == "sql-table" {
            if !super::color::is_theme_color(&self.color) {
                return self.color.clone();
            }
            return self.stroke.clone();
        }
        if !self.color.is_empty() {
            return self.color.clone();
        }
        "N1".to_owned()
    }

    pub(crate) fn label_position_str(&self) -> &str {
        self.label_position.as_deref().unwrap_or("")
    }

    pub(crate) fn tooltip_position_str(&self) -> &str {
        self.tooltip_position.as_deref().unwrap_or("")
    }

    pub(crate) fn fill_pattern_str(&self) -> &str {
        self.fill_pattern.as_deref().unwrap_or("")
    }

    pub(crate) fn pretty_link_str(&self) -> &str {
        self.pretty_link.as_deref().unwrap_or("")
    }

    /// Shape.AppendixLinkText: every link marker must have an appendix row.
    pub(crate) fn appendix_link_text(&self) -> &str {
        if self.link.is_empty() {
            ""
        } else if !self.pretty_link_str().is_empty() {
            self.pretty_link_str()
        } else {
            &self.link
        }
    }

    pub(crate) fn top_left(&self) -> Point {
        Point::new(self.pos.x as f64, self.pos.y as f64)
    }

    /// Shape.Geometry, including the cloud's label aspect ratio.
    pub(crate) fn geometry(&self) -> Box<dyn shape::Shape> {
        let shape_type = shape::dsl_shape_to_shape_type(&self.shape_type);
        let bounds = geo::Box::new(self.top_left(), self.width as f64, self.height as f64);
        let mut geometry = shape::new_shape(shape_type, bounds);
        if shape_type == shape::CLOUD_TYPE {
            if let Some(ratio) = self.content_aspect_ratio {
                geometry.set_inner_box_aspect_ratio(ratio.0);
            }
        }
        geometry
    }

    /// Shape.IconBounds for an exterior or border icon that can extend the canvas.
    pub(crate) fn exterior_icon_bounds(&self) -> Option<geo::Box> {
        self.icon.as_ref()?;
        let position = Position::from_string(&self.icon_position);
        if self.shape_type == "image" || !(position.is_outside() || position.is_border()) {
            return None;
        }
        Some(shape_icon_bounds(self.geometry().as_ref(), position))
    }

    /// Shape.OuterLabelBox, including the painted extent of stacked shapes.
    pub(crate) fn outer_label_box(&self, mut bounds: geo::Box) -> geo::Box {
        let (dx, dy) = if self.three_dee {
            let dy = if self.shape_type == "hexagon" {
                THREE_DEE_OFFSET / 2
            } else {
                THREE_DEE_OFFSET
            };
            (THREE_DEE_OFFSET, dy)
        } else if self.multiple {
            (MULTIPLE_OFFSET, MULTIPLE_OFFSET)
        } else {
            return bounds;
        };
        bounds.top_left.y -= dy as f64;
        bounds.width += dx as f64;
        bounds.height += dy as f64;
        bounds
    }
}

impl TargetConnection {
    /// d2target.NumberedCaption for painting and font subsetting.
    pub(crate) fn numbered_caption(&self) -> Cow<'_, str> {
        if self.sequence_number <= 0 {
            Cow::Borrowed(&self.label)
        } else if self.label.is_empty() {
            Cow::Owned(self.sequence_number.to_string())
        } else {
            Cow::Owned(format!("{}. {}", self.sequence_number, self.label))
        }
    }

    pub(crate) fn rendered_stroke_width(&self) -> f64 {
        self.stroke_width as f64 + self.stroke_width_offset.0
    }

    /// Connection.CSSStyle.
    pub(crate) fn css_style(&self) -> String {
        let stroke_width = self.rendered_stroke_width();
        let mut out = format!("stroke-width:{};", format_float(stroke_width));
        let mut stroke_dash = self.stroke_dash.0;
        if stroke_dash == 0.0 && self.animated {
            stroke_dash = 5.0;
        }
        if stroke_dash != 0.0 {
            let (dash, gap) = get_stroke_dash_attributes(stroke_width, stroke_dash);
            out += &format!(
                "stroke-dasharray:{},{};",
                format_float(dash),
                format_float(gap)
            );
            if self.motion_dash_offset.0 != 0.0 {
                out += &format!(
                    "stroke-dashoffset:{};",
                    format_float(self.motion_dash_offset.0)
                );
            }
            if self.animated {
                let direction = if self.src_arrow != "none" && self.dst_arrow == "none" {
                    10.0
                } else {
                    -10.0
                };
                out += &format!(
                    "stroke-dashoffset:{};animation: dashdraw {}s linear infinite;",
                    format_float(direction * (dash + gap)),
                    format_float(gap * 0.5),
                );
            }
        }
        out
    }

    /// Connection.GetFontColor.
    pub(crate) fn get_font_color(&self) -> String {
        if !self.color.is_empty() {
            return self.color.clone();
        }
        "N1".to_owned()
    }

    pub(crate) fn route_points(&self) -> Vec<Point> {
        self.route
            .iter()
            .flatten()
            .map(|point| match point {
                Some(point) => Point::new(point.x.0, point.y.0),
                // Go dereferences nil route points, panicking; renderers
                // reject such targets before painting.
                None => Point::new(0.0, 0.0),
            })
            .collect()
    }

    pub(crate) fn fill_str(&self) -> &str {
        self.fill.as_deref().unwrap_or("")
    }

    /// Connection.GetLabelTopLeft.
    pub(crate) fn get_label_top_left(&self) -> Point {
        self.try_get_label_top_left(&self.route_points())
            .unwrap_or_default()
    }

    pub(crate) fn try_get_label_top_left(&self, route: &[Point]) -> Option<Point> {
        self.label_top_left_with_widths(route, |_| 0.0)
    }

    pub(super) fn label_top_left_with_widths(
        &self,
        route: &[Point],
        stroke_width: impl FnMut(&str) -> f64,
    ) -> Option<Point> {
        use d2_rs_core::{LabelPosition, Size, connection_icon};

        if let Some(caption) = &self.motion_label {
            return Some(Point::new(caption.x as f64, caption.y as f64));
        }
        let position = Position::from_string(&self.label_position);
        if let Some(animation) = &self.icon_animation
            && !position.is_on_edge()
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
                url: self.icon.as_ref().map(|icon| icon.path.as_str()),
                shape: Some(&self.icon_shape),
                animation: Some(connection_icon::ConnectionIconAnimation {
                    rate: animation.rate.map(|rate| rate.0),
                    duration_ms: animation.duration_ms,
                }),
            }
            .moving_footprint();
            let stroke = self.rendered_stroke_width();
            let mut stroke_width = stroke_width;
            let insets = if route.len() > 2 {
                connection_icon::endpoint_insets(
                    stroke,
                    stroke_width(&self.src),
                    stroke_width(&self.dst),
                    self.src_arrow != "none",
                    self.dst_arrow != "none",
                )
            } else {
                [0.0; 2]
            };
            let route: Vec<_> = route
                .iter()
                .map(|pt| d2_rs_core::Point { x: pt.x, y: pt.y })
                .collect();
            return connection_icon::label_top_left(
                &route,
                position,
                stroke,
                self.label_percentage.0,
                Size {
                    width: self.label_width as f64,
                    height: self.label_height as f64,
                },
                footprint,
                self.border_radius.0,
                self.is_curve,
                insets,
            )
            .map(|pt| Point::new(pt.x, pt.y));
        }
        position
            .try_get_point_on_route(
                route,
                self.rendered_stroke_width(),
                self.label_percentage.0,
                self.label_width as f64,
                self.label_height as f64,
            )
            .map(|(point, _)| point)
    }

    /// Connection.GetIconPosition.
    pub(crate) fn get_icon_position(&self) -> Option<Point> {
        if !self.has_static_icon() {
            return None;
        }
        self.icon_position_on_route(&self.route_points())
    }

    /// Connection.HasStaticIcon. A moving icon is not a static placement.
    pub(crate) fn has_static_icon(&self) -> bool {
        self.icon_animation.is_none() && (self.icon.is_some() || !self.icon_shape.is_empty())
    }

    /// Connection.IconSize via iconFootprint.
    pub(crate) fn icon_size(&self) -> i64 {
        if self.icon.is_some() {
            return DEFAULT_ICON_SIZE;
        }
        match self.icon_shape.as_str() {
            "triangle" | "diamond" => 16,
            "square" | "circle" => 10,
            _ if self.icon_animation.is_some() => 10,
            _ => DEFAULT_ICON_SIZE,
        }
    }

    fn icon_position_on_route(&self, route: &[Point]) -> Option<Point> {
        if !self.has_static_icon() {
            return None;
        }
        let size = self.icon_size() as f64;
        if !self.label.is_empty() {
            if let Some(tl) = self.try_get_label_top_left(route) {
                return Some(Point::new(
                    tl.x - CONNECTION_ICON_LABEL_GAP as f64 - size,
                    tl.y + self.label_height as f64 / 2.0 - size / 2.0,
                ));
            }
        }
        Position::from_string(self.icon_position.as_deref().unwrap_or(""))
            .try_get_point_on_route(route, self.rendered_stroke_width(), -1.0, size, size)
            .map(|(point, _)| point)
    }

    /// Connection.GetArrowheadLabelPosition.
    pub(crate) fn get_arrowhead_label_position(&self, is_dst: bool) -> Point {
        let text = if is_dst {
            &self.dst_label
        } else {
            &self.src_label
        };
        let text = text.as_ref().expect("arrowhead label");
        let (width, height) = (text.label_width as f64, text.label_height as f64);
        let route = self.route_points();
        let index = if is_dst { route.len() - 2 } else { 0 };
        let (start, end) = (route[index], route[index + 1]);
        let (normal_x, normal_y) = geo::get_unit_normal_vector(end.x, end.y, start.x, start.y);
        // Go ARM64 fuses the second product into the sum.
        let shift = normal_y.abs().mul_add(
            width / 2.0 + label::PADDING,
            normal_x.abs() * (height / 2.0 + label::PADDING),
        );
        let length = geo::route_length(&route);
        let position = if is_dst {
            if length > 0.0 {
                1.0 - shift / length
            } else {
                1.0
            }
        } else if length > 0.0 {
            shift / length
        } else {
            0.0
        };
        let stroke_width = self.rendered_stroke_width();
        let (mut label_tl, _) =
            Position::UnlockedTop.get_point_on_route(&route, stroke_width, position, width, height);
        let mut arrow_size = 0.0;
        if is_dst && self.dst_arrow != "none" {
            arrow_size = arrowhead_dimensions(&self.dst_arrow, stroke_width).1;
        } else if self.src_arrow != "none" {
            arrow_size = arrowhead_dimensions(&self.src_arrow, stroke_width).1;
        }
        if arrow_size > 0.0 {
            let offset =
                (arrow_size / 2.0 + ARROWHEAD_PADDING) - stroke_width / 2.0 - label::PADDING;
            if offset > 0.0 {
                label_tl.x = normal_x.mul_add(offset, label_tl.x);
                label_tl.y = normal_y.mul_add(offset, label_tl.y);
            }
        }
        label_tl
    }
}

/// Arrowhead.Dimensions (the base + width*multiplier sums fuse on ARM64).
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
    let clipped = MIN_ARROWHEAD_STROKE_WIDTH.max(stroke_width);
    (
        clipped.mul_add(width_multiplier, base_width),
        clipped.mul_add(height_multiplier, base_height),
    )
}

/// d2target.GetIconSize.
pub(crate) fn get_icon_size(b: &geo::Box, icon_position: Position) -> i64 {
    let min_dimension = b.width.min(b.height) as i64;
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

/// Shape.IconBounds, shared by SVG painting and viewport bounds.
pub(crate) fn shape_icon_bounds(outline: &dyn shape::Shape, position: Position) -> geo::Box {
    let b = if position.is_outside() {
        outline.get_box()
    } else {
        outline.get_inner_box()
    };
    let size = get_icon_size(&b, position) as f64;
    let top_left = position.get_point_on_box(&b, label::PADDING, size, size);
    geo::Box::new(top_left, size, size)
}

impl TargetDiagram {
    pub(crate) fn shapes_slice(&self) -> &[TargetShape] {
        self.shapes.as_deref().unwrap_or(&[])
    }

    pub(crate) fn connections_slice(&self) -> &[TargetConnection] {
        self.connections.as_deref().unwrap_or(&[])
    }

    /// Diagram.HashID.
    pub(crate) fn hash_id(&self, salt: Option<&str>) -> Result<String, String> {
        let bytes = self.hash_input().map_err(|error| error.to_string())?;
        Ok(crate::target_hash_id_from_input(&bytes, salt))
    }

    /// Diagram.BoundingBox.
    pub(crate) fn go_bounding_box(&self) -> Result<((i64, i64), (i64, i64)), String> {
        let ((mut x1, mut y1), (mut x2, mut y2)) = self.ink_bounds()?;
        super::annotation::union_caption_bounds(
            self,
            ((x1, y1), (x2, y2)),
            &mut x1,
            &mut y1,
            &mut x2,
            &mut y2,
        );
        if let Some(canvas) = &self.canvas {
            x1 = x1.min(canvas.x);
            y1 = y1.min(canvas.y);
            x2 = x2.max(canvas.x.wrapping_add(canvas.width));
            y2 = y2.max(canvas.y.wrapping_add(canvas.height));
        }
        Ok(((x1, y1), (x2, y2)))
    }

    /// Diagram.InkBoundingBox. The caption sits under this box.
    pub(crate) fn ink_bounds(&self) -> Result<((i64, i64), (i64, i64)), String> {
        let shapes = self.shapes_slice();
        if shapes.is_empty() {
            return Ok(((0, 0), (0, 0)));
        }
        let (mut min_x, mut min_y) = (i64::from(i32::MAX), i64::from(i32::MAX));
        let (mut max_x, mut max_y) = (i64::from(i32::MIN), i64::from(i32::MIN));
        for s in shapes {
            let stroke = stroke_width_extent(s.stroke_width, s.stroke_width_offset.0);
            let half = half_ceil(stroke);
            let (mut x1, mut y1) = (s.pos.x - half, s.pos.y - half);
            let (mut x2, mut y2) = (s.pos.x + s.width + half, s.pos.y + s.height + half);
            if s.shape_type == "c4-person" {
                let head_radius = (s.width as f64 * 0.22) as i64;
                let head_center_y = (s.height as f64 * 0.18) as i64;
                let head_top = s.pos.y + head_center_y - head_radius;
                y1 = y1.min(head_top - stroke);
            }
            if !s.tooltip.is_empty() || !s.link.is_empty() {
                if !s.tooltip_position_str().is_empty() {
                    let (min_x, min_y, max_x, max_y) = super::tooltip::calculate_bounds(
                        s,
                        self.font_family.as_deref(),
                        self.mono_font_family.as_deref(),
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
                let offset_y = if s.shape_type == "hexagon" {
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
            if let Some(icon) = s.exterior_icon_bounds() {
                x1 = x1.min(icon.top_left.x.floor() as i64);
                y1 = y1.min(icon.top_left.y.floor() as i64);
                x2 = x2.max((icon.top_left.x + icon.width).ceil() as i64);
                y2 = y2.max((icon.top_left.y + icon.height).ceil() as i64);
            }
            if !s.label.is_empty() {
                let position = Position::from_string(s.label_position_str());
                let mut bounds = geo::Box::new(s.top_left(), s.width as f64, s.height as f64);
                if position.is_outside() || position.is_border() {
                    bounds = s.outer_label_box(bounds);
                }
                let tl = s.label_top_left(position, &bounds);
                let (mut left, mut top) = (tl.x as i64, tl.y as i64);
                let (mut right, mut bottom) = (left + s.label_width, top + s.label_height);
                if position.is_border() {
                    (left, top) = (tl.x.floor() as i64, tl.y.floor() as i64);
                    right = (tl.x + s.label_width as f64).ceil() as i64;
                    bottom = (tl.y + s.label_height as f64).ceil() as i64;
                }
                x1 = x1.min(left);
                y1 = y1.min(top);
                x2 = x2.max(right);
                y2 = y2.max(bottom);
            }
            if let Some(offset) = &s.motion_offset {
                x1 += offset.x.0.floor() as i64;
                y1 += offset.y.0.floor() as i64;
                x2 += offset.x.0.ceil() as i64;
                y2 += offset.y.0.ceil() as i64;
            }
            min_x = min_x.min(x1);
            min_y = min_y.min(y1);
            max_x = max_x.max(x2);
            max_y = max_y.max(y2);
        }
        let (mut x1, mut y1, mut x2, mut y2) = (min_x, min_y, max_x, max_y);
        let mut endpoint_widths = None;
        for c in self.connections_slice() {
            let half = half_ceil(stroke_width_extent(c.stroke_width, c.stroke_width_offset.0));
            // Reserve the full icon footprint along the route so the viewport
            // remains constant as the clock advances.
            let half = if c.icon_animation.is_some() {
                half.max(c.icon_size() / 2)
            } else {
                half
            };
            let route = c.route_points();
            for point in &route {
                x1 = x1.min(point.x.floor() as i64 - half);
                y1 = y1.min(point.y.floor() as i64 - half);
                x2 = x2.max(point.x.ceil() as i64 + half);
                y2 = y2.max(point.y.ceil() as i64 + half);
            }
            if !c.label.is_empty() {
                let tl = c
                    .label_top_left_with_widths(&route, |id| {
                        let widths = endpoint_widths.get_or_insert_with(|| {
                            shapes
                                .iter()
                                .map(|shape| (shape.id.as_str(), shape.rendered_stroke_width()))
                                .collect::<HashMap<_, _>>()
                        });
                        widths.get(id).copied().unwrap_or_default()
                    })
                    .unwrap_or_default();
                x1 = x1.min(tl.x as i64);
                y1 = y1.min(tl.y as i64);
                x2 = x2.max(tl.x as i64 + c.label_width);
                y2 = y2.max(tl.y as i64 + c.label_height);
            }
            if let Some(icon) = c.icon_position_on_route(&route) {
                let size = c.icon_size();
                x1 = x1.min(icon.x.floor() as i64);
                y1 = y1.min(icon.y.floor() as i64);
                x2 = x2.max(icon.x.ceil() as i64 + size);
                y2 = y2.max(icon.y.ceil() as i64 + size);
            }
            for (is_dst, text) in [(false, &c.src_label), (true, &c.dst_label)] {
                if let Some(text) = text.as_ref().filter(|text| !text.label.is_empty()) {
                    let tl = c.get_arrowhead_label_position(is_dst);
                    x1 = x1.min(tl.x as i64);
                    y1 = y1.min(tl.y as i64);
                    x2 = x2.max(tl.x as i64 + text.label_width);
                    y2 = y2.max(tl.y as i64 + text.label_height);
                }
            }
        }
        super::annotation::union_mark_bounds(self, &mut x1, &mut y1, &mut x2, &mut y2);
        Ok(((x1, y1), (x2, y2)))
    }

    fn child_boards(&self) -> impl Iterator<Item = &TargetDiagram> {
        self.layers
            .iter()
            .flatten()
            .chain(self.scenarios.iter().flatten())
            .chain(self.steps.iter().flatten())
            .flatten()
    }

    /// Diagram.NestedBoundingBox.
    pub(crate) fn nested_go_bounding_box(&self) -> Result<((i64, i64), (i64, i64)), String> {
        let ((mut x1, mut y1), (mut x2, mut y2)) = self.go_bounding_box()?;
        for child in self.child_boards().chain(self.tween_samples()) {
            let ((cx1, cy1), (cx2, cy2)) = child.nested_go_bounding_box()?;
            x1 = x1.min(cx1);
            y1 = y1.min(cy1);
            x2 = x2.max(cx2);
            y2 = y2.max(cy2);
        }
        Ok(((x1, y1), (x2, y2)))
    }

    /// Diagram.GetNestedCorpus.
    pub(crate) fn get_nested_corpus(&self) -> Result<String, String> {
        let mut corpus = self.get_corpus()?;
        for child in self.child_boards().chain(self.tween_samples()) {
            corpus += &child.get_nested_corpus()?;
        }
        Ok(corpus)
    }

    /// Diagram.GetCorpus.
    pub(crate) fn get_corpus(&self) -> Result<String, String> {
        let mut corpus = String::new();
        let mut appendix_count = 0;
        if let Some(annotation) = &self.root.annotation {
            corpus += &annotation.label;
        }
        if let Some(annotation) = &self.root.leaving_annotation {
            corpus += &annotation.label;
        }
        for s in self.shapes_slice() {
            corpus += &s.label;
            if let Some(annotation) = &s.annotation {
                corpus += &annotation.label;
            }
            if let Some(annotation) = &s.leaving_annotation {
                corpus += &annotation.label;
            }
            if !s.tooltip.is_empty() {
                corpus += &s.tooltip;
                appendix_count += 1;
                corpus += &appendix_count.to_string();
            }
            if !s.link.is_empty() {
                corpus += &s.link;
                appendix_count += 1;
                corpus += &appendix_count.to_string();
            }
            corpus += s.pretty_link_str();
            if s.shape_type == "class" {
                for field in s.fields.iter().flatten() {
                    corpus += &field.name;
                    corpus += &field.type_text;
                    corpus += super::classtable::visibility_token(&field.visibility);
                }
                for method in s.methods.iter().flatten() {
                    corpus += &method.name;
                    corpus += &method.return_type;
                    corpus += super::classtable::visibility_token(&method.visibility);
                }
            }
            if s.shape_type == "sql-table" {
                let key_layout = s.primary_key_layout();
                for (index, column) in s.columns.iter().flatten().enumerate() {
                    let (constraint, _) = key_layout
                        .constraint(index as i64, &super::classtable::constraint_abbr(column));
                    corpus += &column.name.label;
                    corpus += &column.type_text.label;
                    corpus += &constraint;
                    corpus += &constraint;
                }
            }
        }
        for c in self.connections_slice() {
            corpus += &c.numbered_caption();
            if let Some(annotation) = &c.annotation {
                corpus += &annotation.label;
            }
            if let Some(annotation) = &c.leaving_annotation {
                corpus += &annotation.label;
            }
            if let Some(text) = &c.src_label {
                corpus += &text.label;
            }
            if let Some(text) = &c.dst_label {
                corpus += &text.label;
            }
        }
        if let Some(legend) = &self.legend {
            corpus += if legend.label.is_empty() {
                "Legend"
            } else {
                &legend.label
            };
            for s in legend.shapes.iter().flatten() {
                corpus += &s.label;
            }
            for c in legend.connections.iter().flatten() {
                corpus += &c.numbered_caption();
            }
        }
        Ok(corpus)
    }
}

/// sqltable.go SQLPrimaryKeyLayout. Shared cells span consecutive rows;
/// ordinals identify every other composite key.
#[derive(Clone, Debug, Default)]
pub(crate) struct SqlPrimaryKeyLayout {
    first: i64,
    count: i64,
    label_width: i64,
    ordinals: HashMap<i64, i64>,
}

impl SqlPrimaryKeyLayout {
    /// Constraint text and the number of consecutive rows its cell occupies.
    /// The empty portion of a shared cell is zero rows.
    pub(crate) fn constraint(&self, index: i64, text: &str) -> (String, i64) {
        if self.count != 0 && index >= self.first && index < self.first + self.count {
            if index == self.first {
                return ("PK".into(), self.count);
            }
            return (String::new(), 0);
        }
        if let Some(&ordinal) = self.ordinals.get(&index).filter(|ordinal| **ordinal != 0) {
            let mut key = format!("PK\u{00B7}{ordinal}");
            if !text.is_empty() {
                key.push_str(", ");
                key.push_str(text);
            }
            return (key, 1);
        }
        (text.to_owned(), 1)
    }

    /// DividerInset shortens only the dividers inside the shared constraint cell.
    pub(crate) fn divider_inset(&self, index: i64, font_size: i64) -> f64 {
        if index < self.first || index >= self.first + self.count - 1 {
            return 0.0;
        }
        let width = if self.label_width == 0 {
            // A target constructed directly can omit the measured width.
            2 * font_size
        } else {
            self.label_width
        };
        i64_to_pad(width)
    }
}

fn i64_to_pad(width: i64) -> f64 {
    20.0 + width as f64
}
#[cfg(test)]
mod tests {
    use crate::target::TargetShape;

    fn shape(value: serde_json::Value) -> TargetShape {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn primary_key_layout_matches_v0_10_1() {
        // d2target/sqltable.go PrimaryKeyLayout, Constraint, DividerInset.
        let shared = shape(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "columns": [{}, {}, {}],
        }));
        let layout = shared.primary_key_layout();
        assert_eq!(layout.constraint(0, "FK"), ("PK".into(), 2));
        assert_eq!(layout.constraint(1, "FK"), (String::new(), 0));
        assert_eq!(layout.constraint(2, "FK"), ("FK".into(), 1));
        assert_eq!(layout.divider_inset(0, 16), 52.0);
        assert_eq!(layout.divider_inset(0, 0), 20.0);
        assert_eq!(layout.divider_inset(1, 16), 0.0);

        let labeled = shape(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "primaryKeyLabelWidth": 24,
            "columns": [{}, {}],
        }));
        assert_eq!(labeled.primary_key_layout().divider_inset(0, 16), 44.0);

        let ordinal = shape(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 2],
            "columns": [{}, {}, {}],
        }));
        let layout = ordinal.primary_key_layout();
        assert_eq!(layout.constraint(0, ""), ("PK\u{00B7}1".into(), 1));
        assert_eq!(layout.constraint(1, ""), (String::new(), 1));
        assert_eq!(layout.constraint(2, ""), ("PK\u{00B7}2".into(), 1));

        let blocked = shape(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "columns": [{"constraint": ["foreign_key"]}, {}],
        }));
        assert_eq!(
            blocked.primary_key_layout().constraint(0, "FK"),
            ("PK\u{00B7}1, FK".into(), 1)
        );
    }
}
