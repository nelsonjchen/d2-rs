// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/{layer_zoom,layer_viewport,layer_route_timing,layer_playback}.go.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::LazyLock;

use crate::target::TargetShape;

use super::super::{
    geo::{go_fmadd, go_fmsub},
    svgframe,
};
use super::layer_navigation::Navigation;
use super::layer_pullback::Pullback;
use super::{PlaybackFrame, format_percentage};

pub(super) const WAYPOINT_HOLD_MS: i64 = 250;

#[derive(Clone, Copy)]
pub(super) struct RouteTiming {
    legs: usize,
    movement_ms: i64,
}

impl RouteTiming {
    pub fn new(legs: &[FrameLeg], movement_ms: i64) -> Self {
        Self {
            legs: legs.len(),
            movement_ms: if legs.is_empty() { 0 } else { movement_ms },
        }
    }
    pub(super) fn plan(legs: usize, movement_ms: i64) -> Self {
        if legs == 0 || movement_ms <= 0 {
            return Self {
                legs: 0,
                movement_ms: 0,
            };
        }
        Self { legs, movement_ms }
    }

    pub(super) fn duration_ms(self) -> i64 {
        if self.legs == 0 || self.movement_ms <= 0 {
            return 0;
        }
        self.movement_ms + self.legs.saturating_sub(1) as i64 * WAYPOINT_HOLD_MS
    }

    /// `LayerRouteTiming.Sample`. A non-positive elapsed time stays on the first pose.
    pub(super) fn sample(self, elapsed_ms: f64) -> (usize, f64) {
        if self.legs == 0 || self.movement_ms <= 0 || elapsed_ms <= 0.0 {
            return (0, 0.0);
        }
        let (_, duration) = self.leg(0);
        let index =
            ((elapsed_ms / (duration + WAYPOINT_HOLD_MS as f64)) as usize).min(self.legs - 1);
        let (start, _) = self.leg(index);
        (index, ((elapsed_ms - start) / duration).clamp(0.0, 1.0))
    }

    pub fn leg(self, i: usize) -> (f64, f64) {
        let duration = self.movement_ms as f64 / self.legs as f64;
        (i as f64 * (duration + WAYPOINT_HOLD_MS as f64), duration)
    }
}

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct Rect {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
}

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct Zoom {
    pub portal: Rect,
    pub inward: bool,
}

impl Zoom {
    pub fn new(shape: &TargetShape, inward: bool) -> Self {
        Self {
            portal: Rect {
                x: shape.pos.x,
                y: shape.pos.y,
                width: shape.width,
                height: shape.height,
            },
            inward,
        }
    }

    pub(super) fn poses(self, size: [i64; 2], progress: f64) -> (Pose, Pose) {
        let mut time = progress.clamp(0., 1.);
        if !self.inward {
            time = 1. - time;
        }
        let remaining_pan = 1. - (time / PAN_PHASE).min(1.);
        let pan = go_fmsub(remaining_pan, remaining_pan, 1.);
        let zoom = expo((time - PAN_PHASE) / (1. - PAN_PHASE));
        let child_zoom = if self.inward {
            zoom
        } else {
            expo(1. - progress / SHRINK_PHASE)
        };
        let [width, height] = size.map(|v| v as f64);
        let [cx, cy] = [width / 2., height / 2.];
        let portal = self.portal;
        let fx = portal.x as f64 + portal.width as f64 / 2.;
        let fy = portal.y as f64 + portal.height as f64 / 2.;
        let fill = 1_f64
            .max(width / portal.width as f64)
            .max(height / portal.height as f64);
        let parent_scale = go_fmadd(fill - 1., zoom, 1.);
        let child_scale = child_zoom + (1. - child_zoom) / fill;
        (
            Pose {
                scale: parent_scale,
                dx: go_fmadd(pan, cx - fx, (1. - parent_scale) * fx),
                dy: go_fmadd(pan, cy - fy, (1. - parent_scale) * fy),
                opacity: 1. - zoom,
            },
            Pose {
                scale: child_scale,
                dx: (1. - child_scale) * cx,
                dy: (1. - child_scale) * cy,
                opacity: child_zoom,
            },
        )
    }
}

#[derive(Clone, Copy)]
pub(super) struct FrameLeg {
    pub from: usize,
    pub to: usize,
    pub zoom: Zoom,
}

