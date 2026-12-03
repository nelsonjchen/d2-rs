// SPDX-License-Identifier: MPL-2.0
//! Board-local departures from d2animate/icon_timeline.go and timeline.go.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::super::connection_icons::{
    IconMotionPath, IconSchedule, IconTrip, MAX_MOVING_ICONS, icon_motion_path,
};
use super::super::geo::go_format_v;
use super::PlaybackFrame;
use super::layer_navigation::{LayerSlot, Navigation};
use super::{layer_camera, layer_links};
use crate::target::{TargetDiagram, TargetIconAnimation};

pub type Schedules<'a> = HashMap<&'a str, IconSchedule>;

const TIME_EPSILON: f64 = 1e-10;

fn has_streams(frames: &[PlaybackFrame<'_>]) -> bool {
    frames
        .iter()
        .any(|frame| !frame.tween_sample && frame.diagram.has_icon_animation())
}

/// Board-local schedules for a finite scene timeline. An exact board can
/// also be visited by a camera leg at time zero or held during its departure.
pub fn plan_scenes<'a>(
    root: &'a TargetDiagram,
    frames: &[PlaybackFrame<'a>],
    zoom_ms: i64,
) -> Vec<Option<Schedules<'a>>> {
    if frames.len() < 2 || !has_streams(frames) {
        return Vec::new();
    }
    plan_pictures(root, frames, Clock::Scene { zoom_ms })
        .expect("finite playback does not validate a repeating icon loop")
}

pub(super) fn plan<'a>(
    root: &'a TargetDiagram,
    board_path: &[String],
    frames: &[PlaybackFrame<'a>],
    movement_ms: i64,
) -> Result<Vec<Option<Schedules<'a>>>, String> {
    // One drawable picture runs its own continuous connection clocks.
    if frames.len() < 2 || !has_streams(frames) {
        return Ok(Vec::new());
    }
    if !(0..=d2_rs_language::compiler::MAX_TWEEN_DURATION_MS).contains(&movement_ms) {
        return Err(format!("invalid layer transition duration {movement_ms}ms"));
    }
    let mut nav = layer_links::has_links(frames).then(|| Navigation::new(root, board_path, frames));
    let routes = nav
        .as_ref()
        .filter(|_| movement_ms > 0)
        .map_or_else(layer_camera::Routes::new, |nav| nav.playback_routes(frames));
    let mut boundaries = Vec::with_capacity(frames.len() + 1);
    boundaries.push(0i64);
    for (i, frame) in frames.iter().enumerate() {
        let hold = routes.get(&i).map_or(frame.duration_ms, |route| {
            frame
                .duration_ms
                .max(layer_camera::RouteTiming::new(route, movement_ms).duration_ms())
        });
        boundaries.push(
            boundaries[i]
                .checked_add(hold)
                .ok_or("animation duration exceeds the supported range")?,
        );
    }
    let total = boundaries[frames.len()];
    let mut fixed_layers = vec![false; frames.len()];
    if let Some(nav) = &mut nav {
        let links = layer_links::planned_links(nav, frames, movement_ms);
        let slots = layer_links::slots(nav, frames, &links);
        for link in links {
            if link.sequence(&slots).is_none() {
                fixed_layers[link.to] = true;
            }
        }
    }

    plan_pictures(
        root,
        frames,
        Clock::Svg {
            boundaries: &boundaries,
            fixed_layers: &fixed_layers,
            total,
        },
    )
}

fn plan_pictures<'a>(
    root: &'a TargetDiagram,
    frames: &[PlaybackFrame<'a>],
    clock: Clock<'_>,
) -> Result<Vec<Option<Schedules<'a>>>, String> {
    let mut timeline = Timeline {
        frames,
        clock,
        pictures: Vec::with_capacity(frames.len()),
        last: None,
        last_scenario_parent: None,
        streams: HashMap::new(),
        duration: 0.0,
    };
    timeline.visit(root, None, None)?;
    Ok(timeline.pictures)
}

enum Clock<'a> {
    Svg {
        boundaries: &'a [i64],
        fixed_layers: &'a [bool],
        total: i64,
    },
    Scene {
        zoom_ms: i64,
    },
}

