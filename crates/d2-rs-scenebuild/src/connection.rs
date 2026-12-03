// SPDX-License-Identifier: MPL-2.0
//! connection.go: routes, animated dash tracks and their split, arrowheads.
//! ARM64 contraction sites (fma-sites-foundations.txt connection.go:276–614):
//! the real (inexact-product) ones are the split interpolation (281/282),
//! refX for target arrows (441) and diamonds (539/541) and the crow's-foot
//! offset (601); the others multiply by powers of two.

use d2_rs_render::connection::{
    ConnectionPath, IconMotionPath, MAX_MOVING_ICONS, PathCommand as RouteCommand,
    Point as RoutePoint, flatten_icon_motion_path,
};
use d2_rs_render::playback_icons::{IconSchedule, Schedules};
use d2_rs_scene::{
    AnimationProperty, Easing, EasingKind, Ellipse, Keyframe, LineCap, LineJoin, Mask, Matrix,
    Node, Paint, PaintUnits, Path, PathCommand, PathCommandKind, Point, Primitive, Stroke, Track,
};
use d2_rs_target::{Connection, Diagram, Shape};

use crate::golib::geo::{self, go_fmadd, go_fmsub, gomath};
use crate::golib::svgpath;
use crate::shape_effects::{number_value, transform_value};
use crate::target_ext::*;
use crate::util::*;
use crate::{Builder, validate_dash};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Provenance {
    Line,
    Cubic,
    SmoothCubic,
}

struct Segment {
    kind: Provenance,
    start: Point,
    command: PathCommand,
}