impl FrameLeg {
    pub fn placed(self, offsets: &[[i64; 2]]) -> Self {
        let mut leg = self;
        let parent = if leg.zoom.inward { leg.from } else { leg.to };
        let [dx, dy] = offsets[parent];
        leg.zoom.portal.x = leg.zoom.portal.x.wrapping_add(dx);
        leg.zoom.portal.y = leg.zoom.portal.y.wrapping_add(dy);
        leg
    }
}

pub(super) type Routes = HashMap<usize, Vec<FrameLeg>>;

#[derive(Clone, Copy)]
pub(super) struct Pose {
    pub scale: f64,
    pub dx: f64,
    pub dy: f64,
    pub opacity: f64,
}

impl Pose {
    pub fn write(self, css: &mut String, at: &str) {
        let scale = number(self.scale, 8);
        write!(
            css,
            "{at}{{transform:matrix({scale},0,0,{scale},{},{});opacity:{}",
            number(self.dx, 8),
            number(self.dy, 8),
            number(self.opacity, 8)
        )
        .unwrap();
    }
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub start: f64,
    pub duration: f64,
    pub total: f64,
}

impl Window {
    pub fn at(self, time: f64) -> String {
        format_percentage(100. * go_fmadd(self.duration, time, self.start) / self.total)
    }
}

pub(super) struct Viewport {
    pub size: [i64; 2],
    pub offsets: Vec<[i64; 2]>,
}

impl Viewport {
    pub fn fit(
        nav: &Navigation<'_>,
        frames: &[PlaybackFrame<'_>],
        svgs: &[Vec<u8>],
        pad: i64,
    ) -> Result<Self, String> {
        let dimensions_error = || "layer animation viewport exceeds the supported range".to_owned();
        let mut bounds = HashMap::new();
        let groups: Vec<_> = (0..frames.len()).map(|i| nav.frame_layer(i)).collect();
        for ((frame, svg), &group) in frames.iter().zip(svgs).zip(&groups).rev() {
            let [left, top, right, bottom] = if let Some(info) = read_viewbox(svg) {
                [info.left, info.top, info.right, info.bottom]
            } else {
                let ((x1, y1), (x2, y2)) = frame.diagram.go_bounding_box()?;
                let left = x1.checked_sub(pad).ok_or_else(dimensions_error)?;
                let top = y1.checked_sub(pad).ok_or_else(dimensions_error)?;
                let right = x2.checked_add(pad).ok_or_else(dimensions_error)?;
                let bottom = y2.checked_add(pad).ok_or_else(dimensions_error)?;
                [
                    left.min(right),
                    top.min(bottom),
                    left.max(right),
                    top.max(bottom),
                ]
            };
            let layer = bounds.entry(group).or_insert([0, 0, 0, 0]);
            let [old_left, old_top, old_right, old_bottom] = *layer;
            if old_left == old_right || old_top == old_bottom {
                *layer = [left, top, right, bottom];
            } else if left < right && top < bottom {
                *layer = [
                    left.min(old_left),
                    top.min(old_top),
                    right.max(old_right),
                    bottom.max(old_bottom),
                ];
            }
        }
        let mut size = [0, 0];
        for [left, top, right, bottom] in bounds.values() {
            size[0] = size[0].max(right.checked_sub(*left).ok_or_else(dimensions_error)?);
            size[1] = size[1].max(bottom.checked_sub(*top).ok_or_else(dimensions_error)?);
        }
        let offsets = groups
            .into_iter()
            .map(|group| {
                let [left, top, right, bottom] = bounds[&group];
                let error = || "layer animation offset exceeds the supported range".to_owned();
                Ok([
                    ((size[0] - (right - left)) / 2)
                        .checked_sub(left)
                        .ok_or_else(error)?,
                    ((size[1] - (bottom - top)) / 2)
                        .checked_sub(top)
                        .ok_or_else(error)?,
                ])
            })
            .collect::<Result<_, String>>()?;
        Ok(Self { size, offsets })
    }
}

pub(super) fn read_viewbox(svg: &[u8]) -> Option<svgframe::Frame> {
    let end = svg.iter().position(|&byte| byte == b'>')?;
    svgframe::read(&String::from_utf8_lossy(&svg[..=end]))
}

const PAN_PHASE: f64 = 0.4;
const SHRINK_PHASE: f64 = 0.5;

fn expo(time: f64) -> f64 {
    if time <= 0. {
        0.
    } else {
        (10. * (time.min(1.) - 1.)).exp2()
    }
}

// strconv's general format uses significant figures and a signed, two-digit exponent.
pub(super) fn number(value: f64, digits: usize) -> String {
    let scientific = format!("{value:.precision$e}", precision = digits - 1);
    let (mantissa, exp) = scientific.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    if !(-4..digits as i32).contains(&exp) {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        return format!("{mantissa}e{exp:+03}");
    }
    let fixed = format!(
        "{value:.precision$}",
        precision = (digits as i32 - exp - 1) as usize
    );
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        fixed
    }
}