struct Timeline<'a, 'f> {
    frames: &'f [PlaybackFrame<'a>],
    clock: Clock<'f>,
    pictures: Vec<Option<Schedules<'a>>>,
    last: Option<&'a TargetDiagram>,
    last_scenario_parent: Option<&'a TargetDiagram>,
    streams: HashMap<&'a str, Stream<'a>>,
    duration: f64,
}

fn same_board(a: Option<&TargetDiagram>, b: Option<&TargetDiagram>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if std::ptr::eq(a, b))
}

impl<'a> Timeline<'a, '_> {
    fn visit(
        &mut self,
        board: &'a TargetDiagram,
        step_predecessor: Option<&TargetDiagram>,
        scenario_parent: Option<&'a TargetDiagram>,
    ) -> Result<(), String> {
        if !board.is_folder_only {
            let step = same_board(self.last, step_predecessor);
            let scenario = same_board(self.last, scenario_parent)
                || same_board(self.last_scenario_parent, scenario_parent);
            self.append(board, step, scenario)?;
            self.last = Some(board);
            self.last_scenario_parent = scenario_parent;
        }
        for layer in board.layers() {
            self.visit(layer, None, None)?;
        }
        for scenario in board.scenarios() {
            self.visit(scenario, None, Some(board))?;
        }
        let mut previous = board;
        for step in board.steps() {
            self.visit(step, Some(previous), None)?;
            previous = step;
        }
        Ok(())
    }

    fn append(
        &mut self,
        board: &'a TargetDiagram,
        step: bool,
        scenario: bool,
    ) -> Result<(), String> {
        let start = self.pictures.len();
        let matching = self.frames[start..]
            .iter()
            .position(|frame| !frame.tween_sample);
        let Some(end) = matching
            .map(|n| start + n)
            .filter(|&end| std::ptr::eq(self.frames[end].diagram, board))
        else {
            return Ok(());
        };
        let duration = self.frames[end].elapsed_ms + self.frames[end].duration_ms;
        // Build only boards that declare moving icons.
        let mut shapes = None;
        let mut streams = HashMap::new();
        for edge in board.connections_slice() {
            let Some(animation) = &edge.icon_animation else {
                continue;
            };
            let shapes = shapes.get_or_insert_with(|| {
                board
                    .shapes_slice()
                    .iter()
                    .map(|shape| (shape.id.as_str(), shape))
                    .collect()
            });
            let path = icon_motion_path(edge, shapes);
            let transit = path.transit_duration(animation.duration_ms);
            let mut stream = Stream {
                animation,
                transit,
                default_transit: path.default_transit(),
                period: IconMotionPath::launch_period(transit, animation.rate.map(|rate| rate.0)),
                first: 0.0,
                carried: Vec::new(),
            };
            if let Clock::Svg { total, .. } = self.clock {
                validate_loop(edge, animation, stream.period, total)?;
            }
            let linked = step || scenario && animation.previous_id.is_some();
            let previous_id = animation.previous_id.as_deref().unwrap_or(&edge.id);
            if linked {
                if !previous_id.is_empty()
                    && let Some(previous) = self.streams.get(previous_id)
                {
                    stream.carried = previous.flights(self.duration);
                    if stream.period.is_finite() && previous.period.is_finite() {
                        stream.first =
                            previous.next_launch(self.duration) / previous.period * stream.period;
                    }
                    stream.admit_departures();
                }
            } else {
                for i in 1..MAX_MOVING_ICONS {
                    let age = i as f64 * stream.period;
                    if age >= stream.transit {
                        break;
                    }
                    stream.carried.push(Flight {
                        progress: age / stream.transit,
                        animation,
                    });
                }
            }
            streams.insert(edge.id.as_str(), stream);
        }
        self.streams = streams;
        self.duration = duration as f64 / 1000.0;
        let active = self
            .streams
            .values()
            .any(|stream| !stream.carried.is_empty() || stream.period.is_finite());
        for i in start..=end {
            let picture = active.then(|| self.picture(i));
            self.pictures.push(picture);
        }
        Ok(())
    }

    fn picture(&self, i: usize) -> Schedules<'a> {
        let frame = self.frames[i];
        let (elapsed_ms, start_ms, duration_ms, film_ms, fixed_layer) = match self.clock {
            Clock::Svg {
                boundaries,
                fixed_layers,
                total,
            } => (
                frame.elapsed_ms,
                boundaries[i],
                boundaries[i + 1] - boundaries[i],
                total,
                fixed_layers[i],
            ),
            Clock::Scene { zoom_ms } => {
                let (start, duration) = if !frame.tween_sample && zoom_ms > 0 {
                    (0, frame.elapsed_ms + frame.duration_ms.max(zoom_ms))
                } else {
                    (frame.elapsed_ms, frame.duration_ms)
                };
                (start, start, duration, start + duration, false)
            }
        };
        let elapsed = elapsed_ms as f64 / 1000.0;
        self.streams
            .iter()
            .filter(|(_, stream)| stream.transit > 0.0)
            .map(|(&id, stream)| {
                let carried = stream
                    .flights(elapsed)
                    .into_iter()
                    .map(|f| IconTrip {
                        progress: f.progress,
                        transit: f.transit(stream),
                    })
                    .collect();
                (
                    id,
                    IconSchedule {
                        fixed_layer,
                        start_ms,
                        duration_ms,
                        film_ms,
                        transit: stream.transit,
                        first: stream.next_launch(elapsed),
                        period: stream.period,
                        carried,
                    },
                )
            })
            .collect()
    }
}

