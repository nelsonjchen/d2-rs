// SPDX-License-Identifier: MPL-2.0
//! d2target/connection_crossings.go, connection_dash.go and
//! connection_sketch_crossing.go.

use std::collections::HashMap;
use std::f64::consts::{SQRT_2, TAU};

use super::super::color::{is_gradient, parse_gradient};
use super::super::geo::{go_fmadd, go_fmsub, gomath};
use super::super::svgpath::get_stroke_dash_attributes;
use super::super::target_methods::arrowhead_dimensions;
use super::{ConnectionPath, PathCommand, Point};

const MAX_SEGMENTS: usize = 128 * 1024;
const MAX_COMPARISONS: usize = 4 * 1024 * 1024;
const MAX_GAPS: usize = 64 * 1024;
const FLATNESS: f64 = 0.125;
const SKETCH_LONG_LINE: f64 = 500.0;

pub struct CrossingConnection<'a, F> {
    pub path: ConnectionPath<'a, F>,
    pub z_index: i64,
    pub opacity: f64,
    pub stroke: &'a str,
    pub stroke_dash: f64,
    pub animated: bool,
}

#[derive(Clone, Copy)]
pub struct ConnectionGap {
    pub center: Point,
    pub radius: f64,
}

#[derive(Default)]
struct Route {
    points: Vec<Point>,
    width: f64,
    z_index: i64,
    animated: bool,
    route_len: usize,
    src_marker: f64,
    dst_marker: f64,
    folds: bool,
    dash: DashPattern,
}

