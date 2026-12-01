// SPDX-License-Identifier: MPL-2.0
//! Connection-icon artwork from d2renderers/d2svg/connection_icons.go and
//! d2target/connection_icon_motion.go at v0.10.1.
//!
//! Looping `icon.style.animated` follows the painted centerline. A still copy
//! sits at the midpoint for `prefers-reduced-motion`.

use std::fmt::Write as _;

use super::connection::{ConnectionPath, PathCommand};
use super::element::{ThemableElement, Theme};
use super::geo::{Point, gomath};
use super::svgtext::{format_float, scoped_id};
use crate::target::{TargetConnection, TargetShape};

const SHAPE_SIZE: f64 = 10.0;
const TALL_SIZE: f64 = 16.0;
const MOTION_SPEED: f64 = 180.0;
const MAX_MOVING: f64 = 64.0;

/// d2svg.drawConnectionIcon. Artwork is centered on `center`.
pub(crate) fn draw_connection_icon(
    w: &mut String,
    c: &TargetConnection,
    center: Point,
    fill: &str,
    theme: Option<&Theme>,
) {
    let size = c.icon_size();
    let radius = size as f64 / 2.0;
    if c.icon.is_none() {
        if let Some(points) = icon_polygon(c, center) {
            let mut polygon = ThemableElement::new("polygon", theme);
            polygon.points = points
                .iter()
                .map(|pt| format!("{},{}", format_float(pt.x), format_float(pt.y)))
                .collect::<Vec<_>>()
                .join(" ");
            polygon.fill = fill.to_owned();
            w.push_str(&polygon.render());
            return;
        }
        let mut dot = ThemableElement::new("circle", theme);
        dot.cx = center.x;
        dot.cy = center.y;
        dot.r = radius;
        dot.fill = fill.to_owned();
        w.push_str(&dot.render());
        return;
    }
    let icon = c.icon.as_ref().expect("icon url");
    let href = super::markup::escape_attribute(crate::target::url(icon));
    write!(
        w,
        r#"<image href="{href}" x="{}" y="{}" width="{size}" height="{size}""#,
        format_float(center.x - radius),
        format_float(center.y - radius),
    )
    .unwrap();
    if c.icon_border_radius.0 != 0.0 {
        write!(
            w,
            r#" clip-path="inset(0 round {}px)""#,
            format_float(c.icon_border_radius.0)
        )
        .unwrap();
    }
    w.push_str("/>");
}