fn visible_stream(edge: &crate::target::TargetConnection) -> bool {
    edge.opacity.0 > 0.0
        && (edge.icon.is_some()
            || edge.stroke.is_empty()
            || super::super::color::is_gradient(&edge.stroke)
            || super::super::connection::paint_visible(&edge.stroke))
}

fn validate_loop(
    edge: &crate::target::TargetConnection,
    animation: &TargetIconAnimation,
    period: f64,
    total: i64,
) -> Result<(), String> {
    let loop_seconds = total as f64 / 1000.0;
    let explicit_period = animation
        .rate
        .map_or(animation.duration_ms > 0, |rate| rate.0 > 0.0);
    if explicit_period
        && period.is_finite()
        && period > loop_seconds.next_up()
        && visible_stream(edge)
    {
        let value = animation.rate.map_or_else(
            || format!("{}ms", animation.duration_ms),
            |rate| format!("{}/s", go_format_v(rate.0)),
        );
        return Err(format!(
            "connection {} with icon.style.animated {value} needs an animation loop of at least {}s (got {}s)",
            d2_rs_core::quote_go_bytes(edge.id.as_bytes()),
            go_format_v(period),
            go_format_v(loop_seconds)
        ));
    }
    Ok(())
}

/// The departure periods the author explicitly requested, in connection order.
fn explicit_loop_periods(
    board: &TargetDiagram,
) -> impl Iterator<Item = (&crate::target::TargetConnection, f64)> {
    let mut shapes = None;
    board.connections_slice().iter().filter_map(move |edge| {
        let animation = edge.icon_animation.as_ref()?;
        if !visible_stream(edge)
            || !animation
                .rate
                .map_or(animation.duration_ms > 0, |rate| rate.0 > 0.0)
        {
            return None;
        }
        let shapes = shapes.get_or_insert_with(|| {
            board
                .shapes_slice()
                .iter()
                .map(|shape| (shape.id.as_str(), shape))
                .collect()
        });
        let path = icon_motion_path(edge, shapes);
        let transit = path.transit_duration(animation.duration_ms);
        let period = IconMotionPath::launch_period(transit, animation.rate.map(|rate| rate.0));
        period.is_finite().then_some((edge, period))
    })
}

pub fn longest_explicit_period(board: &TargetDiagram) -> f64 {
    explicit_loop_periods(board)
        .map(|(_, period)| period)
        .fold(0.0, f64::max)
}

pub fn validate_loop_duration(board: &TargetDiagram, total_ms: i64) -> Result<(), String> {
    for (edge, period) in explicit_loop_periods(board) {
        validate_loop(
            edge,
            edge.icon_animation.as_ref().expect("explicit period"),
            period,
            total_ms,
        )?;
    }
    Ok(())
}