fn expo_easing(inward: bool) -> String {
    let stops = (0..=18)
        .map(|i| {
            let time = f64::from(i) / 18.;
            number(
                if inward {
                    expo(time)
                } else {
                    1. - expo(1. - time)
                },
                5,
            )
        })
        .collect::<Vec<_>>();
    format!("linear({})", stops.join(","))
}

static IN_EXPO: LazyLock<String> = LazyLock::new(|| expo_easing(true));
static OUT_EXPO: LazyLock<String> = LazyLock::new(|| expo_easing(false));

pub(super) fn write_zoom(
    css: &mut String,
    zoom: Zoom,
    size: [i64; 2],
    parent: bool,
    window: Window,
    playback: bool,
    clear_filter: bool,
) {
    let (split, first_ease, last_ease) = if zoom.inward {
        (
            PAN_PHASE,
            "cubic-bezier(.333333,.666667,.666667,1)",
            IN_EXPO.as_str(),
        )
    } else {
        let split = if parent { 1. - PAN_PHASE } else { SHRINK_PHASE };
        (
            split,
            OUT_EXPO.as_str(),
            "cubic-bezier(.333333,0,.666667,.333333)",
        )
    };
    let pose_at = |time| {
        let (outer, inner) = zoom.poses(size, time);
        if parent { outer } else { inner }
    };
    for (time, easing) in [(0., first_ease), (split, last_ease), (1., "")] {
        pose_at(time).write(css, &window.at(time));
        if clear_filter {
            css.push_str(";filter:none");
        }
        if !easing.is_empty() {
            write!(css, ";animation-timing-function:{easing}").unwrap();
        }
        css.push('}');
    }
    let mut previous = false;
    for i in 0..=30 {
        let time = f64::from(i) / 30.;
        let visible = pose_at(time).opacity > 0.;
        let next = i < 30 && pose_at(f64::from(i + 1) / 30.).opacity > 0.;
        if i == 0 || i == 30 || visible != previous || visible != next {
            css.push_str(&window.at(time));
            css.push('{');
            write_visibility(css, playback, visible, visible);
            css.push('}');
        }
        previous = visible;
    }
}

pub(super) fn write_visibility(css: &mut String, playback: bool, visible: bool, interactive: bool) {
    css.push_str(match (playback, visible, interactive) {
        (true, _, true) => "pointer-events:inherit;--d2-link-visibility:initial",
        (true, true, false) => "pointer-events:none;--d2-link-visibility:initial",
        (true, false, false) => "pointer-events:none;--d2-link-visibility:hidden",
        (false, true, _) => "visibility:inherit",
        (false, false, _) => "visibility:hidden",
    });
}

enum EventKind {
    Hold(bool),
    Zoom(Zoom, bool),
    Pullback(usize, usize),
}

