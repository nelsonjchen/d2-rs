// SPDX-License-Identifier: MPL-2.0
//! color.go (builder.paint) and d2renderers/internal/scenepaint/gradient.go,
//! over lib/color ParseGradient and GradientForBox (d2 v0.10.1) and
//! csscolorparser v0.2.0 (d2-rs-math svg_color).

use d2_rs_scene::{
    GradientStop, LinearGradient, Matrix, Nrgba, Paint, PaintUnits, Point, RadialGradient,
    SpreadMethod,
};

use crate::golib::color::is_gradient;
use crate::util::*;

type SResult<T> = std::result::Result<T, String>;
use crate::Builder;

/// csscolorparser.Parse followed by Color.RGBA255 (`uint8(clamp(c)*255 + 0.5)`).
pub(crate) fn parse_css_color(value: &str) -> SResult<Nrgba> {
    let [r, g, b, a] = d2_rs_math::svg_color::rgba255(d2_rs_math::svg_color::parse_result(value)?);
    Ok(Nrgba::new(r, g, b, a))
}

impl Builder<'_> {
    /// paint: none/empty is no paint; gradients become typed paints; theme
    /// codes resolve against the active theme.
    pub(crate) fn paint(&self, raw: &str, description: &str) -> Result<Option<Paint>> {
        if raw.is_empty() || raw.eq_ignore_ascii_case("none") {
            return Ok(None);
        }
        if is_gradient(raw) {
            return gradient_paint(raw).map(Some).map_err(|e| {
                Error(format!(
                    "scene: parse {description} gradient {}: {e}",
                    q(raw)
                ))
            });
        }
        let resolved = self.theme.resolve(raw);
        if resolved.is_empty() {
            return err(format!(
                "scene: {description} has unknown theme color {}",
                q(raw)
            ));
        }
        let color = parse_css_color(&resolved).map_err(|e| {
            Error(format!(
                "scene: parse {description} color {}: {e}",
                q(&resolved)
            ))
        })?;
        Ok(Some(Paint::solid(color)))
    }
}

struct ColorStop {
    color: String,
    position: String,
}

/// lib/color.ParseGradient (type, direction and canonical stops).
fn parse_gradient(css: &str) -> SResult<(String, String, Vec<ColorStop>)> {
    let css = css.trim();
    let (kind, rest) = if let Some(rest) = css.strip_prefix("linear-gradient(") {
        ("linear", rest)
    } else if let Some(rest) = css.strip_prefix("radial-gradient(") {
        ("radial", rest)
    } else {
        return Err("invalid gradient syntax".into());
    };
    // `^(...)\((.*)\)$`: `.` excludes newlines.
    let Some(params) = rest.strip_suffix(')').filter(|p| !p.contains('\n')) else {
        return Err("invalid gradient syntax".into());
    };
    let list = split_params(params);
    if list.is_empty() {
        return Err("no parameters in gradient".into());
    }
    let first = list[0].trim();
    let directed = (kind == "linear" && (first.ends_with("deg") || first.starts_with("to ")))
        || (kind == "radial" && (first == "circle" || first == "ellipse"));
    let (direction, stops) = if directed {
        if list.len() < 2 {
            return Err("no color stops in gradient".into());
        }
        (first.to_owned(), &list[1..])
    } else {
        (String::new(), &list[..])
    };
    let mut color_stops = Vec::new();
    for (i, p) in stops.iter().enumerate() {
        let (color, position) = split_color_stop(i, p)?;
        color_stops.push(ColorStop { color, position });
    }
    Ok((kind.to_owned(), direction, color_stops))
}

fn split_params(params: &str) -> Vec<String> {
    let (mut parts, mut buf, mut nesting) = (Vec::new(), String::new(), 0usize);
    for r in params.chars() {
        match r {
            ',' if nesting == 0 => {
                parts.push(std::mem::take(&mut buf));
                continue;
            }
            '(' => nesting += 1,
            ')' => nesting = nesting.saturating_sub(1),
            _ => {}
        }
        buf.push(r);
    }
    if !buf.is_empty() {
        parts.push(buf);
    }
    parts
}

/// strconv.ParseFloat accepting Go's syntax for finite values.
fn go_parse_float(value: &str) -> Option<f64> {
    d2_rs_core::parse_d2_float(value).filter(|v| v.is_finite())
}