/// End of visible motion on the board's clock, rounded up to a millisecond.
/// A stream with scheduled departures can keep changing for the whole pose.
pub fn moving_until_ms(board: &TargetDiagram, schedules: Option<&Schedules<'_>>) -> i64 {
    let mut shapes = None;
    let mut end_ms = 0.0_f64;
    for edge in board.connections_slice() {
        let Some(animation) = &edge.icon_animation else {
            continue;
        };
        if !visible_stream(edge) {
            continue;
        }
        if let Some(schedules) = schedules {
            if let Some(schedule) = schedules.get(edge.id.as_str()) {
                if schedule.period.is_finite()
                    && schedule.first < schedule.duration_ms as f64 / 1000.0
                {
                    return i64::MAX;
                }
                for trip in &schedule.carried {
                    end_ms = end_ms.max(
                        schedule.start_ms as f64 + (1.0 - trip.progress) * trip.transit * 1000.0,
                    );
                }
            }
        } else {
            let shapes = shapes.get_or_insert_with(|| {
                board
                    .shapes_slice()
                    .iter()
                    .map(|shape| (shape.id.as_str(), shape))
                    .collect()
            });
            let path = icon_motion_path(edge, shapes);
            let transit = path.transit_duration(animation.duration_ms);
            if IconMotionPath::launch_period(transit, animation.rate.map(|rate| rate.0)).is_finite()
            {
                return i64::MAX;
            }
        }
    }
    end_ms.ceil() as i64
}

struct Stream<'a> {
    animation: &'a TargetIconAnimation,
    transit: f64,
    default_transit: f64,
    period: f64,
    first: f64,
    carried: Vec<Flight<'a>>,
}

#[derive(Clone, Copy)]
struct Flight<'a> {
    progress: f64,
    animation: &'a TargetIconAnimation,
}

impl Flight<'_> {
    fn transit(self, stream: &Stream<'_>) -> f64 {
        if self.animation.duration_ms > 0 {
            self.animation.duration_ms as f64 / 1000.0
        } else {
            stream.default_transit
        }
    }

    fn remaining(self, stream: &Stream<'_>) -> f64 {
        (1.0 - self.progress) * self.transit(stream)
    }
}

impl<'a> Stream<'a> {
    fn next_launch(&self, at: f64) -> f64 {
        if !self.period.is_finite() {
            return f64::INFINITY;
        }
        if at <= self.first {
            return self.first - at;
        }
        let age = (at - self.first) % self.period;
        if age < TIME_EPSILON || self.period - age < TIME_EPSILON {
            0.0
        } else {
            self.period - age
        }
    }

    fn flights(&self, time: f64) -> Vec<Flight<'a>> {
        if self.transit <= 0.0 {
            return Vec::new();
        }
        let mut output: Vec<_> = self
            .carried
            .iter()
            .copied()
            .filter_map(|mut flight| {
                if time + TIME_EPSILON >= flight.remaining(self) {
                    return None;
                }
                flight.progress += time / flight.transit(self);
                Some(flight)
            })
            .collect();
        if !self.period.is_finite() || time + TIME_EPSILON < self.first {
            return output;
        }
        let since = (time - self.first).max(0.0);
        let mut last_age = since % self.period;
        if self.period - last_age < TIME_EPSILON || last_age < TIME_EPSILON {
            // The next frame owns the departure at the boundary.
            last_age = self.period;
        }
        for i in 0..MAX_MOVING_ICONS {
            let age = d2_rs_core::go_fmadd(i as f64, self.period, last_age);
            if age > since + TIME_EPSILON || age >= self.transit {
                break;
            }
            output.push(Flight {
                progress: age / self.transit,
                animation: self.animation,
            });
        }
        if output.len() > MAX_MOVING_ICONS {
            output.drain(..output.len() - MAX_MOVING_ICONS);
        }
        output
    }

    fn admit_departures(&mut self) {
        if !self.period.is_finite() {
            return;
        }
        if self.animation.rate.is_none() {
            self.first = self
                .carried
                .iter()
                .map(|&flight| flight.remaining(self))
                .fold(0.0, f64::max);
            return;
        }
        let free = MAX_MOVING_ICONS - self.carried.len();
        let slots = MAX_MOVING_ICONS.min((self.transit / self.period).ceil() as usize);
        if slots > free {
            let mut arrivals: Vec<_> = self
                .carried
                .iter()
                .map(|&flight| flight.remaining(self))
                .collect();
            arrivals.sort_unstable_by(f64::total_cmp);
            for slot in free..slots {
                self.first = self.first.max(d2_rs_core::go_fmsub(
                    slot as f64,
                    self.period,
                    arrivals[slot - free],
                ));
            }
        }
    }
}