pub(super) fn write_playback(
    css: &mut String,
    hash: &str,
    durations: &[i64],
    total: i64,
    movement_ms: i64,
    viewport: &Viewport,
    routes: &Routes,
) {
    let mut events = HashMap::<_, Vec<(_, _, EventKind)>>::new();
    for route in routes.values() {
        for leg in route {
            events.entry(leg.from).or_default();
            events.entry(leg.to).or_default();
        }
    }
    let mut pullbacks = HashMap::new();
    let mut start = 0;
    for (i, &duration) in durations.iter().enumerate() {
        if let Some(track) = events.get_mut(&i) {
            track.push((start as f64, 0., EventKind::Hold(true)));
        }
        let end = start + duration;
        if let Some(route) = routes.get(&i) {
            let route: Vec<_> = route
                .iter()
                .map(|leg| leg.placed(&viewport.offsets))
                .collect();
            let timing = RouteTiming::new(&route, movement_ms);
            let travel_start = (end - timing.duration_ms()) as f64;
            if let Some(pullback) = Pullback::new(&route) {
                pullbacks.insert(i, pullback);
                let length = timing.duration_ms() as f64;
                events
                    .get_mut(&i)
                    .unwrap()
                    .push((travel_start, length, EventKind::Pullback(i, 0)));
                for (position, leg) in route.iter().enumerate() {
                    events.get_mut(&leg.to).unwrap().push((
                        travel_start,
                        length,
                        EventKind::Pullback(i, position + 1),
                    ));
                }
            } else {
                for (j, leg) in route.iter().enumerate() {
                    let (leg_start, length) = timing.leg(j);
                    let at = travel_start + leg_start;
                    events.get_mut(&leg.from).unwrap().push((
                        at,
                        length,
                        EventKind::Zoom(leg.zoom, leg.zoom.inward),
                    ));
                    events.get_mut(&leg.to).unwrap().push((
                        at,
                        length,
                        EventKind::Zoom(leg.zoom, !leg.zoom.inward),
                    ));
                }
            }
        } else if end < total
            && let Some(track) = events.get_mut(&i)
        {
            track.push((end as f64, 0., EventKind::Hold(false)));
        }
        start = end;
    }

    css.push_str("@media (prefers-reduced-motion:no-preference){");
    let last = durations.len() - 1;
    let last_visible = if routes.contains_key(&last) { 0 } else { last };
    for i in 0..durations.len() {
        let Some(track) = events.get(&i) else {
            continue;
        };
        let has_pullback = track
            .iter()
            .any(|(_, _, event)| matches!(event, EventKind::Pullback(..)));
        let filter = if has_pullback { ";filter:none" } else { "" };
        let hidden =
            format!("{{opacity:0;pointer-events:none;--d2-link-visibility:hidden{filter}}}");
        let visible = format!(
            "{{opacity:1;transform:none;pointer-events:inherit;--d2-link-visibility:initial{filter}}}"
        );
        write!(css, "@keyframes d2Transition-{hash}-{i}{{0%{hidden}").unwrap();
        for &(start, duration, ref event) in track {
            let window = Window {
                start,
                duration,
                total: total as f64,
            };
            match *event {
                EventKind::Hold(show) => {
                    css.push_str(&window.at(0.));
                    css.push_str(if show { &visible } else { &hidden });
                }
                EventKind::Zoom(zoom, parent) => {
                    write_zoom(css, zoom, viewport.size, parent, window, true, has_pullback)
                }
                EventKind::Pullback(route, position) => {
                    pullbacks[&route].write(css, viewport.size, position, window, true)
                }
            }
        }
        let ending = if i == last_visible { visible } else { hidden };
        write!(css, "100%{ending}}}").unwrap();
    }
    write!(css, "}}@media (prefers-reduced-motion:reduce){{.d2-frame-{hash}{{animation-timing-function:steps(1,jump-end)!important}}}}").unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_viewport_keeps_tween_artwork_in_its_authored_layer() {
        // v0.10.1 d2animate.TestLayerViewportRawGroupAndTween.
        let root = br#"{
            "shapes":[{"width":100,"height":100,"pos":{"x":50,"y":50}}],
            "layers":[{"name":"inner","scenarios":[{"name":"new",
                "tweenDurationMS":50,"tweenFrames":[{}]
            }]}]
        }"#;
        let root = crate::target::TargetDiagram::decode_json(root)
            .unwrap()
            .unwrap();
        let frames = super::super::timeline(&root, 100, true);
        let nav = Navigation::new(&root, &[], &frames);
        let art = [
            b"<g/>".to_vec(),
            br#"<g viewBox="8000 9000 100 150"/>"#.to_vec(),
            br#"<g viewBox="7980 9000 110 200"/>"#.to_vec(),
            br#"<g viewBox="8000 9000 95 120"/>"#.to_vec(),
        ];
        let viewport = Viewport::fit(&nav, &frames, &art, 10).unwrap();
        let ((left, top), (right, bottom)) = root.go_bounding_box().unwrap();
        let (width, height) = (right - left + 20, bottom - top + 20);
        assert_eq!(viewport.size, [width.max(120), height.max(200)]);
        assert_eq!(
            viewport.offsets[1],
            [(viewport.size[0] - 120) / 2 - 7980, -9000]
        );
        assert_eq!(viewport.offsets[1..], [viewport.offsets[1]; 3]);
        assert_eq!(
            viewport.offsets[0],
            [
                (viewport.size[0] - width) / 2 - left + 10,
                (viewport.size[1] - height) / 2 - top + 10,
            ]
        );
    }
}
