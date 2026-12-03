// SPDX-License-Identifier: MPL-2.0
//! d2cli/gif_loop.go `automaticGIFLoopMS` for a steady board.

use d2_rs_core::go_round;
use d2_rs_scenebuild::connection_icon_periods;
use d2_rs_scenebuild::golib::svgpath::get_stroke_dash_attributes;
use d2_rs_target::{Connection, Diagram, Shape};
use std::collections::BTreeMap;

const GIF_MAX_FRAMES: i64 = 1_800;
const DASH_PERIODS_PER_CYCLE: i64 = 10;

/// `xgif.AnimationFrameTime(gifMaxFrames).Milliseconds()`. 1800 samples at
/// 30 fps is exactly 60s, so the centisecond search stops at 6000.
fn max_gif_loop_ms() -> i64 {
    (GIF_MAX_FRAMES / 30) * 1000
}

/// `math.Nextafter(x, toward)`.
fn nextafter_toward(x: f64, toward: f64) -> f64 {
    if x == toward || x.is_nan() {
        return x;
    }
    if x < toward {
        x.next_up()
    } else {
        x.next_down()
    }
}

/// Go `math.Remainder`. Copied from the scene importer's port of the same
/// routine so the alias test matches the amd64 libm result.
fn go_remainder(mut x: f64, mut y: f64) -> f64 {
    const TINY: f64 = 4.450_147_717_014_403e-308;
    const HALF_MAX: f64 = f64::MAX / 2.0;
    if x.is_nan() || y.is_nan() || x.is_infinite() || y == 0.0 {
        return f64::NAN;
    }
    if y.is_infinite() {
        return x;
    }
    let mut sign = false;
    if x < 0.0 {
        x = -x;
        sign = true;
    }
    if y < 0.0 {
        y = -y;
    }
    if x == y {
        return if sign { -0.0 } else { 0.0 };
    }
    if y <= HALF_MAX {
        x %= y + y;
    }
    if y < TINY {
        if x + x > y {
            x -= y;
            if x + x >= y {
                x -= y;
            }
        }
    } else {
        let y_half = 0.5 * y;
        if x > y_half {
            x -= y;
            if x >= y_half {
                x -= y;
            }
        }
    }
    if sign { -x } else { x }
}

/// fmt's default `%g` (`strconv.FormatFloat` with prec -1).
pub(crate) fn go_fmt_g(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() {
            "-Inf"
        } else {
            "+Inf"
        }
        .into();
    }
    if value == 0.0 {
        return "0".into();
    }
    use std::fmt::Write as _;
    let mut scientific = String::new();
    write!(scientific, "{value:e}").expect("write to String");
    let digits = scientific
        .split_once('e')
        .expect("scientific float")
        .0
        .bytes()
        .filter(u8::is_ascii_digit)
        .count();
    if digits >= 16 {
        let exact = format!("{value:.*e}", digits - 1);
        if exact.parse::<f64>().ok() == Some(value) {
            scientific = exact;
        }
    }
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific float");
    let exponent: i32 = exponent.parse().expect("float exponent");
    let negative = mantissa.starts_with('-');
    let digits: String = mantissa.chars().filter(|c| c.is_ascii_digit()).collect();
    let mut out = String::new();
    if negative {
        out.push('-');
    }
    if !(-4..6).contains(&exponent) {
        out.push_str(&digits[..1]);
        if digits.len() > 1 {
            out.push('.');
            out.push_str(&digits[1..]);
        }
        let sign = if exponent < 0 { '-' } else { '+' };
        write!(out, "e{sign}{:02}", exponent.unsigned_abs()).expect("write to String");
        return out;
    }
    let point = exponent + 1;
    if point <= 0 {
        out.push_str("0.");
        out.extend(std::iter::repeat_n('0', (-point) as usize));
        out.push_str(&digits);
    } else if point as usize >= digits.len() {
        out.push_str(&digits);
        out.extend(std::iter::repeat_n('0', point as usize - digits.len()));
    } else {
        out.push_str(&digits[..point as usize]);
        out.push('.');
        out.push_str(&digits[point as usize..]);
    }
    out
}

/// Visible dash period in seconds: `duration / dashPeriodsPerCycle`, where
/// `duration` is `animatedConnectionTiming`'s nanosecond count.
fn dash_period_seconds(connection: &Connection) -> Option<f64> {
    let stroke_dash = if connection.stroke_dash == 0.0 {
        5.0
    } else {
        connection.stroke_dash
    };
    let (dash_size, gap_size) =
        get_stroke_dash_attributes(connection.rendered_stroke_width(), stroke_dash);
    let pattern = dash_size + gap_size;
    if !pattern.is_finite() || pattern < 0.0 {
        return None;
    }
    let duration_nanoseconds = gap_size * 0.5 * 1e9;
    if !duration_nanoseconds.is_finite()
        || duration_nanoseconds < 1.0
        || duration_nanoseconds > i64::MAX as f64
    {
        return None;
    }
    let duration = duration_nanoseconds as i64;
    if duration <= 0 {
        return None;
    }
    let period_ns = duration / DASH_PERIODS_PER_CYCLE;
    if period_ns <= 0 {
        return None;
    }
    Some(period_ns as f64 / 1e9)
}

