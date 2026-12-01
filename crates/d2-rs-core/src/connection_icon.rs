// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
//! Connection-icon clearance shared by grid routing and ELK self-loop labels.
//!
//! Mirrors `d2target.Connection.IconSize`, `HasStaticIcon`, and
//! `MovingIconFootprint.LabelTopLeft` from D2 v0.10.1. Layout connections do
//! not set `MotionTip`, matching `d2exporter.ToConnection` and
//! `d2elklayout.loopLabelConnection`.

use crate::{LabelPosition, Point, Size};

/// Gap between a static connection icon and the label it sits beside.
pub const ICON_LABEL_GAP: f64 = 8.0;
/// Default painted size of an image connection icon, in pixels.
pub const DEFAULT_ICON_SIZE: f64 = 32.0;
const SHAPE_SIZE: f64 = 10.0;
const TALL_SHAPE_SIZE: f64 = 16.0;
const LABEL_PADDING: f64 = 5.0;

/// Artwork that a moving connection icon reserves while its stream is running.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MovingFootprint {
    /// No animation. Label placement stays on the route polyline.
    #[default]
    None,
    /// Circle, or the default dot of an animated stream with no other artwork.
    Circle,
    /// Image icon. The reserved square is the default icon size.
    Image,
    /// Upright square.
    Polygon,
    /// Triangle or diamond. The reserved square includes the tips.
    TallPolygon,
}

impl MovingFootprint {
    /// `MovingIconFootprint.size`, in pixels.
    pub fn size(self) -> f64 {
        match self {
            Self::Circle | Self::Polygon => SHAPE_SIZE,
            Self::TallPolygon => TALL_SHAPE_SIZE,
            Self::Image | Self::None => DEFAULT_ICON_SIZE,
        }
    }
}

/// Painted footprint copied onto a TALA edge.
///
/// `stroke_width` is `Connection.RenderedStrokeWidth`. `insets` are
/// `IconLabelInsets` in authored route order, so a layout that reversed a
/// source-only arrow can reverse the route before applying them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StoredMovingIcon {
    pub footprint: MovingFootprint,
    pub stroke_width: f64,
    pub border_radius: f64,
    pub insets: [f64; 2],
}

/// Parsed `icon.style.animated` value for a connection icon.
///
/// `rate == None` and `duration_ms == 0` is the boolean `true` stream.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ConnectionIconAnimation {
    /// Departures per second, when the author wrote a rate such as `2/s`.
    pub rate: Option<f64>,
    /// Authored trip duration in milliseconds, or zero when unset.
    pub duration_ms: i64,
}

/// `d2graph.ParseConnectionIconAnimation`.
///
/// `Ok(None)` is a successful `false`. Other failures keep Go's error text.
pub fn parse_connection_icon_animation(
    value: &str,
) -> Result<Option<ConnectionIconAnimation>, String> {
    if let Some(enabled) = parse_go_bool(value) {
        return Ok(enabled.then_some(ConnectionIconAnimation::default()));
    }
    let value = value.trim();
    if let Some(number) = value.strip_suffix("/s")
        && number
            .trim_start_matches(['0', '1', '2', '3', '4', '5', '6', '7', '8', '9', '.'])
            .is_empty()
        && let Ok(rate) = number.parse::<f64>()
        && (rate != 0.0 || number.trim_start_matches(['0', '.']).is_empty())
    {
        return Ok(Some(ConnectionIconAnimation {
            rate: Some(rate),
            duration_ms: 0,
        }));
    }
    if let Some(number) = value.strip_suffix("ms") {
        const MAX_MS: u64 = (i64::MAX / 1_000_000) as u64;
        // ParseUint rejects an empty suffix and a leading sign. A non-empty
        // digit string that does not fit, or that is 0 or above maxMS, is the
        // range error. Everything else falls through to the syntax error.
        if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
            match number.parse::<u64>() {
                Ok(ms) if (1..=MAX_MS).contains(&ms) => {
                    return Ok(Some(ConnectionIconAnimation {
                        rate: None,
                        duration_ms: ms as i64,
                    }));
                }
                _ => {
                    return Err(format!(
                        "connection icon.style.animated trip duration must be between 1ms and {MAX_MS}ms"
                    ));
                }
            }
        }
    }
    Err("connection icon.style.animated expects true, false, a non-negative rate such as 2/s, or a positive whole-millisecond duration such as 200ms".to_string())
}