fn canonical_gradient_stop_position(position: &str) -> SResult<String> {
    let percentage = position.ends_with('%');
    let number = position.strip_suffix('%').unwrap_or(position);
    let value =
        go_parse_float(number).ok_or_else(|| "must be a finite number or percentage".to_owned())?;
    // FormatFloat('g', -1) round-trips; only the parsed value is used below.
    let mut canonical = format!("{value:?}");
    if percentage {
        canonical.push('%');
    }
    Ok(canonical)
}

/// scenepaint.Gradient.
pub fn gradient_paint(raw: &str) -> SResult<Paint> {
    let (kind, direction, color_stops) = parse_gradient(raw)?;
    if color_stops.is_empty() {
        return Err("gradient has no valid color stops".into());
    }
    let mut stops = Vec::with_capacity(color_stops.len());
    let mut previous = 0.0;
    for (i, stop) in color_stops.iter().enumerate() {
        let color = parse_css_color(&stop.color)
            .map_err(|e| format!("stop {i} color {}: {e}", q(&stop.color)))?;
        let offset = gradient_stop_offset(&stop.position, i, color_stops.len())
            .map_err(|e| format!("stop {i} position {}: {e}", q(&stop.position)))?;
        use d2_rs_scene::{go_max, go_min};
        let offset = go_max(previous, go_max(0.0, go_min(1.0, offset)));
        previous = offset;
        stops.push(GradientStop { offset, color });
    }
    match kind.as_str() {
        "linear" => {
            let (x1, y1, x2, y2) = linear_gradient_vector(&direction)?;
            Ok(Paint::LinearGradient(LinearGradient {
                start: Point::new(x1, y1),
                end: Point::new(x2, y2),
                stops,
                units: PaintUnits::OBJECT_BOUNDING_BOX,
                transform: Matrix::identity(),
                spread: SpreadMethod::PAD,
            }))
        }
        "radial" => Ok(Paint::RadialGradient(RadialGradient {
            center: Point::new(0.5, 0.5),
            radius: 0.5,
            focal: Point::new(0.5, 0.5),
            focal_radius: 0.0,
            stops,
            units: PaintUnits::OBJECT_BOUNDING_BOX,
            transform: Matrix::identity(),
            spread: SpreadMethod::PAD,
        })),
        other => Err(format!("unsupported gradient type {}", q(other))),
    }
}

fn gradient_stop_offset(position: &str, index: usize, total: usize) -> SResult<f64> {
    if position.is_empty() {
        if total == 1 {
            return Ok(0.0);
        }
        return Ok(index as f64 / (total - 1) as f64);
    }
    let mut position = position.trim();
    let mut divisor = 1.0;
    if let Some(stripped) = position.strip_suffix('%') {
        position = stripped.trim();
        divisor = 100.0;
    }
    let value = go_parse_float(position)
        .ok_or_else(|| "must be a finite number or percentage".to_owned())?;
    Ok(value / divisor)
}

fn linear_gradient_vector(direction: &str) -> SResult<(f64, f64, f64, f64)> {
    let direction = direction.trim();
    if let Some(rest) = direction.strip_prefix("to ") {
        let (mut x1, mut y1, mut x2, mut y2) = (0.5, 0.5, 0.5, 0.5);
        let (mut x_set, mut y_set) = (false, false);
        for part in rest.split_whitespace() {
            match part {
                "left" => (x1, x2, x_set) = (1.0, 0.0, true),
                "right" => (x1, x2, x_set) = (0.0, 1.0, true),
                "top" => (y1, y2, y_set) = (1.0, 0.0, true),
                "bottom" => (y1, y2, y_set) = (0.0, 1.0, true),
                _ => {
                    return Err(format!(
                        "unsupported linear-gradient direction {}",
                        q(direction)
                    ));
                }
            }
        }
        if !x_set {
            (x1, x2) = (0.5, 0.5);
        }
        if !y_set {
            (y1, y2) = (0.5, 0.5);
        }
        return Ok((x1, y1, x2, y2));
    }
    if let Some(degrees) = direction.strip_suffix("deg") {
        let degrees = go_parse_float(degrees.trim())
            .ok_or_else(|| format!("invalid linear-gradient angle {}", q(direction)))?;
        let [x1, y1, x2, y2] = d2_rs_render::color::degree_gradient_endpoints(degrees);
        return Ok((x1, y1, x2, y2));
    }
    if !direction.is_empty() {
        return Err(format!(
            "unsupported linear-gradient direction {}",
            q(direction)
        ));
    }
    Ok((0.0, 0.0, 0.0, 1.0))
}

