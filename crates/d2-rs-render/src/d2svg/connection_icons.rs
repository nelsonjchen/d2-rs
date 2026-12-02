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
pub const MAX_MOVING_ICONS: usize = 64;

pub(super) struct IconSchedule {
    pub fixed_layer: bool,
    pub start_ms: i64,
    pub duration_ms: i64,
    pub film_ms: i64,
    pub transit: f64,
    pub first: f64,
    pub period: f64,
    pub carried: Vec<IconTrip>,
}

pub(super) struct IconTrip {
    pub progress: f64,
    pub transit: f64,
}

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
        if let Some(points) = connection_icon_polygon(&c.icon_shape, center) {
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

/// d2svg.drawMovingConnectionIcons for a continuous stream or timeline picture.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_moving_connection_icons(
    w: &mut String,
    scope: &str,
    c: &TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
    fill: &str,
    theme: Option<&Theme>,
    mask_id: Option<&str>,
    schedule: Option<&IconSchedule>,
    scheduled_frame: bool,
) {
    let Some(animation) = c.icon_animation.as_ref() else {
        return;
    };
    // The renderer scopes the label mask outside the scheduled artwork,
    // including a stopped stream whose clock has no remaining trips.
    if let Some(id) = mask_id {
        write!(w, r#"<g mask="url(#{id})">"#).unwrap();
    }
    if !scheduled_frame || schedule.is_some() {
        draw_icon_stream(w, scope, c, shapes, fill, theme, animation, schedule);
    }
    if mask_id.is_some() {
        w.push_str("</g>");
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_icon_stream(
    w: &mut String,
    scope: &str,
    c: &TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
    fill: &str,
    theme: Option<&Theme>,
    animation: &crate::target::TargetIconAnimation,
    schedule: Option<&IconSchedule>,
) {
    if schedule.is_some_and(|s| {
        s.carried.is_empty()
            && (!s.period.is_finite() || !s.fixed_layer && s.first >= s.duration_ms as f64 / 1000.0)
    }) {
        return;
    }
    let path = icon_motion_path(c, shapes);
    let travel = path.transit_duration(animation.duration_ms);
    let period = IconMotionPath::launch_period(travel, animation.rate.map(|rate| rate.0));
    if path.length() <= 0.0 || schedule.is_none() && (!period.is_finite() || period <= 0.0) {
        return;
    }
    let scope = match schedule {
        Some(s) => format!("{scope}-t{}-flow-", s.start_ms),
        None => format!("{scope}-flow-"),
    };
    let id = scoped_id(&scope, &c.id, "-icon");
    write!(w, r#"<defs><g id="{id}">"#).unwrap();
    draw_connection_icon(w, c, Point::default(), fill, theme);
    w.push_str("</g>");
    let route_id = scoped_id(&scope, &c.id, "-path");
    let line = path_commands(&path);
    if schedule.is_none() {
        write!(
            w,
            r#"<path id="{route_id}" d="{}"/>"#,
            super::markup::escape_attribute(&line)
        )
        .unwrap();
    }
    w.push_str(r#"</defs><g class="d2-moving-icons" pointer-events="none">"#);
    if let Some(s) = schedule {
        draw_scheduled_icons(w, s, &id, &line, &path);
    } else {
        draw_looping_icons(w, travel, period, &id, &route_id);
    }
    w.push_str(r#"</g><g class="d2-still-icon" pointer-events="none">"#);
    let mid = path.point_at(path.length() / 2.0);
    write!(
        w,
        r##"<use href="#{id}" x="{}" y="{}"/></g>"##,
        format_float(mid.x),
        format_float(mid.y)
    )
    .unwrap();
}

/// d2svg/scheduled_icons.go.
fn draw_scheduled_icons(
    w: &mut String,
    s: &IconSchedule,
    id: &str,
    line: &str,
    path: &IconMotionPath,
) {
    use super::geo::go_format_v as num;

    let mut shape = String::new();
    for (i, point) in path.points.iter().enumerate() {
        let command = if i == 0 { "from " } else { ",line to " };
        write!(
            shape,
            "{command}{}px {}px",
            format_float(point.x),
            format_float(point.y)
        )
        .unwrap();
    }
    let film = num(s.film_ms as f64 / 1000.0);
    let start = num(s.start_ms as f64 / 1000.0);
    let hold = num(s.duration_ms as f64 / 1000.0);
    let transit = num(s.transit);
    write!(w,
        r#"<g class="d2-icon-tour-clock" style="--d2-icon-film-ms:{}ms;--d2-icon-start:{start};--d2-icon-film:{film};--d2-icon-hold:{hold};--d2-icon-route:path('{line}');--d2-icon-shape:shape({shape}) view-box;--d2-icon-transit:{transit}"><g class="d2-icon-layer-clock"><g class="d2-icon-trips">"#,
        s.film_ms,
    ).unwrap();
    let mut track = |delay: f64, initial: f64, cycle: f64, transit: f64| {
        if !s.fixed_layer && delay >= s.duration_ms as f64 / 1000.0 {
            return;
        }
        let offset = initial * transit;
        let origin = d2_rs_core::go_fmsub(initial, transit, delay);
        write!(w, r#"<g style="--d2-icon-origin:{}"#, num(origin)).unwrap();
        if transit != s.transit {
            write!(w, ";--d2-icon-transit:{}", num(transit)).unwrap();
        }
        if s.fixed_layer {
            if cycle.is_infinite() {
                write!(w,
                    ";--d2-icon-offset:{};--d2-icon-end:{};--d2-icon-free-duration:{}s;--d2-icon-fill:both;--d2-icon-alive:max(0,sign(1 - var(--d2-icon-free-phase)))",
                    num(offset), num(transit), num((1.0 - initial) * transit),
                ).unwrap();
            } else {
                let cycle = num(cycle);
                write!(w,
                    ";--d2-icon-end:{cycle};--d2-icon-free-duration:{cycle}s;--d2-icon-delay:{}s;--d2-icon-count:infinite",
                    num(delay),
                ).unwrap();
            }
        }
        if !cycle.is_infinite() {
            write!(w, ";--d2-icon-phase:mod(var(--d2-icon-age),{})", num(cycle)).unwrap();
        }
        write!(w, r##""><use href="#{id}"/></g>"##).unwrap();
    };
    for trip in &s.carried {
        track(0.0, trip.progress, f64::INFINITY, trip.transit);
    }
    if !s.period.is_infinite() {
        let slots = MAX_MOVING_ICONS.min((s.transit / s.period).ceil().max(1.0) as usize);
        for i in 0..slots {
            track(
                d2_rs_core::go_fmadd(i as f64, s.period, s.first),
                0.0,
                slots as f64 * s.period,
                s.transit,
            );
        }
    }
    w.push_str("</g></g></g>");
}

fn draw_looping_icons(w: &mut String, travel: f64, period: f64, id: &str, route_id: &str) {
    let slots = MAX_MOVING_ICONS.min((travel / period).ceil().max(1.0) as usize) as i32;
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

pub fn connection_icon_polygon(shape: &str, center: Point) -> Option<Vec<Point>> {
    let (x, y) = (center.x, center.y);
    let tip = TALL_SIZE / 2.0;
    let r = SHAPE_SIZE / 2.0;
    match shape {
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

pub struct IconMotionPath {
    pub points: Vec<Point>,
    pub distances: Vec<f64>,
}

impl IconMotionPath {
    pub fn length(&self) -> f64 {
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

    pub fn transit_duration(&self, duration_ms: i64) -> f64 {
        if self.length() > 0.0 && duration_ms > 0 {
            return duration_ms as f64 / 1000.0;
        }
        self.default_transit()
    }

    pub(super) fn default_transit(&self) -> f64 {
        self.length() / MOTION_SPEED
    }

    pub fn launch_period(transit: f64, rate: Option<f64>) -> f64 {
        if transit <= 0.0 {
            return f64::INFINITY;
        }
        match rate {
            None => transit,
            Some(rate) if rate <= 0.0 => f64::INFINITY,
            Some(rate) => (f64::MAX.min(1.0 / rate)).max(transit / MAX_MOVING_ICONS as f64),
        }
    }
}

pub(super) fn icon_motion_path(
    c: &TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
) -> IconMotionPath {
    let route = c.route.as_ref().map_or(&[][..], |route| &route[..]);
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
    flatten_icon_motion_path(&geometry)
}

/// Flatten the rendered centerline in launch direction for SVG and native scenes.
pub fn flatten_icon_motion_path(
    geometry: &ConnectionPath<'_, impl Fn(usize) -> Point>,
) -> IconMotionPath {
    if geometry.len < 2 {
        return IconMotionPath {
            points: Vec::new(),
            distances: Vec::new(),
        };
    }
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
    if geometry.src_arrow != "none" && geometry.dst_arrow == "none" {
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
