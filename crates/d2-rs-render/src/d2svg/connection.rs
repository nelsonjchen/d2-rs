// SPDX-License-Identifier: MPL-2.0
//! Shared connection geometry and crossing planner from d2target in D2 v0.10.0.

mod crossings;

pub use super::geo::Point;
pub use crossings::{ConnectionGap, CrossingConnection, connection_crossings, paint_visible};

pub use super::connection_icons::{
    IconMotionPath, MAX_MOVING_ICONS, connection_icon_polygon, flatten_icon_motion_path,
};
use super::geo::{euclidean_distance, go_fmadd};

/// Borrow the route and the endpoint widths needed for the rendered centerline.
pub struct ConnectionPath<'a, F> {
    pub point: F,
    pub len: usize,
    pub is_curve: bool,
    pub border_radius: f64,
    pub stroke_width: f64,
    pub src_arrow: &'a str,
    pub dst_arrow: &'a str,
    pub src_width: f64,
    pub dst_width: f64,
    pub motion_tip: &'a str,
}

pub enum PathCommand {
    Move(Point),
    Line(Point),
    Cubic(Point, Point, Point),
    SmoothCubic(Point, Point),
}

impl<F: Fn(usize) -> Point> ConnectionPath<'_, F> {
    pub fn adjustments(&self) -> (Point, Point) {
        let last = self.len - 1;
        let inset = |start: Point, end: Point, arrow, width: f64, tip| {
            if start == end {
                return Point::default();
            }
            let mut distance = (self.stroke_width + width) / 2.0;
            if arrow != "none" {
                distance += self.stroke_width;
            }
            if self.motion_tip == tip {
                let (x, y) = (end.x - start.x, end.y - start.y);
                distance = distance.min(vector_length(x, y) / 2.0);
            }
            unit_vector(start, end).scale(-distance)
        };
        let p = &self.point;
        (
            inset(p(1), p(0), self.src_arrow, self.src_width, "source"),
            inset(
                p(last - 1),
                p(last),
                self.dst_arrow,
                self.dst_width,
                "destination",
            ),
        )
    }

    /// Walk the segments in paint order. A visitor can stop at its work limit.
    pub fn visit(&self, (src, dst): (Point, Point), mut emit: impl FnMut(PathCommand) -> bool) {
        use PathCommand::*;
        let p = &self.point;
        let last = self.len - 1;
        let start = p(0);
        let end = p(last);
        let start = Point::new(start.x + src.x, start.y + src.y);
        let end = Point::new(end.x + dst.x, end.y + dst.y);
        let radius_at_tip = |units: f64, terminal, corner: Point, tip: Point| {
            if terminal {
                units.min(euclidean_distance(corner.x, corner.y, tip.x, tip.y) / 2.0)
            } else {
                units
            }
        };
        if !emit(Move(start)) {
            return;
        }
        if self.is_curve {
            for i in (1..last).step_by(3) {
                let target = if i + 2 == last { end } else { p(i + 2) };
                if !emit(Cubic(p(i), p(i + 1), target)) {
                    return;
                }
            }
            return;
        }
        let mut i = 1;
        while i < last {
            let (prev, corner, next) = (p(i - 1), p(i), p(i + 1));
            if prev == corner || corner == next {
                if !emit(Line(corner)) {
                    return;
                }
                i += 1;
                continue;
            }
            let distance = euclidean_distance(corner.x, corner.y, next.x, next.y);
            let units = self.border_radius.min(distance / 2.0);
            let approach = unit_vector(prev, corner).scale(radius_at_tip(
                units,
                i == 1 && self.motion_tip == "source",
                corner,
                start,
            ));
            if !emit(Line(Point::new(
                corner.x - approach.x,
                corner.y - approach.y,
            ))) {
                return;
            }
            if units < self.border_radius && i < last - 1 {
                let next_target = p(i + 2);
                if next == next_target {
                    i += 1;
                    continue;
                }
                i += 1;
                let leave = unit_vector(next, next_target).scale(radius_at_tip(
                    units,
                    i == last - 1 && self.motion_tip == "destination",
                    next,
                    end,
                ));
                if !emit(Cubic(
                    Point::new(corner.x + approach.x, corner.y + approach.y),
                    Point::new(next.x - leave.x, next.y - leave.y),
                    Point::new(next.x + leave.x, next.y + leave.y),
                )) {
                    return;
                }
            } else {
                let leave = unit_vector(corner, next).scale(radius_at_tip(
                    units,
                    i == last - 1 && self.motion_tip == "destination",
                    corner,
                    end,
                ));
                if !emit(SmoothCubic(
                    corner,
                    Point::new(corner.x + leave.x, corner.y + leave.y),
                )) {
                    return;
                }
            }
            i += 1;
        }
        emit(Line(end));
    }
}

/// Evaluate lib/geo's two-component vector operations without allocating a vector.
fn unit_vector(from: Point, to: Point) -> Point {
    let (x, y) = (to.x - from.x, to.y - from.y);
    let length = vector_length(x, y);
    if length == 0.0 {
        return Point::default();
    }
    Point::new(x, y).scale(1.0 / length)
}

fn vector_length(x: f64, y: f64) -> f64 {
    go_fmadd(y, y, go_fmadd(x, x, 0.0)).sqrt()
}

impl Point {
    fn scale(self, scalar: f64) -> Self {
        Self::new(self.x * scalar, self.y * scalar)
    }
}