/// color.parseColorStops. Whitespace inside `rgb()` is not a stop separator.
fn split_color_stop(index: usize, stop: &str) -> SResult<(String, String)> {
    let stop = stop.trim();
    if stop.is_empty() {
        return Err(format!("invalid color stop {index} {}", q(stop)));
    }
    let mut depth = 0i32;
    for (j, r) in stop.char_indices() {
        if depth == 0 && r.is_whitespace() {
            let position = stop[j..].trim();
            let canonical = canonical_gradient_stop_position(position)
                .map_err(|e| format!("color stop {index} position {}: {e}", q(position)))?;
            return Ok((stop[..j].to_owned(), canonical));
        }
        match r {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(format!(
                        "unbalanced color function in stop {index} {}",
                        q(stop)
                    ));
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(format!(
            "unbalanced color function in stop {index} {}",
            q(stop)
        ));
    }
    Ok((stop.to_owned(), String::new()))
}

/// d2target.Shape.ResolveGradientAngles.
pub(crate) fn shape_with_gradient_angles(
    s: &d2_rs_target::Shape,
) -> std::borrow::Cow<'_, d2_rs_target::Shape> {
    use std::borrow::Cow;
    let (w, h) = (s.width as f64, s.height as f64);
    let (lw, lh) = (s.text.label_width as f64, s.text.label_height as f64);
    let fill = d2_rs_render::color::gradient_for_box(&s.fill, w, h);
    let stroke = d2_rs_render::color::gradient_for_box(&s.stroke, w, h);
    let color = d2_rs_render::color::gradient_for_box(&s.text.color, lw, lh);
    let label_fill = d2_rs_render::color::gradient_for_box(&s.text.label_fill, lw, lh);
    if !matches!(fill, Cow::Owned(_))
        && !matches!(stroke, Cow::Owned(_))
        && !matches!(color, Cow::Owned(_))
        && !matches!(label_fill, Cow::Owned(_))
    {
        return Cow::Borrowed(s);
    }
    let mut owned = s.clone();
    if let Cow::Owned(fill) = fill {
        owned.fill = fill;
    }
    if let Cow::Owned(stroke) = stroke {
        owned.stroke = stroke;
    }
    if let Cow::Owned(color) = color {
        owned.text.color = color;
    }
    if let Cow::Owned(fill) = label_fill {
        owned.text.label_fill = fill;
    }
    Cow::Owned(owned)
}

/// d2target.Connection.ResolveGradientAngles.
pub(crate) fn connection_with_gradient_angles(
    c: &d2_rs_target::Connection,
) -> std::borrow::Cow<'_, d2_rs_target::Connection> {
    use std::borrow::Cow;
    let (lw, lh) = (c.text.label_width as f64, c.text.label_height as f64);
    let (fw, fh) = if c.text.language.is_empty() {
        (lw + 8.0, lh + 6.0)
    } else {
        (lw, lh)
    };
    let color = d2_rs_render::color::gradient_for_box(&c.text.color, lw, lh);
    let fill = d2_rs_render::color::gradient_for_box(&c.fill, fw, fh);
    let stroke = if c.stroke.starts_with("linear-gradient(") && c.stroke.contains("deg") {
        let (w, h) = connection_gradient_size(c);
        d2_rs_render::color::gradient_for_box(&c.stroke, w, h)
    } else {
        Cow::Borrowed(c.stroke.as_str())
    };
    if !matches!(stroke, Cow::Owned(_))
        && !matches!(color, Cow::Owned(_))
        && !matches!(fill, Cow::Owned(_))
    {
        return Cow::Borrowed(c);
    }
    let mut owned = c.clone();
    if let Cow::Owned(stroke) = stroke {
        owned.stroke = stroke;
    }
    if let Cow::Owned(color) = color {
        owned.text.color = color;
    }
    if let Cow::Owned(fill) = fill {
        owned.fill = fill;
    }
    Cow::Owned(owned)
}

fn connection_gradient_size(c: &d2_rs_target::Connection) -> (f64, f64) {
    let route = crate::target_ext::route_points(c);
    let stroke = c.rendered_stroke_width();
    let (_, src_height) = crate::target_ext::arrowhead_dimensions(&c.src_arrow, stroke);
    let (_, dst_height) = crate::target_ext::arrowhead_dimensions(&c.dst_arrow, stroke);
    let min_size = 1.0_f64.max(stroke).max(src_height).max(dst_height);
    let (tl, br) = crate::golib::geo::route_get_bounding_box(&route);
    let (w, h) = (br.x - tl.x, br.y - tl.y);
    (w.max(min_size), h.max(min_size))
}