fn parse_go_bool(value: &str) -> Option<bool> {
    match value {
        "1" | "t" | "T" | "TRUE" | "true" | "True" => Some(true),
        "0" | "f" | "F" | "FALSE" | "false" | "False" => Some(false),
        _ => None,
    }
}

/// Icon fields layout reads from a measured edge.
#[derive(Clone, Copy, Debug, Default)]
pub struct ConnectionIcon<'a> {
    /// Non-empty icon URL.
    pub url: Option<&'a str>,
    /// Authored `icon.shape`, when the compiler stored one.
    pub shape: Option<&'a str>,
    /// Authored icon animation, including a bare `true`.
    pub animation: Option<ConnectionIconAnimation>,
}

impl<'a> ConnectionIcon<'a> {
    /// `d2graph.Edge.HasIcon`, including the default dot of an animated stream.
    pub fn has_icon(self) -> bool {
        self.url.is_some() || self.shape.is_some() || self.animation.is_some()
    }

    /// `d2target.Connection.HasStaticIcon`.
    pub fn has_static_icon(self) -> bool {
        self.animation.is_none() && (self.url.is_some() || self.shape.is_some())
    }

    /// `d2target.Connection.IconSize`.
    pub fn size(self) -> f64 {
        self.icon_footprint().size()
    }

    /// `d2target.Connection.MovingIconFootprint`.
    pub fn moving_footprint(self) -> MovingFootprint {
        if self.animation.is_none() {
            MovingFootprint::None
        } else {
            self.icon_footprint()
        }
    }

    fn icon_footprint(self) -> MovingFootprint {
        if self.url.is_some() {
            return MovingFootprint::Image;
        }
        match self.shape {
            Some("triangle" | "diamond") => return MovingFootprint::TallPolygon,
            Some("square") => return MovingFootprint::Polygon,
            Some("circle") => return MovingFootprint::Circle,
            _ => {}
        }
        if self.animation.is_some() {
            MovingFootprint::Circle
        } else {
            MovingFootprint::None
        }
    }
}

/// Distances that trim a painted centerline, from `Connection.EndpointInsets`.
pub fn endpoint_insets(
    stroke: f64,
    src_stroke: f64,
    dst_stroke: f64,
    src_arrow: bool,
    dst_arrow: bool,
) -> [f64; 2] {
    let mut src = (stroke + src_stroke) / 2.0;
    let mut dst = (stroke + dst_stroke) / 2.0;
    if src_arrow {
        src += stroke;
    }
    if dst_arrow {
        dst += stroke;
    }
    [src, dst]
}