/// `d2scenebuild.PaintAnimationPeriods`, as seconds.
fn paint_animation_periods(diagram: &Diagram) -> Vec<f64> {
    let mut periods = Vec::new();
    let mut paint = |shapes: &[Shape], connections: &[Connection], legend: bool| {
        for shape in shapes {
            if shape.animated && shape.opacity > 0.0 && (!legend || !shape.text.label.is_empty()) {
                periods.push(1.0);
                break;
            }
        }
        for connection in connections {
            if connection.animated
                && connection.opacity > 0.0
                && connection.rendered_stroke_width() > 0.0
                && (!legend || !connection.text.label.is_empty())
                && let Some(seconds) = dash_period_seconds(connection)
                && seconds > 0.0
            {
                periods.push(seconds);
            }
        }
    };
    paint(diagram.shapes(), diagram.connections(), false);
    if let Some(legend) = &diagram.legend {
        paint(
            legend.shapes.as_deref().unwrap_or(&[]),
            legend.connections.as_deref().unwrap_or(&[]),
            true,
        );
    }
    periods
}

/// `rasterMovingUntil` for a steady board. Pulses, dashes and repeating
/// departures keep the picture moving for the entire hold.
pub(crate) fn board_moves_continuously(diagram: &Diagram) -> bool {
    !paint_animation_periods(diagram).is_empty()
        || connection_icon_periods(diagram).next().is_some()
}

/// d2target.ValidateIconLoopDuration for a steady board.
pub(crate) fn validate_icon_loop(diagram: &Diagram, loop_ms: u64) -> Result<(), String> {
    let seconds = loop_ms as f64 / 1000.0;
    for (edge, period) in connection_icon_periods(diagram) {
        let animation = edge.icon_animation.as_ref().expect("icon period");
        if explicit_period(animation) && period > seconds.next_up() {
            let value = animation.rate.map_or_else(
                || format!("{}ms", animation.duration_ms),
                |rate| format!("{}/s", go_fmt_g(rate)),
            );
            return Err(format!(
                "connection {} with icon.style.animated {value} needs an animation loop of at least {}s (got {}s)",
                d2_rs_core::quote_go_bytes(edge.id.as_bytes()),
                go_fmt_g(period),
                go_fmt_g(seconds),
            ));
        }
    }
    Ok(())
}

fn explicit_period(animation: &d2_rs_target::ConnectionIconAnimation) -> bool {
    animation
        .rate
        .map_or(animation.duration_ms > 0, |rate| rate > 0.0)
}

fn loop_from_periods(
    periods: &[f64],
    longest_authored: f64,
    reading_ms: i64,
) -> Result<u64, String> {
    let mut sorted = periods.to_vec();
    sorted.sort_by(|left, right| right.total_cmp(left));
    sorted.dedup_by(|left, right| left.to_bits() == right.to_bits());
    let longest = sorted[0];
    let limit = max_gif_loop_ms();
    if longest > limit as f64 / 1000.0 {
        return Err(format!(
            "GIF animation needs {} seconds per cycle, exceeding the {GIF_MAX_FRAMES}-frame limit ({}s); use SVG for continuous playback",
            go_fmt_g(longest),
            limit / 1000
        ));
    }
    let authored_floor = (nextafter_toward(longest_authored, 0.0) * 100.0).ceil() as i64;
    let rounded = go_round(longest * 100.0) as i64;
    let min_cs = [4, authored_floor, rounded, (reading_ms + 9) / 10]
        .into_iter()
        .max()
        .expect("centisecond floor");
    let mut first_match = 0i64;
    let mut aliased_gaps = BTreeMap::new();
    for cs in min_cs..=limit / 10 {
        let seconds = cs as f64 / 100.0;
        let rejected = sorted.iter().any(|&period| {
            if cs == authored_floor && period == longest_authored {
                return false;
            }
            go_remainder(seconds, period).abs() > 0.005 + 1e-12
        });
        if rejected {
            continue;
        }
        if first_match == 0 {
            first_match = cs;
        }
        let Ok(frames) = super::gif_frames_per_board((cs as u64) * 10) else {
            continue;
        };
        let frames = frames as i64;
        if frames <= 0 {
            continue;
        }
        let gap = cs / frames;
        if cs % frames <= 1 {
            let aliased = *aliased_gaps.entry(gap).or_insert_with(|| {
                const TOLERANCE: f64 = 1e-9;
                sorted.iter().any(|&period| {
                    go_remainder(gap as f64 / 100.0, period).abs() <= TOLERANCE
                        && go_remainder(0.01, period).abs() > TOLERANCE
                })
            });
            if aliased {
                continue;
            }
        }
        return Ok((cs * 10) as u64);
    }
    if first_match != 0 {
        return Ok((first_match * 10) as u64);
    }
    Err(format!(
        "GIF animation periods have no shared loop within the {GIF_MAX_FRAMES}-frame limit ({}s); set animate-interval to at least {}ms to choose the capture duration, or use SVG",
        limit / 1000,
        min_cs * 10
    ))
}