impl Builder<'_> {
    pub(crate) fn build_connection(
        &mut self,
        c: &Connection,
        crossing_mask: Option<Mask>,
        shared_commands: Option<&[d2_rs_render::png_strokes::PlanCommand]>,
        icon_schedules: Option<&Schedules<'_>>,
    ) -> Result<Node> {
        let resolved = crate::color::connection_with_gradient_angles(c);
        let c = resolved.as_ref();
        let stroke_paint = self.paint(&c.stroke, &format!("connection {} stroke", q(&c.id)))?;
        let mut stroke_dash = c.stroke_dash;
        if c.animated && stroke_dash == 0.0 {
            // Preserve Connection.CSSStyle's implicit animated dash pattern.
            stroke_dash = 5.0;
        }
        let mut stroke = self.stroke(
            &c.stroke,
            c.rendered_stroke_width(),
            stroke_dash,
            LineCap::ROUND,
            LineJoin::ROUND,
            &format!("connection {} stroke", q(&c.id)),
        )?;
        let geometry = connection_geometry(c, self.id_to_shape.as_ref());
        let split_directions =
            c.animated && (c.src_arrow == NO_ARROWHEAD) == (c.dst_arrow == NO_ARROWHEAD);
        let (mut path, segments, start, end) = connection_path(&geometry, split_directions);
        if let Some(stroke) = stroke.as_mut() {
            // A backward trace keeps the phase of its existing dashes.
            stroke.dash_offset = c.motion_dash_offset;
        }
        let mut forward_track = None;
        let mut reverse_track = None;
        if let Some(stroke) = stroke.as_mut().filter(|_| c.animated) {
            let (base_offset, duration) = animated_connection_timing(c)
                .map_err(|e| Error(format!("scene: connection {} animation: {e}", q(&c.id))))?;
            stroke.dash_offset = base_offset;
            forward_track = Some(animated_connection_track(base_offset, duration, false));
            reverse_track = Some(animated_connection_track(base_offset, duration, true));
        }
        path.stroke = stroke;
        if self.options.sketch && !c.animated {
            path = self.sketch_connection_path(c, path)?;
        }

        let mut group = node(c.id.clone(), None);
        group.classes = c.classes.clone().filter(|v| !v.is_empty());
        group.opacity = c.opacity;
        let mut group_children = Vec::new();
        if let Some(top_left) = connection_icon_position(c) {
            let radius = c.icon_size() as f64 / 2.0;
            let center = Point::new(top_left.x + radius, top_left.y + radius);
            group_children.push(self.connection_icon(
                c,
                format!("{}:icon", c.id),
                center,
                stroke_paint.clone(),
            )?);
        }
        let mut src_arrow_node = None;
        let mut dst_arrow_node = None;
        if c.src_arrow != NO_ARROWHEAD {
            src_arrow_node = Some(self.arrowhead(
                c,
                &c.src_arrow,
                false,
                start,
                route_point(c, 0).vector_to(&route_point(c, 1)),
                stroke_paint.clone(),
            )?);
        }
        if c.dst_arrow != NO_ARROWHEAD {
            let last = c.route().len() - 1;
            dst_arrow_node = Some(self.arrowhead(
                c,
                &c.dst_arrow,
                true,
                end,
                route_point(c, last - 1).vector_to(&route_point(c, last)),
                stroke_paint.clone(),
            )?);
        }

        let mut geometry_children = Vec::new();
        if split_directions {
            let (reverse_path, forward_path) = split_animated_connection_path(&path, &segments)
                .map_err(|e| {
                    Error(format!(
                        "scene: connection {} animation split: {e}",
                        q(&c.id)
                    ))
                })?;
            geometry_children.push(animated_connection_path_node(
                format!("{}:path:reverse", c.id),
                reverse_path,
                reverse_track,
                crossing_mask.clone(),
            ));
            geometry_children.extend(src_arrow_node);
            geometry_children.push(animated_connection_path_node(
                format!("{}:path:forward", c.id),
                forward_path,
                forward_track,
                crossing_mask,
            ));
            geometry_children.extend(dst_arrow_node);
        } else {
            // A shared shaft's geometry replaces the path at its paint position.
            // Other members keep their own arrowheads and metadata.
            if let Some(commands) = shared_commands {
                path.commands = commands
                    .iter()
                    .map(|cmd| match cmd.kind {
                        b'M' => PathCommand::move_to(cmd.end.0, cmd.end.1),
                        b'L' => PathCommand::line_to(cmd.end.0, cmd.end.1),
                        _ => PathCommand::cubic_to(
                            cmd.control1.0,
                            cmd.control1.1,
                            cmd.control2.0,
                            cmd.control2.1,
                            cmd.end.0,
                            cmd.end.1,
                        ),
                    })
                    .collect();
            }
            if !path.commands.is_empty() {
                geometry_children.push(animated_connection_path_node(
                    format!("{}:path", c.id),
                    path,
                    forward_track,
                    crossing_mask,
                ));
            }
            geometry_children.extend(src_arrow_node);
            geometry_children.extend(dst_arrow_node);
        }
        if matches!(
            stroke_paint,
            Some(Paint::LinearGradient(_) | Paint::RadialGradient(_))
        ) {
            let transform = connection_gradient_transform(c, &route_points(c));
            for node in &mut geometry_children {
                apply_connection_gradient(node, transform)
                    .map_err(|e| Error(format!("scene: connection {} gradient: {e}", q(&c.id))))?;
            }
        }
        let schedule = icon_schedules.and_then(|schedules| schedules.get(c.id.as_str()));
        if c.icon_animation.is_some() && (icon_schedules.is_none() || schedule.is_some()) {
            self.add_moving_connection_icons(
                c,
                &geometry,
                stroke_paint,
                &mut geometry_children,
                schedule,
            )?;
        }
        match &self.connection_mask {
            Some(mask) if shared_commands.is_none() => {
                let mut geometry = node(format!("{}:geometry", c.id), None);
                geometry.mask = Some(mask.clone());
                geometry.children = opt_vec(geometry_children);
                group_children.push(geometry);
            }
            _ => group_children.extend(geometry_children),
        }
        group_children.extend(self.build_connection_labels(c)?);
        append_children(&mut group, group_children);
        Ok(group)
    }

    /// d2scenebuild.addMovingConnectionIcons.
    fn add_moving_connection_icons(
        &mut self,
        c: &Connection,
        centerline: &ConnectionPath<'_, impl Fn(usize) -> RoutePoint>,
        fill: Option<Paint>,
        children: &mut Vec<Node>,
        schedule: Option<&IconSchedule>,
    ) -> Result<()> {
        let animation = c.icon_animation.as_ref().expect("moving connection icon");
        let path = flatten_icon_motion_path(centerline);
        if path.length() <= 0.0 {
            return Ok(());
        }
        let mut add = |i: usize, shared: &[Track], delay, phase, show_at| -> Result<()> {
            let mut icon = self.connection_icon(
                c,
                format!("{}:icon:{i}", c.id),
                Point::default(),
                fill.clone(),
            )?;
            icon.animations = Some(
                shared
                    .iter()
                    .map(|track| Track {
                        delay,
                        phase,
                        ..track.clone()
                    })
                    .collect(),
            );
            if show_at > 0 {
                // A delayed track would otherwise hold a visible icon at its source.
                let mut gate = Node::new(None);
                gate.animations = Some(vec![icon_opacity_track(show_at, false, 0.0, 1.0, 1.0)]);
                gate.children = Some(vec![icon]);
                icon = gate;
            }
            children.push(icon);
            Ok(())
        };
        let (travel, period, first, window, start, carried) = if let Some(s) = schedule {
            let start = s.start_ms.saturating_mul(1_000_000);
            let mut finish = Vec::new();
            let mut transit = 0.0;
            for (i, trip) in s.carried.iter().enumerate() {
                if trip.transit != transit {
                    transit = trip.transit;
                    finish = icon_tracks(&path, transit, transit, false);
                }
                let duration = finish[0].duration;
                let phase = ((trip.progress * duration as f64).round() as i64).min(duration - 1);
                add(i, &finish, start, phase, 0)?;
            }
            (
                s.transit,
                s.period,
                s.first,
                s.duration_ms as f64 / 1000.0,
                start,
                s.carried.len(),
            )
        } else {
            let travel = path.transit_duration(animation.duration_ms);
            let period = IconMotionPath::launch_period(travel, animation.rate);
            (travel, period, 0.0, f64::INFINITY, 0, 0)
        };
        if !period.is_finite() || period <= 0.0 || first >= window {
            return Ok(());
        }
        let slots = MAX_MOVING_ICONS.min((travel / period).ceil().max(1.0) as usize);
        let loop_seconds = period * slots as f64;
        let max_seconds =
            (i64::MAX / 1_000_000_000) as f64 + (i64::MAX % 1_000_000_000) as f64 / 1e9;
        let tracks = icon_tracks(&path, travel, loop_seconds, loop_seconds < max_seconds);
        for i in 0..slots {
            let offset = i as f64 * period;
            if schedule.is_some() {
                let departure = first + offset;
                if departure >= window {
                    break;
                }
                let delay = start.saturating_add((departure * 1e9).round() as i64);
                add(carried + i, &tracks, delay, 0, delay)?;
            } else {
                let phase = ((offset * 1e9).round() as i64).min(tracks[0].duration - 1);
                add(i, &tracks, 0, phase, 0)?;
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn arrowhead(
        &mut self,
        c: &Connection,
        arrowhead: &str,
        target: bool,
        endpoint: Point,
        tangent: geo::Vector,
        stroke_paint: Option<Paint>,
    ) -> Result<Node> {
        if tangent.length() == 0.0 {
            return err(format!(
                "scene: connection {} has zero-length arrowhead tangent",
                q(&c.id)
            ));
        }
        if self.options.sketch {
            return self.sketch_arrowhead(c, arrowhead, target, endpoint, tangent);
        }
        let stroke_width = c.rendered_stroke_width();
        let (width, height) = arrowhead_dimensions(arrowhead, stroke_width);
        let mut ref_x = 1.5 * stroke_width;
        if target {
            // ARM64 connection.go:441: FMSUBD.
            ref_x = go_fmsub(1.5, stroke_width, width);
        }
        let background = self.paint(
            BG_COLOR,
            &format!("connection {} arrowhead background", q(&c.id)),
        )?;
        let endpoint_name = if target { "dst" } else { "src" };
        let arrow_id = format!("{}:{endpoint_name}-arrowhead", c.id);
        let polygon = |points: &[Point]| {
            let mut commands = vec![PathCommand::move_to(points[0].x, points[0].y)];
            for p in &points[1..] {
                commands.push(PathCommand::line_to(p.x, p.y));
            }
            commands.push(PathCommand::close());
            Path {
                commands,
                fill: stroke_paint.clone(),
                ..Default::default()
            }
        };
        let polyline = |points: &[Point]| {
            let mut commands = vec![PathCommand::move_to(points[0].x, points[0].y)];
            for p in &points[1..] {
                commands.push(PathCommand::line_to(p.x, p.y));
            }
            Path {
                commands,
                ..Default::default()
            }
        };
        let outline_stroke = || Stroke {
            paint: stroke_paint.clone(),
            width: stroke_width,
            cap: LineCap::BUTT,
            join: LineJoin::MITER,
            miter_limit: 4.0,
            ..Default::default()
        };
        let round_stroke = || Stroke {
            paint: stroke_paint.clone(),
            width: stroke_width,
            join: LineJoin::ROUND,
            ..Default::default()
        };
        let child = |suffix: &str, primitive: Primitive, transform: Matrix| {
            let mut n = node(format!("{arrow_id}:{suffix}"), Some(primitive));
            n.transform = transform;
            n
        };
        let p = Point::new;
        let mut primitive = None;
        let mut children = Vec::new();
        match arrowhead {
            "arrow" => {
                primitive = Some(Primitive::Path(if target {
                    polygon(&[
                        p(0.0, 0.0),
                        p(width, height / 2.0),
                        p(0.0, height),
                        p(width / 4.0, height / 2.0),
                    ])
                } else {
                    polygon(&[
                        p(0.0, height / 2.0),
                        p(width, 0.0),
                        p(width * 0.75, height / 2.0),
                        p(width, height),
                    ])
                }));
            }
            "triangle" => {
                primitive = Some(Primitive::Path(if target {
                    polygon(&[p(0.0, 0.0), p(width, height / 2.0), p(0.0, height)])
                } else {
                    polygon(&[p(width, 0.0), p(0.0, height / 2.0), p(width, height)])
                }));
            }
            "unfilled-triangle" => {
                let inset = stroke_width / 2.0;
                let mut path = if target {
                    polygon(&[
                        p(inset, inset),
                        p(width - inset, height / 2.0),
                        p(inset, height - inset),
                    ])
                } else {
                    polygon(&[
                        p(width - inset, inset),
                        p(inset, height / 2.0),
                        p(width - inset, height - inset),
                    ])
                };
                path.fill = background.clone();
                path.stroke = Some(round_stroke());
                primitive = Some(Primitive::Path(path));
            }
            "line" => {
                let inset = stroke_width / 2.0;
                let points = if target {
                    [
                        p(inset, inset),
                        p(width - inset, height / 2.0),
                        p(inset, height - inset),
                    ]
                } else {
                    [
                        p(width - inset, inset),
                        p(inset, height / 2.0),
                        p(width - inset, height - inset),
                    ]
                };
                let mut path = polyline(&points);
                path.stroke = Some(outline_stroke());
                primitive = Some(Primitive::Path(path));
            }
            "filled-diamond" => {
                primitive = Some(Primitive::Path(polygon(&[
                    p(0.0, height / 2.0),
                    p(width / 2.0, 0.0),
                    p(width, height / 2.0),
                    p(width / 2.0, height),
                ])));
            }
            "diamond" => {
                let mut path = if target {
                    polygon(&[
                        p(0.0, height / 2.0),
                        p(width / 2.0, height / 8.0),
                        p(width, height / 2.0),
                        p(width / 2.0, height * 0.9),
                    ])
                } else {
                    polygon(&[
                        p(width / 8.0, height / 2.0),
                        p(width * 0.6, height / 8.0),
                        p(width * 1.1, height / 2.0),
                        p(width * 0.6, height * 7.0 / 8.0),
                    ])
                };
                path.fill = background.clone();
                path.stroke = Some(round_stroke());
                // ARM64 connection.go:539/541.
                ref_x = if target {
                    go_fmsub(0.6, stroke_width, width)
                } else {
                    go_fmadd(0.6, stroke_width, width / 8.0)
                };
                primitive = Some(Primitive::Path(path));
            }
            "filled-circle" | "circle" => {
                let radius = width / 2.0;
                let center_x = if target {
                    radius + stroke_width / 2.0
                } else {
                    radius - stroke_width / 2.0
                };
                let mut ellipse = Ellipse {
                    center: p(center_x, radius),
                    radius_x: radius - stroke_width / 2.0,
                    radius_y: radius - stroke_width / 2.0,
                    fill: stroke_paint.clone(),
                    stroke: None,
                };
                if arrowhead == "circle" {
                    ellipse.radius_x = radius - stroke_width;
                    ellipse.radius_y = radius - stroke_width;
                    ellipse.fill = background.clone();
                    ellipse.stroke = Some(round_stroke());
                }
                primitive = Some(Primitive::Ellipse(ellipse));
            }
            "cross" => {
                let inset = stroke_width / 8.0;
                let mut cross = polygon(&[
                    p(0.0, height / 2.0 + inset),
                    p(width / 2.0 - inset, height / 2.0 + inset),
                    p(width / 2.0 - inset, height),
                    p(width / 2.0 + inset, height),
                    p(width / 2.0 + inset, height / 2.0 + inset),
                    p(width, height / 2.0 + inset),
                    p(width, height / 2.0 - inset),
                    p(width / 2.0 + inset, height / 2.0 - inset),
                    p(width / 2.0 + inset, 0.0),
                    p(width / 2.0 - inset, 0.0),
                    p(width / 2.0 - inset, height / 2.0 - inset),
                    p(0.0, height / 2.0 - inset),
                ]);
                cross.fill = background.clone();
                cross.stroke = Some(outline_stroke());
                let origin = p(width / 2.0, height / 2.0);
                let rotated_origin = Matrix::rotate(std::f64::consts::PI / 4.0).point(origin);
                let cross_transform = Matrix::translate(
                    -rotated_origin.x + width / 2.0,
                    -rotated_origin.y + height / 2.0,
                )
                .mul(Matrix::rotate(std::f64::consts::PI / 4.0));
                children.push(child("cross", Primitive::Path(cross), cross_transform));
                let stem_end_x = if target { width } else { 0.0 };
                let mut stem =
                    polyline(&[p(width / 2.0, height / 2.0), p(stem_end_x, height / 2.0)]);
                stem.fill = background.clone();
                stem.stroke = Some(outline_stroke());
                children.push(child("stem", Primitive::Path(stem), Matrix::identity()));
            }
            "filled-box" | "box" => {
                let inset = if arrowhead == "box" {
                    stroke_width / 2.0
                } else {
                    0.0
                };
                let mut path = polygon(&[
                    p(inset, inset),
                    p(inset, height - inset),
                    p(width - inset, height - inset),
                    p(width - inset, inset),
                ]);
                if arrowhead == "box" {
                    path.fill = background.clone();
                    path.stroke = Some(Stroke {
                        paint: stroke_paint.clone(),
                        width: stroke_width,
                        join: LineJoin::MITER,
                        miter_limit: 4.0,
                        ..Default::default()
                    });
                }
                primitive = Some(Primitive::Path(path));
            }
            "cf-one" | "cf-many" | "cf-one-required" | "cf-many-required" => {
                // ARM64 connection.go:601: FMADDD.
                let offset = go_fmadd(stroke_width, 1.8, 3.0);
                let internal_transform = if target {
                    Matrix::identity()
                } else {
                    Matrix::scale(-1.0, -1.0).mul(Matrix::translate(-width, -height))
                };
                if arrowhead == "cf-one-required" || arrowhead == "cf-many-required" {
                    let mut modifier = polyline(&[p(offset, 0.0), p(offset, height)]);
                    modifier.fill = background.clone();
                    modifier.stroke = Some(outline_stroke());
                    children.push(child(
                        "modifier",
                        Primitive::Path(modifier),
                        internal_transform,
                    ));
                } else {
                    let modifier = Ellipse {
                        center: p(offset / 2.0 + 2.0, height / 2.0),
                        radius_x: offset / 2.0,
                        radius_y: offset / 2.0,
                        fill: background.clone(),
                        stroke: Some(outline_stroke()),
                    };
                    children.push(child(
                        "modifier",
                        Primitive::Ellipse(modifier),
                        internal_transform,
                    ));
                }
                let commands = if arrowhead == "cf-many" || arrowhead == "cf-many-required" {
                    vec![
                        PathCommand::move_to(width - 3.0, height / 2.0),
                        PathCommand::line_to(width + offset, height / 2.0),
                        PathCommand::move_to(offset + 3.0, height / 2.0),
                        PathCommand::line_to(width + offset, 0.0),
                        PathCommand::move_to(offset + 3.0, height / 2.0),
                        PathCommand::line_to(width + offset, height),
                    ]
                } else {
                    vec![
                        PathCommand::move_to(width - 3.0, height / 2.0),
                        PathCommand::line_to(width + offset, height / 2.0),
                        PathCommand::move_to(offset * 2.0, 0.0),
                        PathCommand::line_to(offset * 2.0, height),
                    ]
                };
                let marks = Path {
                    commands,
                    fill: background.clone(),
                    stroke: Some(outline_stroke()),
                    ..Default::default()
                };
                children.push(child("marks", Primitive::Path(marks), internal_transform));
            }
            other => {
                return Err(unsupported(
                    &format!("connection {}", q(&c.id)),
                    &format!("arrowhead {other}"),
                ));
            }
        }
        let angle = gomath::atan2(tangent.0[1], tangent.0[0]);
        let mut n = node(arrow_id, primitive);
        n.children = opt_vec(children);
        n.transform = Matrix::translate(endpoint.x, endpoint.y)
            .mul(Matrix::rotate(angle))
            .mul(Matrix::translate(-ref_x, -height / 2.0));
        Ok(n)
    }
}

/// Anchor the paint to the original route, including a cross section for
/// straight connections and their markers (d2target.Connection.GradientBounds).
fn connection_gradient_transform(c: &Connection, points: &[geo::Point]) -> Matrix {
    let width = c.rendered_stroke_width();
    let (_, src_height) = arrowhead_dimensions(&c.src_arrow, width);
    let (_, dst_height) = arrowhead_dimensions(&c.dst_arrow, width);
    let min_size = 1.0_f64.max(width).max(src_height).max(dst_height);
    let mut min = points[0];
    let mut max = points[0];
    for point in &points[1..] {
        min.x = min.x.min(point.x);
        min.y = min.y.min(point.y);
        max.x = max.x.max(point.x);
        max.y = max.y.max(point.y);
    }
    let (w, h) = (max.x - min.x, max.y - min.y);
    let (width, height) = (w.max(min_size), h.max(min_size));
    Matrix::translate(min.x - (width - w) / 2.0, min.y - (height - h) / 2.0)
        .mul(Matrix::scale(width, height))
}

/// The shaft and each marker sample the same gradient in their own coordinates.
fn apply_connection_gradient(
    node: &mut Node,
    transform: Matrix,
) -> std::result::Result<(), String> {
    let transform = node.transform.inverse()?.mul(transform);
    let apply = |paint: &mut Option<Paint>| match paint {
        Some(Paint::LinearGradient(g)) => {
            g.units = PaintUnits::USER_SPACE_ON_USE;
            g.transform = transform;
        }
        Some(Paint::RadialGradient(g)) => {
            g.units = PaintUnits::USER_SPACE_ON_USE;
            g.transform = transform;
        }
        _ => {}
    };
    let paints = match node.primitive.as_mut() {
        Some(Primitive::Path(path)) => Some((&mut path.fill, &mut path.stroke)),
        Some(Primitive::Ellipse(ellipse)) => Some((&mut ellipse.fill, &mut ellipse.stroke)),
        _ => None,
    };
    if let Some((fill, stroke)) = paints {
        apply(fill);
        if let Some(stroke) = stroke {
            apply(&mut stroke.paint);
        }
    }
    for child in node.children.iter_mut().flatten() {
        apply_connection_gradient(child, transform)?;
    }
    Ok(())
}

fn animated_connection_path_node(
    id: String,
    path: Path,
    track: Option<Track>,
    mask: Option<Mask>,
) -> Node {
    let mut n = node(id, Some(Primitive::Path(path)));
    n.mask = mask;
    if let Some(track) = track {
        n.animations = Some(vec![track]);
    }
    n
}

/// validateAnimatedConnection.
pub(crate) fn validate_animated_connection(object: &str, c: &Connection) -> Result<()> {
    let stroke_dash = if c.stroke_dash == 0.0 {
        5.0
    } else {
        c.stroke_dash
    };
    validate_dash(object, stroke_dash, c.rendered_stroke_width())?;
    if c.rendered_stroke_width() == 0.0 {
        return Ok(());
    }
    if let Err(e) = animated_connection_timing(c) {
        return Err(invalid_field(
            object,
            "strokeDash",
            Some(&fv(c.stroke_dash)),
            &e,
        ));
    }
    Ok(())
}

/// animatedConnectionTiming: the dash offset and duration in nanoseconds.
fn animated_connection_timing(c: &Connection) -> std::result::Result<(f64, i64), String> {
    let stroke_dash = if c.stroke_dash == 0.0 {
        5.0
    } else {
        c.stroke_dash
    };
    let (dash_size, gap_size) =
        svgpath::get_stroke_dash_attributes(c.rendered_stroke_width(), stroke_dash);
    let period = dash_size + gap_size;
    if !finite(period) || period < 0.0 {
        return Err("must produce a finite non-negative dash period".into());
    }
    let direction = if c.src_arrow != NO_ARROWHEAD && c.dst_arrow == NO_ARROWHEAD {
        10.0
    } else {
        -10.0
    };
    let base_offset = direction * period;
    if !finite(base_offset) {
        return Err("must produce a finite dash offset".into());
    }
    let duration_nanoseconds = gap_size * 0.5 * 1e9;
    if !finite(duration_nanoseconds)
        || duration_nanoseconds < 1.0
        || duration_nanoseconds > i64::MAX as f64
    {
        return Err(
            "must produce an animation duration within [1ns,2562047h47m16.854775807s]".into(),
        );
    }
    let duration = duration_nanoseconds as i64;
    if duration <= 0 {
        return Err("must produce a positive animation duration".into());
    }
    Ok((base_offset, duration))
}

fn icon_duration(seconds: f64) -> i64 {
    ((seconds * 1e9).round() as i64).max(1)
}

fn icon_tracks(path: &IconMotionPath, travel: f64, loop_seconds: f64, repeat: bool) -> Vec<Track> {
    let duration = icon_duration(loop_seconds);
    let seconds = (duration / 1_000_000_000) as f64 + (duration % 1_000_000_000) as f64 / 1e9;
    let active = (travel / seconds).min(1.0);
    let positions = path
        .points
        .iter()
        .zip(&path.distances)
        .map(|(point, distance)| Keyframe {
            offset: distance / path.length() * active,
            value: transform_value(Matrix::translate(point.x, point.y)),
            ..Default::default()
        })
        .collect();
    let mut tracks = vec![Track {
        property: AnimationProperty::TRANSFORM,
        duration,
        repeat,
        keyframes: Some(positions),
        ..Default::default()
    }];
    if active < 1.0 || !repeat {
        tracks.push(icon_opacity_track(duration, repeat, 1.0, 0.0, active));
    }
    tracks
}

fn icon_opacity_track(duration: i64, repeat: bool, from: f64, to: f64, end: f64) -> Track {
    Track {
        property: AnimationProperty::OPACITY,
        duration,
        repeat,
        keyframes: Some(
            vec![
                Keyframe {
                    value: number_value(from),
                    easing: Easing {
                        kind: EasingKind::STEP_END,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                Keyframe {
                    offset: end,
                    value: number_value(to),
                    ..Default::default()
                },
            ]
            .into(),
        ),
        ..Default::default()
    }
}

fn animated_connection_track(base_offset: f64, duration: i64, reverse: bool) -> Track {
    let (mut start, mut end) = (0.0, base_offset);
    if reverse {
        (start, end) = (end, start);
    }
    Track {
        property: AnimationProperty::STROKE_DASH_OFFSET,
        target_index: 0,
        delay: 0,
        duration,
        repeat: true,
        phase: 0,
        keyframes: Some(
            vec![
                Keyframe {
                    offset: 0.0,
                    value: number_value(start),
                    easing: Easing {
                        kind: EasingKind::LINEAR,
                        ..Default::default()
                    },
                },
                Keyframe {
                    offset: 1.0,
                    value: number_value(end),
                    ..Default::default()
                },
            ]
            .into(),
        ),
    }
}

fn connection_segment_endpoint(command: &PathCommand) -> std::result::Result<Point, String> {
    match command.kind {
        PathCommandKind::LINE => Ok(command.p1),
        PathCommandKind::CUBIC => Ok(command.p3),
        other => Err(format!("unsupported path command {}", other.0)),
    }
}

/// splitAnimatedConnectionPath: svg.SplitPath at 50% over typed commands.
fn split_animated_connection_path(
    path: &Path,
    segments: &[Segment],
) -> std::result::Result<(Path, Path), String> {
    if path
        .commands
        .first()
        .is_none_or(|c| c.kind != PathCommandKind::MOVE)
        || path.commands.len() != segments.len() + 1
    {
        return Err("invalid typed connection path".into());
    }
    let mut total_length = 0.0;
    let mut lengths = Vec::with_capacity(segments.len());
    for (i, segment) in segments.iter().enumerate() {
        let end = connection_segment_endpoint(&segment.command)
            .map_err(|e| format!("segment {i}: {e}"))?;
        let length = gomath::hypot(end.x - segment.start.x, end.y - segment.start.y);
        if !finite(length) {
            return Err(format!("segment {i} has non-finite chord length"));
        }
        lengths.push(length);
        total_length += length;
        if !finite(total_length) {
            return Err("cumulative chord length is non-finite".into());
        }
    }
    if total_length <= 0.0 {
        return Err("path has zero painted length".into());
    }
    let mut first = Path {
        fill_rule: path.fill_rule,
        fill: path.fill.clone(),
        stroke: path.stroke.clone(),
        commands: Vec::new(),
    };
    let mut second = first.clone();
    first.commands.push(path.commands[0]);
    let half_length = total_length * 0.5;
    let mut cumulative = 0.0;
    let mut past_half = false;
    for (i, segment) in segments.iter().enumerate() {
        let length = lengths[i];
        cumulative += length;
        if past_half {
            second.commands.push(segment.command);
            continue;
        }
        if cumulative < half_length {
            first.commands.push(segment.command);
            continue;
        }
        let end = connection_segment_endpoint(&segment.command)
            .map_err(|e| format!("segment {i}: {e}"))?;
        match segment.kind {
            Provenance::Line => {
                if length == 0.0 {
                    return Err("line split has zero chord length".into());
                }
                let t = (half_length - cumulative + length) / length;
                if !finite(t) || !(0.0..=1.0).contains(&t) {
                    return Err(format!("line split parameter {} is outside [0,1]", fv(t)));
                }
                // ARM64 connection.go:281/282: FMADDD.
                let split = Point::new(
                    go_fmadd(end.x - segment.start.x, t, segment.start.x),
                    go_fmadd(end.y - segment.start.y, t, segment.start.y),
                );
                first.commands.push(PathCommand::line_to(split.x, split.y));
                second.commands.push(PathCommand::move_to(split.x, split.y));
                second.commands.push(PathCommand::line_to(end.x, end.y));
            }
            Provenance::Cubic => {
                if segment.command.kind != PathCommandKind::CUBIC {
                    return Err("C provenance has non-cubic command".into());
                }
                let p1 = geo::Point::new(segment.start.x, segment.start.y);
                let p2 = geo::Point::new(segment.command.p1.x, segment.command.p1.y);
                let p3 = geo::Point::new(segment.command.p2.x, segment.command.p2.y);
                let p4 = geo::Point::new(end.x, end.y);
                let (_, q2, q3, q4) = svgpath::bezier_curve_segment(&p1, &p2, &p3, &p4, 0.0, 0.5);
                first
                    .commands
                    .push(PathCommand::cubic_to(q2.x, q2.y, q3.x, q3.y, q4.x, q4.y));
                let (q1, q2, q3, q4) = svgpath::bezier_curve_segment(&p1, &p2, &p3, &p4, 0.5, 1.0);
                second.commands.push(PathCommand::move_to(q1.x, q1.y));
                second
                    .commands
                    .push(PathCommand::cubic_to(q2.x, q2.y, q3.x, q3.y, q4.x, q4.y));
            }
            Provenance::SmoothCubic => {
                first.commands.push(segment.command);
                second.commands.push(PathCommand::move_to(end.x, end.y));
            }
        }
        past_half = true;
    }
    if !past_half || second.commands.is_empty() {
        return Err("path did not cross its halfway point".into());
    }
    Ok((first, second))
}

fn route_point(c: &Connection, index: usize) -> geo::Point {
    c.route()[index]
        .as_ref()
        .map_or_else(geo::Point::default, geo_point)
}

pub(crate) fn connection_geometry<'a>(
    c: &'a Connection,
    shapes: Option<&std::collections::HashMap<String, Shape>>,
) -> ConnectionPath<'a, impl Fn(usize) -> RoutePoint + use<'a>> {
    let stroke_width = |id: &str| {
        shapes
            .and_then(|m| m.get(id))
            .map_or(0.0, Shape::rendered_stroke_width)
    };
    connection_geometry_with_widths(c, stroke_width(&c.src), stroke_width(&c.dst))
}

fn connection_geometry_with_widths<'a>(
    c: &'a Connection,
    src_width: f64,
    dst_width: f64,
) -> ConnectionPath<'a, impl Fn(usize) -> RoutePoint + use<'a>> {
    ConnectionPath {
        point: move |i| {
            let p = route_point(c, i);
            RoutePoint { x: p.x, y: p.y }
        },
        len: c.route().len(),
        is_curve: c.is_curve,
        border_radius: c.border_radius,
        stroke_width: c.rendered_stroke_width(),
        src_arrow: &c.src_arrow,
        dst_arrow: &c.dst_arrow,
        src_width,
        dst_width,
        motion_tip: &c.motion_tip,
    }
}

/// d2target.ConnectionIconPeriods, using the same centerline as the scene.
pub fn connection_icon_periods(board: &Diagram) -> impl Iterator<Item = (&Connection, f64)> {
    let mut widths = None;
    board.connections().iter().filter_map(move |edge| {
        let animation = edge.icon_animation.as_ref()?;
        if edge.opacity <= 0.0
            || !(edge.icon.is_some()
                || edge.stroke.is_empty()
                || crate::is_gradient(&edge.stroke)
                || d2_rs_render::connection::paint_visible(&edge.stroke))
        {
            return None;
        }
        let widths = widths.get_or_insert_with(|| {
            board
                .shapes()
                .iter()
                .map(|shape| (shape.id.as_str(), shape.rendered_stroke_width()))
                .collect::<std::collections::HashMap<_, _>>()
        });
        let width = |id: &str| widths.get(id).copied().unwrap_or(0.0);
        let geometry = connection_geometry_with_widths(edge, width(&edge.src), width(&edge.dst));
        let path = flatten_icon_motion_path(&geometry);
        let period = IconMotionPath::launch_period(
            path.transit_duration(animation.duration_ms),
            animation.rate,
        );
        period.is_finite().then_some((edge, period))
    })
}

/// Convert the shared centerline to typed native commands.
fn connection_path(
    geometry: &ConnectionPath<'_, impl Fn(usize) -> RoutePoint>,
    track_provenance: bool,
) -> (Path, Vec<Segment>, Point, Point) {
    let mut path = Path::default();
    let mut segments = Vec::new();
    let mut start = Point::default();
    let mut current = start;
    geometry.visit(geometry.adjustments(), |command| {
        let (kind, command) = match command {
            RouteCommand::Move(p) => {
                start = Point::new(p.x, p.y);
                current = start;
                path.commands.push(PathCommand::move_to(p.x, p.y));
                return true;
            }
            RouteCommand::Line(p) => (Provenance::Line, PathCommand::line_to(p.x, p.y)),
            RouteCommand::Cubic(a, b, p) => (
                Provenance::Cubic,
                PathCommand::cubic_to(a.x, a.y, b.x, b.y, p.x, p.y),
            ),
            RouteCommand::SmoothCubic(b, p) => (
                Provenance::SmoothCubic,
                PathCommand::cubic_to(current.x, current.y, b.x, b.y, p.x, p.y),
            ),
        };
        if track_provenance {
            segments.push(Segment {
                kind,
                start: current,
                command,
            });
        }
        current = match kind {
            Provenance::Line => command.p1,
            Provenance::Cubic | Provenance::SmoothCubic => command.p3,
        };
        path.commands.push(command);
        true
    });
    (path, segments, start, current)
}