/// `Connection.GetLabelTopLeft` for a layout connection.
///
/// `insets` are `IconLabelInsets`. Callers pass zeros unless the icon is
/// animated and the label is non-empty, matching `ToConnection`.
pub fn label_top_left(
    route: &[Point],
    position: LabelPosition,
    stroke_width: f64,
    percentage: f64,
    size: Size,
    footprint: MovingFootprint,
    border_radius: f64,
    curve: bool,
    insets: [f64; 2],
) -> Option<Point> {
    let top_left = crate::route_label::top_left(route, position, stroke_width, percentage, size)?;
    if footprint == MovingFootprint::None || on_edge(position) {
        return Some(top_left);
    }
    let fraction = route_fraction(position, percentage)?;
    let (_, segment) =
        crate::route_label::point_at_distance(route, fraction * crate::route_label::length(route))?;
    let start = route[segment];
    let end = route[segment + 1];
    let (mut nx, mut ny) = unit_normal(start, end);
    if matches!(
        position,
        LabelPosition::OutsideTopLeft
            | LabelPosition::OutsideTopCenter
            | LabelPosition::OutsideTopRight
            | LabelPosition::UnlockedTop
    ) {
        nx = -nx;
        ny = -ny;
    }
    let half_icon = footprint.size() / 2.0;
    let extent = |x: f64, y: f64| {
        let (x, y) = (x.abs(), y.abs());
        let mut radius = half_icon;
        if footprint != MovingFootprint::Circle {
            radius *= x + y;
        }
        (size.width / 2.0 + 2.0) * x
            + size.height / 2.0 * y
            + radius.max(stroke_width / 2.0)
            + LABEL_PADDING
    };
    let mut top_left = top_left;
    let cx = top_left.x + size.width / 2.0;
    let cy = top_left.y + size.height / 2.0;
    let normal_gap = extent(nx, ny) - ((cx - start.x) * nx + (cy - start.y) * ny);
    if normal_gap > 0.0 {
        top_left.x += nx * normal_gap;
        top_left.y += ny * normal_gap;
    }
    if route.len() == 2 {
        return Some(top_left);
    }
    let center = Point {
        x: top_left.x + size.width / 2.0,
        y: top_left.y + size.height / 2.0,
    };
    let (src_adj, dst_adj) = arrowhead_adjustments(route, insets);
    let path = icon_motion_points(route, curve, border_radius, src_adj, dst_adj);
    let mut direction = Point { x: nx, y: ny };
    let mut distance = first_icon_clearance(&path, center, direction, extent);
    if distance > 0.0 {
        for tangent in [Point { x: -ny, y: nx }, Point { x: ny, y: -nx }] {
            let slide = first_icon_clearance(&path, center, tangent, extent);
            if slide < distance {
                distance = slide;
                direction = tangent;
            }
        }
        top_left.x += direction.x * distance;
        top_left.y += direction.y * distance;
    }
    Some(top_left)
}

fn on_edge(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::InsideMiddleLeft
            | LabelPosition::InsideMiddleCenter
            | LabelPosition::InsideMiddleRight
            | LabelPosition::UnlockedMiddle
    )
}

/// `label.Position.IsOnEdge`. On-edge captions are not shifted for a moving icon.
pub fn position_is_on_edge(position: LabelPosition) -> bool {
    on_edge(position)
}

fn route_fraction(position: LabelPosition, percentage: f64) -> Option<f64> {
    Some(match position {
        LabelPosition::InsideMiddleLeft
        | LabelPosition::OutsideTopLeft
        | LabelPosition::OutsideBottomLeft => 0.25,
        LabelPosition::InsideMiddleCenter
        | LabelPosition::OutsideTopCenter
        | LabelPosition::OutsideBottomCenter => 0.5,
        LabelPosition::InsideMiddleRight
        | LabelPosition::OutsideTopRight
        | LabelPosition::OutsideBottomRight => 0.75,
        LabelPosition::UnlockedTop
        | LabelPosition::UnlockedMiddle
        | LabelPosition::UnlockedBottom => percentage,
        _ => return None,
    })
}

fn unit_normal(start: Point, end: Point) -> (f64, f64) {
    let length = euclidean(start, end);
    ((start.y - end.y) / length, (end.x - start.x) / length)
}

fn euclidean(start: Point, end: Point) -> f64 {
    if start.x == end.x {
        (start.y - end.y).abs()
    } else if start.y == end.y {
        (start.x - end.x).abs()
    } else {
        let dx = start.x - end.x;
        let dy = start.y - end.y;
        (dx * dx + dy * dy).sqrt()
    }
}