/// d2animate/layer_icon_clocks.go. Fragment selection pauses the public tour
/// and starts the selected layer's private sequence or fixed-board clock.
pub(super) fn write_clocks(
    output: &mut String,
    hash: &str,
    links: &[layer_links::Link],
    slots: &[LayerSlot],
    progress: bool,
) {
    output.push_str(r#"<style><![CDATA[
@property --d2-icon-tour-phase{syntax:"<number>";inherits:true;initial-value:0}
@property --d2-icon-layer-phase{syntax:"<number>";inherits:true;initial-value:0}
@property --d2-icon-free-phase{syntax:"<number>";inherits:false;initial-value:-1}
@keyframes d2-icon-free{from{--d2-icon-free-phase:0}to{--d2-icon-free-phase:1}}
@keyframes d2-icon-tour{from{--d2-icon-tour-phase:0}to{--d2-icon-tour-phase:1}}
@keyframes d2-icon-layer{from{--d2-icon-layer-phase:0}to{--d2-icon-layer-phase:1}}
.d2-icon-tour-clock{animation:d2-icon-tour var(--d2-icon-film-ms) linear infinite;animation-play-state:var(--d2-icon-tour-play,running)}
.d2-icon-layer-clock{animation:var(--d2-icon-private-clock,none)}
.d2-icon-trips{--d2-icon-elapsed:calc(var(--d2-icon-tour-phase) * var(--d2-icon-film) - var(--d2-icon-start));--d2-icon-t:calc(max(0,var(--d2-icon-elapsed)) * max(0,sign(var(--d2-icon-hold) - var(--d2-icon-elapsed))))}
.d2-icon-trips>g{--d2-icon-age:calc(var(--d2-icon-t) - var(--d2-icon-origin));--d2-icon-phase:var(--d2-icon-age);offset-path:var(--d2-icon-route);offset-anchor:0px 0px;offset-position:0px 0px;offset-rotate:0deg;offset-distance:calc(var(--d2-icon-phase) / var(--d2-icon-transit) * 100%);opacity:calc(var(--d2-icon-alive,1) * clamp(0,var(--d2-icon-age) * 1000000 + 1,1) * clamp(0,(var(--d2-icon-transit) - var(--d2-icon-phase)) * 1000000,1))}
@supports(offset-path:shape(from 0px 0px,line to 1px 1px) view-box){.d2-icon-trips>g{offset-path:var(--d2-icon-shape)}}
"#);
    let sibling = if progress { "*>" } else { "" };
    write!(
        output,
        ".d2-layer-link-{hash}:target~{sibling}.d2-frame-{hash}{{--d2-icon-tour-play:paused}}"
    )
    .unwrap();
    for (i, slot) in slots.iter().enumerate() {
        let duration = go_format_v(slot.total_ms as f64 / 1000.0);
        let start = go_format_v(slot.start_ms as f64 / 1000.0);
        write!(output, "#d2-frame-{hash}-{i}{{--d2-icon-layer-duration:{duration};--d2-icon-layer-start:{start}}}").unwrap();
    }
    for link in links {
        let selector = format!("#{}:target~{sibling}", link.id);
        if let Some(slot) = link.sequence(slots) {
            let delay = if link.has_camera() {
                format!(
                    "calc(var(--d2-click-time,{}ms) - {}ms)",
                    link.duration_ms, slot.start_ms
                )
            } else {
                format!("{}ms", -slot.start_ms)
            };
            write!(output, "{selector}.d2-layer-{hash}-{}{{--d2-icon-private-clock:d2-icon-layer {}ms linear {delay} infinite both}}", slot.id, slot.total_ms).unwrap();
            write!(output, "{selector}.d2-layer-{hash}-{} .d2-icon-trips{{--d2-icon-elapsed:calc(var(--d2-icon-layer-phase) * var(--d2-icon-layer-duration) - var(--d2-icon-layer-start))}}", slot.id).unwrap();
        } else {
            write!(output, "{selector}#d2-frame-{hash}-{} .d2-icon-trips>g{{--d2-icon-age:calc(var(--d2-icon-offset,0) + var(--d2-icon-free-phase) * (var(--d2-icon-end) - var(--d2-icon-offset,0)));animation:d2-icon-free var(--d2-icon-free-duration) linear calc(var(--d2-click-time,{}ms) + var(--d2-icon-delay,0s)) var(--d2-icon-count,1) var(--d2-icon-fill,forwards)}}", link.to, link.duration_ms).unwrap();
        }
    }
    output.push_str("]]></style>");
}