/// d2svg.drawMovingConnectionIcons for a single-board looping stream.
pub(crate) fn draw_moving_connection_icons(
    w: &mut String,
    scope: &str,
    c: &TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
    fill: &str,
    theme: Option<&Theme>,
    mask_id: Option<&str>,
) {
    let Some(animation) = c.icon_animation.as_ref() else {
        return;
    };
    let path = icon_motion_path(c, shapes);
    let period = path.launch_period(animation);
    if path.length() <= 0.0 || period.is_infinite() || !(period > 0.0) {
        return;
    }
    if let Some(id) = mask_id {
        write!(w, r#"<g mask="url(#{id})">"#).unwrap();
    }
    let id = scoped_id(&format!("{scope}-flow-"), &c.id, "-icon");
    write!(w, r#"<defs><g id="{id}">"#).unwrap();
    draw_connection_icon(w, c, Point::default(), fill, theme);
    w.push_str("</g>");
    let route_id = scoped_id(&format!("{scope}-flow-"), &c.id, "-path");
    let line = path_commands(&path);
    write!(
        w,
        r#"<path id="{route_id}" d="{}"/></defs>"#,
        super::markup::escape_attribute(&line)
    )
    .unwrap();
    w.push_str(r#"<g class="d2-moving-icons" pointer-events="none">"#);
    draw_looping_icons(w, path.transit_duration(animation), period, &id, &route_id);
    w.push_str(r#"</g><g class="d2-still-icon" pointer-events="none">"#);
    let mid = path.point_at(path.length() / 2.0);
    write!(
        w,
        r##"<use href="#{id}" x="{}" y="{}"/></g>"##,
        format_float(mid.x),
        format_float(mid.y)
    )
    .unwrap();
    if mask_id.is_some() {
        w.push_str("</g>");
    }
}

fn draw_looping_icons(w: &mut String, travel: f64, period: f64, id: &str, route_id: &str) {
    let slots = MAX_MOVING.min((travel / period).ceil().max(1.0)) as i32;
    let slots = slots.max(1);
    let loop_s = period * f64::from(slots);
    let active = 1.0_f64.min(travel / loop_s);
    for i in 0..slots {
        let dur = format!("{}s", clock_number(loop_s));
        let begin = (i > 0).then(|| format!("{}s", clock_number(-f64::from(i) * period)));
        w.push_str("<g>");
        write!(
            w,
            r##"<use href="#{id}"/><animateMotion dur="{dur}" repeatCount="indefinite""##
        )
        .unwrap();
        if let Some(begin) = &begin {
            write!(w, r#" begin="{begin}""#).unwrap();
        }
        if active < 1.0 {
            let active = clock_number(active);
            write!(
                w,
                r#" calcMode="linear" keyPoints="0;1;1" keyTimes="0;{active};1""#
            )
            .unwrap();
        }
        write!(w, r##"><mpath href="#{route_id}"/></animateMotion>"##).unwrap();
        if active < 1.0 {
            let active = clock_number(active);
            w.push_str(r#"<animate dur=""#);
            w.push_str(&dur);
            w.push_str(r#"" repeatCount="indefinite""#);
            if let Some(begin) = &begin {
                write!(w, r#" begin="{begin}""#).unwrap();
            }
            write!(
                w,
                r#" attributeName="opacity" calcMode="discrete" values="1;0" keyTimes="0;{active}"/>"#
            )
            .unwrap();
        }
        w.push_str("</g>");
    }
}

/// strconv.FormatFloat(v, 'f', -1, 64) for clock values inside the JSON range.
fn clock_number(value: f64) -> String {
    d2_rs_core::go_json_float(value)
}

fn path_commands(path: &IconMotionPath) -> String {
    let mut line = String::new();
    for (i, pt) in path.points.iter().enumerate() {
        line.push(if i == 0 { 'M' } else { 'L' });
        line.push_str(&format_float(pt.x));
        line.push(' ');
        line.push_str(&format_float(pt.y));
    }
    line
}

fn icon_polygon(c: &TargetConnection, center: Point) -> Option<Vec<Point>> {
    if c.icon.is_some() {
        return None;
    }
    let (x, y) = (center.x, center.y);
    let tip = TALL_SIZE / 2.0;
    let r = SHAPE_SIZE / 2.0;
    match c.icon_shape.as_str() {
        "square" => Some(vec![
            Point::new(x - r, y - r),
            Point::new(x + r, y - r),
            Point::new(x + r, y + r),
            Point::new(x - r, y + r),
        ]),
        "triangle" => Some(vec![
            Point::new(x, y - tip),
            Point::new(x + 7.0, y + tip / 2.0),
            Point::new(x - 7.0, y + tip / 2.0),
        ]),
        "diamond" => Some(vec![
            Point::new(x, y - tip),
            Point::new(x + 6.0, y),
            Point::new(x, y + tip),
            Point::new(x - 6.0, y),
        ]),
        _ => None,
    }
}

struct IconMotionPath {
    points: Vec<Point>,
    distances: Vec<f64>,
}

impl IconMotionPath {
    fn length(&self) -> f64 {
        self.distances.last().copied().unwrap_or(0.0)
    }

    fn append(&mut self, end: Point) {
        let length = if let Some(prev) = self.points.last() {
            let dist = gomath::hypot(end.x - prev.x, end.y - prev.y);
            if dist == 0.0 {
                return;
            }
            self.length() + dist
        } else {
            0.0
        };
        self.points.push(end);
        self.distances.push(length);
    }

    fn point_at(&self, distance: f64) -> Point {
        if self.points.is_empty() {
            return Point::default();
        }
        let i = self.distances.partition_point(|d| *d < distance);
        if i == 0 {
            return self.points[0];
        }
        if i == self.points.len() {
            return self.points[i - 1];
        }
        let span = self.distances[i] - self.distances[i - 1];
        let frac = (distance - self.distances[i - 1]) / span;
        self.points[i - 1].interpolate(&self.points[i], frac)
    }

    fn transit_duration(&self, animation: &crate::target::TargetIconAnimation) -> f64 {
        if self.length() > 0.0 && animation.duration_ms > 0 {
            return animation.duration_ms as f64 / 1000.0;
        }
        self.length() / MOTION_SPEED
    }

    fn launch_period(&self, animation: &crate::target::TargetIconAnimation) -> f64 {
        let transit = self.transit_duration(animation);
        if transit <= 0.0 {
            return f64::INFINITY;
        }
        match animation.rate {
            None => transit,
            Some(rate) if rate <= 0.0 => f64::INFINITY,
            Some(rate) => (f64::MAX.min(1.0 / rate)).max(transit / MAX_MOVING),
        }
    }
}

fn icon_motion_path(
    c: &TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
) -> IconMotionPath {
    let route = c.route.as_ref().map_or(&[][..], |route| &route[..]);
    if route.len() < 2 {
        return IconMotionPath {
            points: Vec::new(),
            distances: Vec::new(),
        };
    }
    let stroke_width = |id: &str| {
        shapes
            .get(id)
            .copied()
            .map_or(0.0, TargetShape::rendered_stroke_width)
    };
    let geometry = ConnectionPath {
        point: |i: usize| {
            route[i]
                .as_ref()
                .map_or(Point::default(), |p| Point::new(p.x.0, p.y.0))
        },
        len: route.len(),
        is_curve: c.is_curve,
        border_radius: c.border_radius.0,
        stroke_width: c.rendered_stroke_width(),
        src_arrow: c.src_arrow.as_str(),
        dst_arrow: c.dst_arrow.as_str(),
        src_width: stroke_width(c.src.as_str()),
        dst_width: stroke_width(c.dst.as_str()),
        motion_tip: c.motion_tip.as_str(),
    };
    let mut path = IconMotionPath {
        points: Vec::new(),
        distances: Vec::new(),
    };
    let mut previous = Point::default();
    geometry.visit(geometry.adjustments(), |command| {
        match command {
            PathCommand::Cubic(control1, control2, end) => {
                flatten_cubic(previous, control1, control2, end, 0, &mut path);
                previous = end;
            }
            PathCommand::SmoothCubic(control2, end) => {
                flatten_cubic(previous, previous, control2, end, 0, &mut path);
                previous = end;
            }
            PathCommand::Move(end) | PathCommand::Line(end) => {
                path.append(end);
                previous = end;
            }
        }
        true
    });
    if c.src_arrow != "none" && c.dst_arrow == "none" {
        let length = path.length();
        path.points.reverse();
        path.distances.reverse();
        for distance in &mut path.distances {
            *distance = length - *distance;
        }
    }

    path
}

fn flatten_cubic(a: Point, b: Point, c: Point, d: Point, depth: i32, path: &mut IconMotionPath) {
    let chord = gomath::hypot(a.x - d.x, a.y - d.y);
    let polygon = gomath::hypot(a.x - b.x, a.y - b.y)
        + gomath::hypot(b.x - c.x, b.y - c.y)
        + gomath::hypot(c.x - d.x, c.y - d.y);
    let flat =
        |q: Point| ((q.x - a.x) * (d.y - a.y) - (q.y - a.y) * (d.x - a.x)).abs() <= 0.2 * chord;
    if depth == 8 || polygon - chord <= 0.04 && flat(b) && flat(c) {
        path.append(d);
        return;
    }
    let mid = |p: Point, q: Point| Point::new((p.x + q.x) / 2.0, (p.y + q.y) / 2.0);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let center = mid(abc, bcd);
    flatten_cubic(a, ab, abc, center, depth + 1, path);
    flatten_cubic(center, bcd, cd, d, depth + 1, path);
}