fn arrowhead_adjustments(route: &[Point], insets: [f64; 2]) -> (Point, Point) {
    let last = route.len() - 1;
    (
        inset_toward(route[1], route[0], insets[0]),
        inset_toward(route[last - 1], route[last], insets[1]),
    )
}

fn inset_toward(from: Point, to: Point, distance: f64) -> Point {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length = (dx * dx + dy * dy).sqrt();
    if length == 0.0 {
        return Point::default();
    }
    Point {
        x: dx / length * -distance,
        y: dy / length * -distance,
    }
}

enum PathCommand {
    End(Point),
    Cubic {
        control1: Point,
        control2: Point,
        end: Point,
    },
}

fn icon_motion_points(
    route: &[Point],
    curve: bool,
    border_radius: f64,
    src_adj: Point,
    dst_adj: Point,
) -> Vec<Point> {
    let mut path = Vec::new();
    let mut previous = Point::default();
    for command in path_commands(route, curve, border_radius, src_adj, dst_adj) {
        match command {
            PathCommand::Cubic {
                control1,
                control2,
                end,
            } => {
                flatten_icon_cubic(previous, control1, control2, end, 0, &mut path);
            }
            PathCommand::End(end) => push_motion_point(&mut path, end),
        }
        previous = match command {
            PathCommand::End(end) | PathCommand::Cubic { end, .. } => end,
        };
    }
    path
}

fn push_motion_point(path: &mut Vec<Point>, point: Point) {
    if path.last().is_none_or(|last| *last != point) {
        path.push(point);
    }
}

fn path_commands(
    route: &[Point],
    curve: bool,
    border_radius: f64,
    src_adj: Point,
    dst_adj: Point,
) -> Vec<PathCommand> {
    let last = route.len() - 1;
    let start = Point {
        x: route[0].x + src_adj.x,
        y: route[0].y + src_adj.y,
    };
    let end = Point {
        x: route[last].x + dst_adj.x,
        y: route[last].y + dst_adj.y,
    };
    let mut commands = vec![PathCommand::End(start)];
    if curve {
        let mut index = 1;
        while index + 2 < route.len() {
            let mut point = route[index + 2];
            if index + 2 == last {
                point = end;
            }
            commands.push(PathCommand::Cubic {
                control1: route[index],
                control2: route[index + 1],
                end: point,
            });
            index += 3;
        }
        return commands;
    }
    let mut index = 1;
    while index < last {
        let prev = route[index - 1];
        let corner = route[index];
        let next = route[index + 1];
        if prev == corner || corner == next {
            commands.push(PathCommand::End(corner));
            index += 1;
            continue;
        }
        let units = border_radius.min(euclidean(corner, next) / 2.0);
        let approach = scaled_unit(prev, corner, units);
        let leave = scaled_unit(corner, next, units);
        let line_end = Point {
            x: corner.x - approach.x,
            y: corner.y - approach.y,
        };
        commands.push(PathCommand::End(line_end));
        if units < border_radius && index < last - 1 {
            if next == route[index + 2] {
                index += 1;
                continue;
            }
            index += 1;
            let leave = scaled_unit(next, route[index + 1], units);
            commands.push(PathCommand::Cubic {
                control1: Point {
                    x: corner.x + approach.x,
                    y: corner.y + approach.y,
                },
                control2: Point {
                    x: next.x - leave.x,
                    y: next.y - leave.y,
                },
                end: Point {
                    x: next.x + leave.x,
                    y: next.y + leave.y,
                },
            });
        } else {
            commands.push(PathCommand::Cubic {
                control1: line_end,
                control2: corner,
                end: Point {
                    x: corner.x + leave.x,
                    y: corner.y + leave.y,
                },
            });
        }
        index += 1;
    }
    commands.push(PathCommand::End(end));
    commands
}

fn scaled_unit(from: Point, to: Point, scale: f64) -> Point {
    let dx = to.x - from.x;
    let dy = to.y - from.y;
    let length = (dx * dx + dy * dy).sqrt();
    Point {
        x: dx / length * scale,
        y: dy / length * scale,
    }
}