#[derive(Clone, Copy)]
struct Segment {
    edge: usize,
    start: usize,
    distance: f64,
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

#[derive(Clone, Copy)]
struct LocatedGap {
    index: usize,
    distance: f64,
    max_radius: f64,
    min_radius: f64,
}

/// Find gaps in connection order, using z-index and then paint order to
/// determine which stroke passes in front. If a limit is hit, return no gaps.
pub fn connection_crossings<'a, F: Fn(usize) -> Point>(
    connections: impl ExactSizeIterator<Item = CrossingConnection<'a, F>>,
    sketch: bool,
    mut stroke_visible: impl FnMut(&str) -> bool,
) -> Vec<Vec<ConnectionGap>> {
    let len = connections.len();
    if len < 2 {
        return Vec::new();
    }
    let mut routes: Vec<Route> = Vec::with_capacity(len);
    let mut segments = Vec::new();
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let (mut span_x, mut span_y) = (0.0, 0.0);
    let mut visibility = HashMap::new();
    for (edge, connection) in connections.enumerate() {
        let path = &connection.path;
        if connection.opacity == 0.0
            || path.stroke_width == 0.0
            || !*visibility
                .entry(connection.stroke)
                .or_insert_with(|| stroke_visible(connection.stroke))
        {
            routes.push(Route::default());
            continue;
        }
        let mut dash = DashPattern::new(&connection, sketch);
        let mut points = Vec::with_capacity(path.len.min(MAX_SEGMENTS + 1));
        path.visit(path.adjustments(), |command| {
            match command {
                PathCommand::Move(p) | PathCommand::Line(p) => push_distinct(&mut points, p),
                PathCommand::Cubic(b, c, d) => {
                    let a = *points.last().unwrap();
                    flatten_cubic(&mut points, [a, b, c, d], 0, &mut dash);
                }
                PathCommand::SmoothCubic(c, d) => {
                    let a = *points.last().unwrap();
                    flatten_cubic(&mut points, [a, a, c, d], 0, &mut dash);
                }
            }
            segments.len() + points.len() - 1 <= MAX_SEGMENTS
        });
        if segments.len() + points.len() - 1 > MAX_SEGMENTS {
            return Vec::new();
        }
        let first = points[0];
        let last = points[points.len() - 1];
        let (net_x, net_y) = (last.x - first.x, last.y - first.y);
        let mut folds = false;
        let mut distance = 0.0;
        for (start, pair) in points.windows(2).enumerate() {
            let (a, b) = (pair[0], pair[1]);
            let s = Segment {
                edge,
                start,
                distance,
                min_x: a.x.min(b.x),
                max_x: a.x.max(b.x),
                min_y: a.y.min(b.y),
                max_y: a.y.max(b.y),
            };
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            distance += gomath::hypot(dx, dy);
            folds |= (dx != 0.0 && dx * net_x <= 0.0) || (dy != 0.0 && dy * net_y <= 0.0);
            min_x = min_x.min(s.min_x);
            max_x = max_x.max(s.max_x);
            min_y = min_y.min(s.min_y);
            max_y = max_y.max(s.max_y);
            span_x += s.max_x - s.min_x;
            span_y += s.max_y - s.min_y;
            segments.push(s);
        }
        routes.push(Route {
            points,
            width: path.stroke_width,
            z_index: connection.z_index,
            animated: connection.animated,
            route_len: path.len,
            src_marker: arrowhead_dimensions(path.src_arrow, path.stroke_width).0,
            dst_marker: arrowhead_dimensions(path.dst_arrow, path.stroke_width).0,
            folds,
            dash,
        });
    }
    // Sweep on the axis where the segments cover less of the drawing.
    if span_x * (max_y - min_y) > span_y * (max_x - min_x) {
        for s in &mut segments {
            std::mem::swap(&mut s.min_x, &mut s.min_y);
            std::mem::swap(&mut s.max_x, &mut s.max_y);
        }
    }
    segments.sort_by(|a, b| {
        a.min_x
            .partial_cmp(&b.min_x)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut gaps = vec![Vec::new(); len];
    let mut locations = vec![Vec::new(); len];
    let (mut comparisons, mut count) = (0, 0);
    for (i, a) in segments.iter().enumerate() {
        for b in &segments[i + 1..] {
            if b.min_x > a.max_x {
                break;
            }
            comparisons += 1;
            if comparisons > MAX_COMPARISONS || count >= MAX_GAPS {
                return Vec::new();
            }
            if a.edge == b.edge || a.max_y < b.min_y || b.max_y < a.min_y {
                continue;
            }
            let (ra, rb) = (&routes[a.edge], &routes[b.edge]);
            let Some(center) = proper_crossing(&ra.points, a.start, &rb.points, b.start) else {
                continue;
            };
            let mut radius = 2.0 + 2.0 * ra.width.max(rb.width);
            if ra.touches_endpoint(center, radius) || rb.touches_endpoint(center, radius) {
                continue;
            }
            let (under, over, back, front) = if (ra.z_index, a.edge) <= (rb.z_index, b.edge) {
                (a, b, ra, rb)
            } else {
                (b, a, rb, ra)
            };
            if back.folds {
                comparisons += back.points.len();
                if comparisons > MAX_COMPARISONS {
                    return Vec::new();
                }
                radius = back.clear_of_other_legs(under.start, center, radius);
                if radius <= back.width / 2.0 {
                    continue;
                }
            }
            let min_radius = if sketch {
                minimum_sketch_radius(back, front, under, over)
            } else {
                0.0
            };
            if radius < min_radius
                || front.dash.unknown_phase
                || front.dash.period != 0.0
                    && front
                        .dash
                        .empty_at_crossing(over, under, center, &routes, radius)
            {
                continue;
            }
            locations[under.edge].push(LocatedGap {
                index: gaps[under.edge].len(),
                distance: under.distance + distance(back.points[under.start], center),
                max_radius: radius,
                min_radius,
            });
            gaps[under.edge].push(ConnectionGap { center, radius });
            count += 1;
        }
    }
    for ((gaps, locations), route) in gaps.iter_mut().zip(&mut locations).zip(&routes) {
        if locations.len() > 1 {
            space_gaps(gaps, locations, route.width);
        }
    }
    gaps
}

impl Route {
    fn touches_endpoint(&self, p: Point, radius: f64) -> bool {
        distance(self.points[0], p) <= radius + self.src_marker
            || distance(self.points[self.points.len() - 1], p) <= radius + self.dst_marker
    }

    fn clear_of_other_legs(&self, segment: usize, center: Point, mut radius: f64) -> f64 {
        let margin = self.width / 2.0 + FLATNESS;
        let inside = |p| distance(p, center) <= radius + margin;
        let (mut lo, mut hi) = (segment, segment + 1);
        while lo > 0 && inside(self.points[lo]) {
            lo -= 1;
        }
        while hi < self.points.len() - 1 && inside(self.points[hi]) {
            hi += 1;
        }
        for (i, pair) in self.points.windows(2).enumerate() {
            if i < lo || i >= hi {
                radius = radius.min(center.distance_to_line(&pair[0], &pair[1]) - margin);
            }
        }
        radius
    }
}

fn distance(a: Point, b: Point) -> f64 {
    gomath::hypot(a.x - b.x, a.y - b.y)
}

fn push_distinct(points: &mut Vec<Point>, point: Point) {
    if points.last() != Some(&point) {
        points.push(point);
    }
}

fn flatten_cubic(
    points: &mut Vec<Point>,
    [a, b, c, d]: [Point; 4],
    depth: u8,
    dash: &mut DashPattern,
) {
    if depth >= 8
        || b.distance_to_line(&a, &d) <= FLATNESS && c.distance_to_line(&a, &d) <= FLATNESS
    {
        if dash.period != 0.0 {
            let polygon = distance(a, b) + distance(b, c) + distance(c, d);
            dash.slack += (polygon - distance(a, d)).max(0.0);
        }
        push_distinct(points, d);
        return;
    }
    let mid = |p: Point, q: Point| Point::new((p.x + q.x) / 2.0, (p.y + q.y) / 2.0);
    let (ab, bc, cd) = (mid(a, b), mid(b, c), mid(c, d));
    let (abc, bcd) = (mid(ab, bc), mid(bc, cd));
    let m = mid(abc, bcd);
    flatten_cubic(points, [a, ab, abc, m], depth + 1, dash);
    flatten_cubic(points, [m, bcd, cd, d], depth + 1, dash);
}

fn proper_crossing(a: &[Point], i: usize, b: &[Point], j: usize) -> Option<Point> {
    let (ax, ay) = (a[i + 1].x - a[i].x, a[i + 1].y - a[i].y);
    let (bx, by) = (b[j + 1].x - b[j].x, b[j + 1].y - b[j].y);
    let denom = go_fmsub(ay, bx, ax * by);
    if denom == 0.0 {
        return None;
    }
    let (dx, dy) = (b[j].x - a[i].x, b[j].y - a[i].y);
    let t = go_fmsub(dy, bx, dx * by) / denom;
    let u = go_fmsub(dy, ax, dx * ay) / denom;
    // A vertex belongs to its outgoing segment.
    const EPSILON: f64 = 1e-10;
    let segment = -EPSILON..1.0 - EPSILON;
    if !segment.contains(&t) || !segment.contains(&u) {
        return None;
    }
    let p = Point::new(go_fmadd(t, ax, a[i].x), go_fmadd(t, ay, a[i].y));
    let (at_a, at_b) = (t <= EPSILON, u <= EPSILON);
    if !at_a && !at_b {
        return Some(p);
    }
    if at_a && i == 0 || at_b && j == 0 {
        return None;
    }
    // The incident rays must alternate around p. A tangent at a bend
    // intersects both segments but leaves both rays on the same side.
    let prev_a = a[i - usize::from(at_a)];
    let prev_b = b[j - usize::from(at_b)];
    let angle = |q: Point| gomath::atan2(q.y - p.y, q.x - p.x);
    let base = angle(prev_a);
    let relative = |q| (angle(q) - base + TAU) % TAU;
    let (end_a, first_b, last_b) = (relative(a[i + 1]), relative(prev_b), relative(b[j + 1]));
    const ANGULAR_EPSILON: f64 = 1e-9;
    for v in [first_b, last_b] {
        if v < ANGULAR_EPSILON || TAU - v < ANGULAR_EPSILON || (end_a - v).abs() < ANGULAR_EPSILON {
            return None;
        }
    }
    ((first_b < end_a) != (last_b < end_a)).then_some(p)
}

/// Leave at least a stroke width between openings, retaining discovery order.
fn space_gaps(gaps: &mut Vec<ConnectionGap>, locations: &mut [LocatedGap], width: f64) {
    locations.sort_by(|a, b| {
        a.distance
            .partial_cmp(&b.distance)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut unique = 0;
    for i in 0..locations.len() {
        let g = locations[i];
        if unique > 0 && g.distance - locations[unique - 1].distance < 1e-6 {
            let prev = &mut locations[unique - 1];
            prev.max_radius = prev.max_radius.max(g.max_radius);
            prev.min_radius = prev.min_radius.max(g.min_radius);
            gaps[prev.index].radius = prev.max_radius;
            gaps[g.index].radius = 0.0;
        } else {
            locations[unique] = g;
            unique += 1;
        }
    }
    let locations = &mut locations[..unique];
    for i in 1..locations.len() {
        let (left, right) = (gaps[locations[i - 1].index], gaps[locations[i].index]);
        let room = (distance(left.center, right.center) - width).max(0.0);
        let a = &mut locations[i - 1].max_radius;
        *a = a.min(room - (room / 2.0).min(right.radius));
        let b = &mut locations[i].max_radius;
        *b = b.min(room - (room / 2.0).min(left.radius));
    }
    for g in locations {
        gaps[g.index].radius = if g.max_radius < g.min_radius {
            0.0
        } else {
            g.max_radius
        };
    }
    gaps.retain(|g| g.radius > width / 2.0);
}

#[derive(Default)]
struct DashPattern {
    on: f64,
    period: f64,
    cap: f64,
    slack: f64,
    unknown_phase: bool,
}

impl DashPattern {
    fn new<F: Fn(usize) -> Point>(c: &CrossingConnection<'_, F>, sketch: bool) -> Self {
        if c.animated || c.stroke_dash <= 0.0 {
            return Self::default();
        }
        let mut slack = 0.0;
        if sketch {
            // Sketch strokes restart the pattern on each generated subpath.
            if c.path.len != 2 {
                return Self {
                    unknown_phase: true,
                    ..Self::default()
                };
            }
            slack = go_fmadd(0.01, distance((c.path.point)(1), (c.path.point)(0)), 2.0);
        }
        let width = c.path.stroke_width;
        let (on, off) = get_stroke_dash_attributes(width, c.stroke_dash);
        Self {
            on,
            period: on + off,
            cap: width / 2.0,
            slack,
            unknown_phase: false,
        }
    }

    fn empty_at_crossing(
        &self,
        over: &Segment,
        under: &Segment,
        p: Point,
        routes: &[Route],
        radius: f64,
    ) -> bool {
        let fore = &routes[over.edge].points[over.start..over.start + 2];
        let back = &routes[under.edge].points[under.start..under.start + 2];
        let along = distance(fore[0], p);
        let phase = (over.distance + along) % self.period;
        let mut clearance = radius + self.cap + 0.5;
        if along
            .min(distance(fore[1], p))
            .min(distance(back[0], p))
            .min(distance(back[1], p))
            > clearance
        {
            let (fx, fy) = (fore[1].x - fore[0].x, fore[1].y - fore[0].y);
            let (bx, by) = (back[1].x - back[0].x, back[1].y - back[0].y);
            let sine =
                go_fmsub(fy, bx, fx * by).abs() / (gomath::hypot(fx, fy) * gomath::hypot(bx, by));
            clearance = clearance.min((self.cap + routes[under.edge].width / 2.0 + 0.5) / sine);
        }
        clearance += self.slack;
        phase - self.on > clearance && self.period - phase > clearance
    }
}

fn minimum_sketch_radius(back: &Route, front: &Route, under: &Segment, over: &Segment) -> f64 {
    if back.animated && front.animated {
        return 0.0;
    }
    let a = &back.points[under.start..under.start + 2];
    let b = &front.points[over.start..over.start + 2];
    let (ax, ay) = (a[1].x - a[0].x, a[1].y - a[0].y);
    let (bx, by) = (b[1].x - b[0].x, b[1].y - b[0].y);
    let (al, bl) = (gomath::hypot(ax, ay), gomath::hypot(bx, by));
    if (back.route_len != 2 || front.route_len != 2)
        && (back.animated || al <= SKETCH_LONG_LINE)
        && (front.animated || bl <= SKETCH_LONG_LINE)
    {
        return 0.0;
    }
    let (ax, ay, bx, by) = (ax / al, ay / al, bx / bl, by / bl);
    let sine = go_fmsub(ay, bx, ax * by).abs();
    let cosine = go_fmadd(ay, by, ax * bx).abs();
    let deviation = |length, animated| {
        if animated {
            return 0.0;
        }
        // Endpoint jitter and the largest possible bow of the jittered cubic.
        let bound = go_fmadd(0.75 * 0.005, length, SQRT_2);
        if length > SKETCH_LONG_LINE {
            bound * 0.4
        } else {
            bound
        }
    };
    let (x, y) = (deviation(al, back.animated), deviation(bl, front.animated));
    let displacement = go_fmadd(2.0 * x * y, cosine, go_fmadd(y, y, x * x)).sqrt() / sine;
    displacement + back.width / 2.0
}

/// Report whether paint can be visible throughout the stroke. A single
/// transparent stop can fade to visible paint, but a zero-alpha interval
/// could erase the line beneath it without putting any ink over the gap.
pub fn paint_visible(raw: &str) -> bool {
    let alpha = |color| d2_rs_math::svg_color::parse_result(color).map(|rgba| rgba[3]);
    if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
        return false;
    }
    if !is_gradient(raw) {
        return alpha(raw).map_or(true, |alpha| alpha > 0.0);
    }
    let Some(gradient) = parse_gradient(raw) else {
        return true;
    };
    let (mut previous, mut previous_clear) = (0.0_f64, true);
    let count = gradient.color_stops.len();
    for (i, (color, position)) in gradient.color_stops.iter().enumerate() {
        let Ok(alpha) = alpha(color) else {
            return true;
        };
        let offset = if position.is_empty() {
            if count == 1 {
                0.0
            } else {
                previous.max(i as f64 / (count - 1) as f64)
            }
        } else {
            let (number, divisor) = position
                .strip_suffix('%')
                .map_or((position.as_str(), 1.0), |n| (n, 100.0));
            let Some(value) = d2_rs_core::parse_d2_float(number).filter(|v| v.is_finite()) else {
                return true;
            };
            previous.max((value / divisor).min(1.0))
        };
        let clear = alpha == 0.0;
        if clear && (previous_clear && offset > previous || i + 1 == count && offset < 1.0) {
            return false;
        }
        (previous, previous_clear) = (offset, clear);
    }
    true
}