/// Steady-board loop from `automaticGIFLoopMS`.
///
/// `Ok(None)` keeps the 1000 ms still hold for a motionless board.
pub(crate) fn automatic_gif_loop_ms(
    diagram: &Diagram,
    reading_ms: i64,
) -> Result<Option<u64>, String> {
    let mut periods = paint_animation_periods(diagram);
    let mut longest_authored = 0.0_f64;
    for (edge, period) in connection_icon_periods(diagram) {
        if explicit_period(edge.icon_animation.as_ref().expect("icon period")) {
            longest_authored = longest_authored.max(period);
        }
        periods.push(period);
    }
    if periods.is_empty() {
        return Ok(None);
    }
    loop_from_periods(&periods, longest_authored, reading_ms).map(Some)
}

#[cfg(test)]
mod tests {
    use super::{automatic_gif_loop_ms, go_fmt_g, loop_from_periods};
    use d2_rs_target::{Connection, Diagram, Legend, Shape};

    fn shape(animated: bool, opacity: f64, label: &str) -> Shape {
        Shape {
            animated,
            opacity,
            text: d2_rs_target::Text {
                label: label.to_owned(),
                ..d2_rs_target::Text::default()
            },
            ..Shape::default()
        }
    }

    fn wire(stroke_width: i64, stroke_dash: f64) -> Connection {
        Connection {
            animated: true,
            opacity: 1.0,
            stroke_width,
            stroke_dash,
            ..Connection::default()
        }
    }

    #[test]
    fn fmt_g_matches_go_default_precision() {
        for (value, expected) in [
            (0.05, "0.05"),
            (0.75, "0.75"),
            (1.0, "1"),
            (60.0, "60"),
            (60.0000001, "60.0000001"),
            (100.0, "100"),
            (100.5, "100.5"),
            (1.0 / 3.0, "0.3333333333333333"),
            (0.0001, "0.0001"),
            (1e-5, "1e-05"),
            (1e6, "1e+06"),
            (999_999.0, "999999"),
            (123_456.7, "123456.7"),
        ] {
            assert_eq!(go_fmt_g(value), expected, "{value}");
        }
        assert_eq!(go_fmt_g(f64::NAN), "NaN");
        assert_eq!(go_fmt_g(f64::INFINITY), "+Inf");
        assert_eq!(go_fmt_g(f64::NEG_INFINITY), "-Inf");
    }

    #[test]
    fn steady_board_loop_follows_paint_periods() {
        assert_eq!(automatic_gif_loop_ms(&Diagram::default(), 0).unwrap(), None);

        let mut pulsed = Diagram::default();
        pulsed.shapes = Some(vec![shape(true, 1.0, "")]);
        assert_eq!(automatic_gif_loop_ms(&pulsed, 0).unwrap(), Some(1000));

        let mut hidden = Diagram::default();
        hidden.shapes = Some(vec![shape(true, 0.0, "hidden")]);
        assert_eq!(automatic_gif_loop_ms(&hidden, 0).unwrap(), None);

        // gif_loop_test.go: stroke-width 1 and stroke-dash 1 is a 50ms cycle.
        let mut dashed = Diagram::default();
        dashed.connections = Some(vec![wire(1, 1.0)]);
        assert_eq!(automatic_gif_loop_ms(&dashed, 0).unwrap(), Some(50));

        let mut unlabeled_legend = Diagram::default();
        unlabeled_legend.legend = Some(Legend {
            shapes: Some(vec![shape(true, 1.0, "")]),
            ..Legend::default()
        });
        assert_eq!(
            automatic_gif_loop_ms(&unlabeled_legend, 0).unwrap(),
            None,
            "an empty legend label is not a visible pulse"
        );
        let mut labeled_legend = Diagram::default();
        labeled_legend.legend = Some(Legend {
            shapes: Some(vec![shape(true, 1.0, "key")]),
            ..Legend::default()
        });
        assert_eq!(
            automatic_gif_loop_ms(&labeled_legend, 0).unwrap(),
            Some(1000)
        );
    }

    #[test]
    fn unrepresentable_and_unshared_periods_use_go_errors() {
        let error = loop_from_periods(&[100.5], 0.0, 0).unwrap_err();
        assert_eq!(
            error,
            "GIF animation needs 100.5 seconds per cycle, exceeding the 1800-frame limit (60s); use SVG for continuous playback"
        );
        // 7s and 11s share a loop only at 77s, past the 60s budget.
        let error = loop_from_periods(&[7.0, 11.0], 0.0, 0).unwrap_err();
        assert_eq!(
            error,
            "GIF animation periods have no shared loop within the 1800-frame limit (60s); set animate-interval to at least 11000ms to choose the capture duration, or use SVG"
        );
    }
}