fn flatten_icon_cubic(a: Point, b: Point, c: Point, d: Point, depth: i32, path: &mut Vec<Point>) {
    let chord = (a.x - d.x).hypot(a.y - d.y);
    let polygon =
        (a.x - b.x).hypot(a.y - b.y) + (b.x - c.x).hypot(b.y - c.y) + (c.x - d.x).hypot(c.y - d.y);
    let flat =
        |q: Point| ((q.x - a.x) * (d.y - a.y) - (q.y - a.y) * (d.x - a.x)).abs() <= 0.2 * chord;
    if depth == 8 || polygon - chord <= 0.04 && flat(b) && flat(c) {
        push_motion_point(path, d);
        return;
    }
    let mid = |p: Point, q: Point| Point {
        x: (p.x + q.x) / 2.0,
        y: (p.y + q.y) / 2.0,
    };
    let ab = mid(a, b);
    let bc = mid(b, c);
    let cd = mid(c, d);
    let abc = mid(ab, bc);
    let bcd = mid(bc, cd);
    let center = mid(abc, bcd);
    flatten_icon_cubic(a, ab, abc, center, depth + 1, path);
    flatten_icon_cubic(center, bcd, cd, d, depth + 1, path);
}

fn first_icon_clearance(
    path: &[Point],
    center: Point,
    direction: Point,
    extent: impl Fn(f64, f64) -> f64,
) -> f64 {
    struct Interval {
        start: f64,
        end: f64,
    }
    let mut later = Vec::new();
    let mut shift = 0.0;
    for window in path.windows(2) {
        let Some((lo, hi)) = segment_interval(window[0], window[1], center, direction, &extent)
        else {
            continue;
        };
        if lo <= shift {
            shift = shift.max(hi);
        } else {
            later.push(Interval { start: lo, end: hi });
        }
    }
    if shift > 0.0 && !later.is_empty() {
        later.sort_by(|a, b| a.start.total_cmp(&b.start));
        for blocked in later {
            if blocked.start > shift {
                break;
            }
            shift = shift.max(blocked.end);
        }
    }
    shift
}

fn segment_interval(
    p: Point,
    q: Point,
    center: Point,
    direction: Point,
    extent: &impl Fn(f64, f64) -> f64,
) -> Option<(f64, f64)> {
    let mut lo: f64 = 0.0;
    let mut hi: f64 = f64::INFINITY;
    let mut clip = |x: f64, y: f64| -> bool {
        let from = (p.x - center.x) * x + (p.y - center.y) * y;
        let to = (q.x - center.x) * x + (q.y - center.y) * y;
        let radius = extent(x, y);
        let left = from.min(to) - radius;
        let right = from.max(to) + radius;
        let speed = direction.x * x + direction.y * y;
        if speed.abs() < 1e-12 {
            return left < -1e-9 && right > 1e-9;
        }
        let t0 = left / speed;
        let t1 = right / speed;
        lo = lo.max(t0.min(t1));
        hi = hi.min(t0.max(t1));
        lo < hi
    };
    if !clip(1.0, 0.0) || !clip(0.0, 1.0) {
        return None;
    }
    let (nx, ny) = unit_normal(p, q);
    if !clip(nx, ny) {
        return None;
    }
    Some((lo, hi))
}

#[cfg(test)]
mod tests {
    use super::{
        ConnectionIcon, ConnectionIconAnimation, MovingFootprint, endpoint_insets, label_top_left,
        parse_connection_icon_animation,
    };
    use crate::{LabelPosition, Point, Size};

    fn icon(shape: Option<&str>, animated: bool) -> ConnectionIcon<'_> {
        ConnectionIcon {
            url: None,
            shape,
            animation: animated.then_some(ConnectionIconAnimation::default()),
        }
    }

    #[test]
    fn icon_size_follows_shape_and_animation() {
        assert_eq!(icon(Some("square"), false).size(), 10.0);
        assert_eq!(icon(Some("triangle"), false).size(), 16.0);
        assert_eq!(icon(Some("diamond"), true).size(), 16.0);
        assert!(icon(Some("diamond"), true).moving_footprint() == MovingFootprint::TallPolygon);
        assert!(!icon(Some("diamond"), true).has_static_icon());
        assert!(icon(None, true).has_icon());
        assert_eq!(icon(None, true).size(), 10.0);
        assert_eq!(
            ConnectionIcon {
                url: Some("./image.svg"),
                shape: None,
                animation: None,
            }
            .size(),
            32.0
        );
    }

    #[test]
    fn animated_label_top_left_matches_go_v0_10_1() {
        // d2target.Connection.GetLabelTopLeft, printed from the pinned v0.10.1
        // module. Stroke 2, border radius 10, destination arrow, endpoint
        // strokes 2. Inside labels are on-edge and do not move.
        let route = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 0.0, y: -80.0 },
            Point { x: 120.0, y: -80.0 },
            Point { x: 120.0, y: 0.0 },
        ];
        let size = Size {
            width: 40.0,
            height: 16.0,
        };
        let insets = endpoint_insets(2.0, 2.0, 2.0, false, true);
        let shifted = label_top_left(
            &route,
            LabelPosition::OutsideTopCenter,
            2.0,
            0.0,
            size,
            MovingFootprint::Circle,
            10.0,
            false,
            insets,
        )
        .unwrap();
        assert!((shifted.x - 40.0).abs() < 1e-9);
        assert!((shifted.y - -106.0).abs() < 1e-9);

        let inside = label_top_left(
            &route,
            LabelPosition::InsideMiddleCenter,
            2.0,
            0.0,
            size,
            MovingFootprint::Circle,
            10.0,
            false,
            insets,
        )
        .unwrap();
        assert!((inside.x - 40.0).abs() < 1e-9 && (inside.y - -88.0).abs() < 1e-9);

        let diamond = label_top_left(
            &route,
            LabelPosition::OutsideBottomLeft,
            2.0,
            0.0,
            size,
            MovingFootprint::TallPolygon,
            10.0,
            false,
            insets,
        )
        .unwrap();
        assert!((diamond.x - 15.0).abs() < 1e-9);
        assert!((diamond.y - -61.750621894395508).abs() < 1e-9);

        let straight = [Point { x: 0.0, y: 0.0 }, Point { x: 200.0, y: 0.0 }];
        let straight = label_top_left(
            &straight,
            LabelPosition::OutsideTopCenter,
            2.0,
            0.0,
            Size {
                width: 30.0,
                height: 12.0,
            },
            MovingFootprint::Circle,
            10.0,
            false,
            insets,
        )
        .unwrap();
        assert!((straight.x - 85.0).abs() < 1e-9 && (straight.y - -22.0).abs() < 1e-9);
    }

    #[test]
    fn parses_connection_icon_animation_like_go() {
        assert_eq!(parse_connection_icon_animation("false").unwrap(), None);
        assert_eq!(
            parse_connection_icon_animation("true").unwrap(),
            Some(ConnectionIconAnimation::default())
        );
        assert_eq!(
            parse_connection_icon_animation("2/s")
                .unwrap()
                .unwrap()
                .rate,
            Some(2.0)
        );
        assert_eq!(
            parse_connection_icon_animation("200ms")
                .unwrap()
                .unwrap()
                .duration_ms,
            200
        );
        let zero = parse_connection_icon_animation("0ms").unwrap_err();
        assert!(zero.contains("between 1ms"), "{zero}");
        let syntax = parse_connection_icon_animation("ms").unwrap_err();
        assert!(syntax.contains("expects"), "{syntax}");
        let signed = parse_connection_icon_animation("+1ms").unwrap_err();
        assert!(signed.contains("expects"), "{signed}");
    }
}
