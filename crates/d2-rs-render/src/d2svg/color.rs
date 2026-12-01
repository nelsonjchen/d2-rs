// SPDX-License-Identifier: MPL-2.0
// Port of lib/color (color.go, gradient.go) used by d2svg and d2themes.
// Degree-angle vectors and GradientForBox follow d2 v0.10.1 lib/color/gradient.go.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::geo::{Point, go_fmadd, go_fmsub, gomath, route_get_bounding_box};
use super::svgtext::format_float;
use super::target_methods::arrowhead_dimensions;
use crate::target::TargetConnection;

/// color.IsThemeColor: `^(N[1-7]|B[1-6]|AA[245]|AB[45])$` or `N5N7`.
pub(crate) fn is_theme_color(value: &str) -> bool {
    if value == "N5N7" {
        return true;
    }
    let b = value.as_bytes();
    match b {
        [b'N', d] => (b'1'..=b'7').contains(d),
        [b'B', d] => (b'1'..=b'6').contains(d),
        [b'A', b'A', d] => matches!(d, b'2' | b'4' | b'5'),
        [b'A', b'B', d] => matches!(d, b'4' | b'5'),
        _ => false,
    }
}

/// color.IsOpaqueLiteral: a CSS literal whose alpha is exactly 1.
pub(crate) fn is_opaque_literal(raw: &str) -> bool {
    d2_rs_math::svg_color::parse_result(raw).is_ok_and(|[_, _, _, a]| a == 1.0)
}

/// color.InverseContrast. `bg` is the opaque sRGB triple; the result is RGB.
pub(crate) fn inverse_contrast(bg: [u8; 3]) -> [u8; 3] {
    let luminance = |c: [u8; 3]| {
        let [r, g, b] = srgb_to_linear(c.map(|v| v as f64 / 255.0));
        0.2126 * r + 0.7152 * g + 0.0722 * b
    };
    let inverse = [255 - bg[0], 255 - bg[1], 255 - bg[2]];
    let background = luminance(bg) + 0.05;
    let ink = luminance(inverse) + 0.05;
    if background.max(ink) >= 3.0 * background.min(ink) {
        return inverse;
    }
    if background / 0.05 >= 1.05 / background {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

/// go-colorful Color.LinearRgb.
fn srgb_to_linear(srgb: [f64; 3]) -> [f64; 3] {
    srgb.map(|v| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    })
}

/// color.IsGradient: `^(linear|radial)-gradient\((.+)\)$` (`.` excludes '\n').
pub(crate) fn is_gradient(value: &str) -> bool {
    let rest = value
        .strip_prefix("linear-gradient(")
        .or_else(|| value.strip_prefix("radial-gradient("));
    match rest.and_then(|rest| rest.strip_suffix(')')) {
        Some(inner) => !inner.is_empty() && !inner.contains('\n'),
        None => false,
    }
}

/// color.IsURLGradientID: `^url\('#grad-[a-f0-9]{40}'\)$`.
pub(crate) fn is_url_gradient_id(value: &str) -> bool {
    value
        .strip_prefix("url('#grad-")
        .and_then(|rest| rest.strip_suffix("')"))
        .is_some_and(|hash| {
            hash.len() == 40
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
}

/// color.UniqueGradientID: "grad-" + hex(sha1(css)).
pub(crate) fn unique_gradient_id(css_gradient: &str) -> String {
    let digest = sha1(css_gradient.as_bytes());
    let mut out = String::from("grad-");
    for byte in digest {
        out += &format!("{byte:02x}");
    }
    out
}

/// color.Luminance. The pinned Go ARM64 build fuses the weighted sum into
/// FMADDs: ((0.299*R) + 0.587*G) + 0.114*B, each addition fused.
pub(crate) fn luminance(value: &str) -> Result<f64, String> {
    let [r, g, b, _] = d2_rs_math::svg_color::parse_result(value)?;
    Ok(0.114f64.mul_add(b, 0.587f64.mul_add(g, 0.299 * r)))
}

/// color.LuminanceCategory.
pub(crate) fn luminance_category(value: &str) -> Result<&'static str, String> {
    if is_url_gradient_id(value) {
        return Ok("normal");
    }
    let l = luminance(value)?;
    Ok(if l >= 0.88 {
        "bright"
    } else if l >= 0.55 {
        "normal"
    } else if l >= 0.30 {
        "dark"
    } else {
        "darker"
    })
}

/// color.Darken.
pub(crate) fn darken(value: &str) -> Result<String, String> {
    if is_theme_color(value) {
        let b = value.as_bytes();
        let out = match (b[0], b[1], b.get(2)) {
            (b'B', b'1' | b'2', _) => "B1",
            (b'B', b'3', _) => "B2",
            (b'B', b'4', _) => "B3",
            (b'B', b'5', _) => "B4",
            (b'B', b'6', _) => "B5",
            (b'A', b'A', Some(b'2' | b'4')) => "AA2",
            (b'A', b'A', Some(b'5')) => "AA4",
            (b'A', b'B', Some(b'4')) => "AB4",
            (b'A', b'B', Some(b'5')) => "AB5",
            (b'N', b'1' | b'2', _) => "N1",
            (b'N', b'3', _) => "N2",
            (b'N', b'4', _) => "N3",
            (b'N', b'5', _) => "N4",
            (b'N', b'6', _) => "N5",
            (b'N', b'7', _) => "N6",
            _ => return Err(format!("invalid color \"{value}\"")),
        };
        return Ok(out.to_owned());
    }
    darken_css(value)
}

/// color.darkenCSS: go-colorful v1.4.1 Hsl round trip, lightness - 0.1.
fn darken_css(value: &str) -> Result<String, String> {
    let [r, g, b, _] = d2_rs_math::svg_color::parse_result(value)?;
    let (h, s, l) = colorful_hsl(r, g, b);
    let [r, g, b] = colorful_from_hsl(h, s, l - 0.1).map(|v| v.min(1.0).max(0.0));
    // Hex: uint8(c*255 + 0.5); the pinned ARM64 build fuses the sum.
    let byte = |v: f64| v.mul_add(255.0, 0.5) as u8;
    Ok(format!("#{:02x}{:02x}{:02x}", byte(r), byte(g), byte(b)))
}

/// go-colorful Color.Hsl.
fn colorful_hsl(r: f64, g: f64, b: f64) -> (f64, f64, f64) {
    let min = r.min(g).min(b);
    let max = r.max(g).max(b);
    let l = (max + min) / 2.0;
    if min == max {
        return (0.0, 0.0, l);
    }
    let s = if l < 0.5 {
        (max - min) / (max + min)
    } else {
        (max - min) / (2.0 - max - min)
    };
    let mut h = if max == r {
        (g - b) / (max - min)
    } else if max == g {
        2.0 + (b - r) / (max - min)
    } else {
        4.0 + (r - g) / (max - min)
    };
    h *= 60.0;
    if h < 0.0 {
        h += 360.0;
    }
    (h, s, l)
}

/// go-colorful Hsl (ARM64 FMADD/FMSUB fusions as the pinned build emits).
fn colorful_from_hsl(h: f64, s: f64, l: f64) -> [f64; 3] {
    if s == 0.0 {
        return [l, l, l];
    }
    let t1 = if l < 0.5 {
        l * (1.0 + s)
    } else {
        (-l).mul_add(s, l + s)
    };
    let t2 = 2.0 * l - t1;
    let h = h / 360.0;
    let wrap = |mut t: f64| {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        t
    };
    let channel = |t: f64| {
        if 6.0 * t < 1.0 {
            ((t1 - t2) * 6.0).mul_add(t, t2)
        } else if 2.0 * t < 1.0 {
            t1
        } else if 3.0 * t < 2.0 {
            ((t1 - t2) * (2.0 / 3.0 - t)).mul_add(6.0, t2)
        } else {
            t2
        }
    };
    [
        channel(wrap(h + 1.0 / 3.0)),
        channel(wrap(h)),
        channel(wrap(h - 1.0 / 3.0)),
    ]
}

/// color.Gradient.
#[derive(Clone, Debug, Default)]
pub struct Gradient {
    pub kind: String,
    pub direction: String,
    pub color_stops: Vec<(String, String)>,
    pub id: String,
}

/// color.ParseGradient (errors yield Go's zero Gradient at the d2svg call).
pub fn parse_gradient(css: &str) -> Option<Gradient> {
    let css = css.trim_matches(|c: char| c.is_whitespace());
    let (kind, rest) = if let Some(rest) = css.strip_prefix("linear-gradient(") {
        ("linear", rest)
    } else {
        let rest = css.strip_prefix("radial-gradient(")?;
        ("radial", rest)
    };
    let params = rest.strip_suffix(')')?;
    if params.contains('\n') {
        return None;
    }
    let list = split_params(params);
    let first = list.first()?.trim();
    let mut gradient = Gradient {
        kind: kind.into(),
        ..Default::default()
    };
    let stops: &[String] = if (kind == "linear"
        && (first.ends_with("deg") || first.starts_with("to ")))
        || (kind == "radial" && (first == "circle" || first == "ellipse"))
    {
        gradient.direction = first.to_owned();
        if list.len() < 2 {
            return None;
        }
        &list[1..]
    } else {
        &list
    };
    for p in stops {
        let parts: Vec<&str> = p.split_whitespace().collect();
        match parts.as_slice() {
            [c] => gradient.color_stops.push(((*c).to_owned(), String::new())),
            [c, pos] => gradient
                .color_stops
                .push(((*c).to_owned(), canonical_stop_position(pos)?)),
            _ => return None,
        }
    }
    gradient.id = unique_gradient_id(css);
    Some(gradient)
}

/// gradient.go canonicalGradientStopPosition: finite strconv.ParseFloat,
/// followed by FormatFloat('g', -1, 64). Preserve the percentage suffix.
fn canonical_stop_position(position: &str) -> Option<String> {
    let number = position.strip_suffix('%').unwrap_or(position);
    let value = d2_rs_core::parse_d2_float(number).filter(|v| v.is_finite())?;
    // Obtain Go's correctly rounded shortest digits (including halfway cases)
    // from the shared encoder, then apply strconv's 'g' exponent threshold.
    let json = d2_rs_core::go_json_float(value);
    let scientific = format!("{value:e}");
    let (_, exponent) = scientific.split_once('e')?;
    let exponent: i32 = exponent.parse().ok()?;
    let mut canonical = if value == 0.0 || (-4..6).contains(&exponent) {
        json
    } else {
        let mantissa = if let Some((mantissa, _)) = json.split_once('e') {
            mantissa.to_owned()
        } else {
            let digits: String = json.chars().filter(char::is_ascii_digit).collect();
            let digits = digits.trim_start_matches('0').trim_end_matches('0');
            let mut mantissa = if value.is_sign_negative() { "-" } else { "" }.to_owned();
            mantissa.push_str(&digits[..1]);
            if digits.len() > 1 {
                mantissa.push('.');
                mantissa.push_str(&digits[1..]);
            }
            mantissa
        };
        format!("{mantissa}e{exponent:+03}")
    };
    if position.ends_with('%') {
        canonical.push('%');
    }
    Some(canonical)
}

/// Go html.EscapeString, used by gradient.go even for caller-constructed stops.
/// Unlike XML EscapeText, this preserves whitespace and control characters.
fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('\'', "&#39;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&#34;")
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

/// color.GradientToSVG.
pub fn gradient_to_svg(g: &Gradient) -> String {
    let stops = |out: &mut String| {
        let total = g.color_stops.len();
        for (i, (color, position)) in g.color_stops.iter().enumerate() {
            let offset = gradient_stop_offset(position, i, total);
            out.push_str(&format!(
                "<stop offset=\"{}\" stop-color=\"{}\" />\n",
                escape_html(&offset),
                escape_html(color)
            ));
        }
    };
    match g.kind.as_str() {
        "linear" => {
            let (x1, y1, x2, y2) = linear_direction(&g.direction);
            let mut out = format!(
                "<linearGradient id=\"{}\" x1=\"{x1}\" y1=\"{y1}\" x2=\"{x2}\" y2=\"{y2}\">\n",
                escape_html(&g.id)
            );
            stops(&mut out);
            out + "</linearGradient>"
        }
        "radial" => {
            let mut out = format!("<radialGradient id=\"{}\">\n", escape_html(&g.id));
            stops(&mut out);
            out + "</radialGradient>"
        }
        _ => String::new(),
    }
}

/// gradient.go gradientStopOffset. Authored positions outside [0, 1] clamp
/// to the ends; a position that does not parse is emitted unchanged.
fn gradient_stop_offset(position: &str, index: usize, total: usize) -> String {
    if !position.is_empty() {
        if let Some(offset) = authored_stop_offset(position) {
            if offset < 0.0 {
                return "0%".into();
            }
            if offset > 1.0 {
                return "100%".into();
            }
        }
        return position.to_owned();
    }
    if total == 1 {
        return "0.00%".into();
    }
    format!("{:.2}%", index as f64 / (total - 1) as f64 * 100.0)
}

/// ColorStop.AuthoredOffset for a non-empty position.
/// strconv.ParseFloat accepts digit separators, so `1_50%` is 150% and clamps.
fn authored_stop_offset(position: &str) -> Option<f64> {
    let position = position.trim();
    let (number, divisor) = if let Some(rest) = position.strip_suffix('%') {
        (rest.trim(), 100.0)
    } else {
        (position, 1.0)
    };
    let value = d2_rs_core::parse_d2_float(number)?;
    value.is_finite().then_some(value / divisor)
}

/// color.parseLinearGradientDirection.
fn linear_direction(direction: &str) -> (String, String, String, String) {
    let (coordinates, angle) = linear_gradient_vector(direction);
    let precision = if angle { 2 } else { 0 };
    let [x1, y1, x2, y2] = coordinates.map(|v| format!("{:.precision$}%", v * 100.0));
    (x1, y1, x2, y2)
}

pub(super) fn linear_gradient_vector(direction: &str) -> ([f64; 4], bool) {
    let direction = direction.trim();
    if let Some(dir) = direction.strip_prefix("to ") {
        let (mut xs, mut ys, mut xe, mut ye) = (0.5, 0.5, 0.5, 0.5);
        for part in dir.split_whitespace() {
            match part {
                "left" => (xs, xe) = (1.0, 0.0),
                "right" => (xs, xe) = (0.0, 1.0),
                "top" => (ys, ye) = (1.0, 0.0),
                "bottom" => (ys, ye) = (0.0, 1.0),
                _ => {}
            }
        }
        return ([xs, ys, xe, ye], false);
    }
    if let Some(angle) = direction.strip_suffix("deg")
        && let Some(degrees) = d2_rs_core::parse_d2_float(angle.trim()).filter(|v| v.is_finite())
    {
        let [x1, y1, x2, y2] = degree_gradient_vector(degrees);
        return ([x1, y1, x2, y2], true);
    }
    ([0.0, 0.0, 0.0, 1.0], false)
}

/// `math.Mod` then `math.Sincos` projected onto the unit box.
/// amd64 is plain `0.5 ± d*half`; arm64 fuses each term.
fn degree_gradient_vector(degrees: f64) -> [f64; 4] {
    let radians = (degrees % 360.0) * (std::f64::consts::PI / 180.0);
    let dx = gomath::sin(radians);
    let dy = -gomath::cos(radians);
    let half = (dx.abs() + dy.abs()) / 2.0;
    [
        go_fmsub(dx, half, 0.5),
        go_fmsub(dy, half, 0.5),
        go_fmadd(dx, half, 0.5),
        go_fmadd(dy, half, 0.5),
    ]
}

/// color.GradientForBox. Axis-aligned angles and non-positive or square boxes
/// keep the authored spelling. The converted angle is `strconv` `%v`.
pub(crate) fn gradient_for_box(paint: &str, width: f64, height: f64) -> String {
    if width == height || width <= 0.0 || height <= 0.0 {
        return paint.to_owned();
    }
    let Some(params) = paint.strip_prefix("linear-gradient(") else {
        return paint.to_owned();
    };
    let Some((direction, stops)) = params.split_once(',') else {
        return paint.to_owned();
    };
    let Some(angle) = direction.trim().strip_suffix("deg") else {
        return paint.to_owned();
    };
    let Some(degrees) = d2_rs_core::parse_d2_float(angle.trim()).filter(|v| v.is_finite()) else {
        return paint.to_owned();
    };
    if degrees % 90.0 == 0.0 {
        return paint.to_owned();
    }
    let radians = (degrees % 360.0) * (std::f64::consts::PI / 180.0);
    let sin = gomath::sin(radians);
    let cos = gomath::cos(radians);
    let unit = (width * sin).atan2(height * cos) * (180.0 / std::f64::consts::PI);
    format!(
        "linear-gradient({}deg,{stops}",
        super::geo::go_format_v(unit)
    )
}

/// Shape.ResolveGradientAngles.
pub(crate) fn resolve_shape_gradient_angles(s: &mut crate::target::TargetShape) {
    let (w, h) = (s.width as f64, s.height as f64);
    s.fill = gradient_for_box(&s.fill, w, h);
    s.stroke = gradient_for_box(&s.stroke, w, h);
    let (lw, lh) = (s.label_width as f64, s.label_height as f64);
    s.color = gradient_for_box(&s.color, lw, lh);
    if let Some(fill) = s.label_fill.clone() {
        let rewritten = gradient_for_box(&fill, lw, lh);
        if rewritten != fill {
            s.label_fill = Some(rewritten);
        }
    }
}

/// Connection.ResolveGradientAngles. Stroke uses GradientBounds; the label
/// color uses the label box; fill uses LabelFillBounds.
pub(crate) fn resolve_connection_gradient_angles(c: &mut TargetConnection) {
    if c.stroke.starts_with("linear-gradient(") && c.stroke.contains("deg") {
        let (w, h) = connection_gradient_size(c, &c.route_points());
        c.stroke = gradient_for_box(&c.stroke, w, h);
    }
    let (lw, lh) = (c.label_width as f64, c.label_height as f64);
    c.color = gradient_for_box(&c.color, lw, lh);
    let (fw, fh) = if c.language.is_empty() {
        (lw + 8.0, lh + 6.0)
    } else {
        (lw, lh)
    };
    if let Some(fill) = c.fill.clone() {
        let rewritten = gradient_for_box(&fill, fw, fh);
        if rewritten != fill {
            c.fill = Some(rewritten);
        }
    }
}

pub(super) fn connection_gradient_size(c: &TargetConnection, route: &[Point]) -> (f64, f64) {
    let stroke = c.rendered_stroke_width();
    let (_, src_height) = arrowhead_dimensions(&c.src_arrow, stroke);
    let (_, dst_height) = arrowhead_dimensions(&c.dst_arrow, stroke);
    let min_size = 1.0_f64.max(stroke).max(src_height).max(dst_height);
    let (tl, br) = route_get_bounding_box(route);
    let (w, h) = (br.x - tl.x, br.y - tl.y);
    (w.max(min_size), h.max(min_size))
}

// d2svg/connection_gradient.go. Each piece samples the authored stops in its
// own coordinate system.
#[derive(Clone, Copy)]
pub(super) struct Matrix([f64; 6]);

impl Matrix {
    pub(super) const IDENTITY: Self = Self::scale(1.0, 1.0);

    pub(super) const fn translate(x: f64, y: f64) -> Self {
        Self([1.0, 0.0, 0.0, 1.0, x, y])
    }

    pub(super) const fn scale(x: f64, y: f64) -> Self {
        Self([x, 0.0, 0.0, y, 0.0, 0.0])
    }

    pub(super) fn rotate(angle: f64) -> Self {
        let (s, c) = (gomath::sin(angle), gomath::cos(angle));
        Self([c, s, -s, c, 0.0, 0.0])
    }

    pub(super) fn mul(self, right: Self) -> Self {
        let [a, b, c, d, e, f] = self.0;
        let [ra, rb, rc, rd, re, rf] = right.0;
        Self([
            go_fmadd(a, ra, c * rb),
            go_fmadd(b, ra, d * rb),
            go_fmadd(a, rc, c * rd),
            go_fmadd(b, rc, d * rd),
            go_fmadd(a, re, c * rf) + e,
            go_fmadd(b, re, d * rf) + f,
        ])
    }

    pub(super) fn endpoint(p: Point, angle: f64) -> Self {
        Self::rotate(-angle).mul(Self::translate(-p.x, -p.y))
    }

    pub(super) fn marker_suffix(self) -> String {
        let [a, b, c, d, e, f] = self.0.map(super::geo::go_format_v);
        super::render::hash(&format!("{{{a} {b} {c} {d} {e} {f}}}"))
    }
}

pub(super) fn define_gradient(out: &mut String, defs: &mut BTreeSet<String>, gradient: &Gradient) {
    if defs.insert(gradient.id.clone()) {
        write!(out, "<defs>{}</defs>", gradient_to_svg(gradient)).unwrap();
    }
}

pub(super) struct ConnectionGradient {
    base: Gradient,
    bounds: Matrix,
}

impl ConnectionGradient {
    pub(super) fn new(c: &TargetConnection, route: &[Point], base: Gradient) -> Self {
        let (width, height) = connection_gradient_size(c, route);
        let (tl, br) = route_get_bounding_box(route);
        let (w, h) = (br.x - tl.x, br.y - tl.y);
        let bounds = Matrix::translate(tl.x - (width - w) / 2.0, tl.y - (height - h) / 2.0)
            .mul(Matrix::scale(width, height));
        Self { base, bounds }
    }

    pub(super) fn define(&self, out: &mut String, defs: &mut BTreeSet<String>) {
        define_gradient(out, defs, &self.base);
    }

    pub(super) fn paint(
        &self,
        out: &mut String,
        defs: &mut BTreeSet<String>,
        world_to_local: Matrix,
    ) -> String {
        let [a, b, c, d, e, f] = world_to_local.mul(self.bounds).0.map(format_float);
        let transform = format!("matrix({a} {b} {c} {d} {e} {f})");
        let id = unique_gradient_id(&format!("{}{transform}", self.base.id));
        if defs.insert(id.clone()) {
            let base = &self.base.id;
            let kind = if self.base.kind == "linear" {
                "linearGradient"
            } else {
                "radialGradient"
            };
            write!(out, r##"<defs><{kind} id="{id}" gradientUnits="userSpaceOnUse" gradientTransform="{transform}" href="#{base}" xlink:href="#{base}""##).unwrap();
            if kind == "linearGradient" {
                let ([x1, y1, x2, y2], _) = linear_gradient_vector(&self.base.direction);
                let [x1, y1, x2, y2] = [x1, y1, x2, y2].map(format_float);
                write!(out, r#" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}""#).unwrap();
            } else {
                out.push_str(r#" cx="0.5" cy="0.5" r="0.5""#);
            }
            out.push_str("/></defs>");
        }
        format!("url(#{id})")
    }
}

#[derive(Default)]
pub(super) struct PathEndpoints {
    first: Point,
    last: Point,
    first_angle: Option<f64>,
    last_angle: f64,
}

impl PathEndpoints {
    pub(super) fn move_to(&mut self, point: Point) {
        self.first = point;
        self.last = point;
    }

    pub(super) fn add(&mut self, point: Point) {
        if point != self.last {
            self.last_angle = gomath::atan2(point.y - self.last.y, point.x - self.last.x);
            self.first_angle.get_or_insert(self.last_angle);
        }
        self.last = point;
    }

    pub(super) fn placement(&self, is_target: bool) -> Matrix {
        if is_target {
            Matrix::endpoint(self.last, self.last_angle)
        } else {
            Matrix::endpoint(self.first, self.first_angle.unwrap_or(0.0))
        }
    }
}

#[cfg(test)]
mod connection_gradient_tests {
    use super::super::render::{RenderOpts, render};
    use crate::target::TargetDiagram;

    #[test]
    fn gradient_marker_inherits_stops_from_the_shaft() {
        // Pinned v0.10.0 d2svg.TestConnectionGradientCoordinates, with a
        // horizontal route so the bounding-box padding is also exercised.
        let diagram = TargetDiagram::decode_json(
            br#"{"connections":[{
                "id":"edge", "opacity":1, "strokeWidth":4, "srcArrow":"none", "dstArrow":"triangle",
                "stroke":"linear-gradient(to right, red, blue)",
                "route":[{"x":20,"y":10},{"x":80,"y":10}]
            }]}"#,
        )
        .unwrap()
        .unwrap();
        let svg = render(&diagram, &RenderOpts::default()).unwrap();
        let svg = std::str::from_utf8(&svg).unwrap();
        let doc = roxmltree::Document::parse(svg).unwrap();
        let by_id = |id: &str| {
            doc.descendants()
                .find(|n| n.attribute("id") == Some(id))
                .unwrap()
        };
        let reference = |node: roxmltree::Node<'_, '_>, attr| {
            let url = node.attribute(attr).unwrap();
            by_id(
                url.strip_prefix("url(#")
                    .unwrap()
                    .strip_suffix(')')
                    .unwrap(),
            )
        };
        let shaft = doc
            .descendants()
            .find(|n| n.has_attribute("marker-end"))
            .unwrap();
        let shaft_gradient = reference(shaft, "stroke");
        let marker = reference(shaft, "marker-end");
        let polygon = marker
            .children()
            .find(|n| n.has_tag_name("polygon"))
            .unwrap();
        let marker_gradient = reference(polygon, "fill");
        assert_eq!(
            shaft_gradient.attribute("gradientTransform"),
            Some("matrix(60 0 0 20 20 0)")
        );
        assert_eq!(
            marker_gradient.attribute("gradientTransform"),
            Some("matrix(60 0 0 20 -44 0)")
        );
        for node in [shaft_gradient, marker_gradient] {
            assert_eq!(node.attribute("gradientUnits"), Some("userSpaceOnUse"));
        }
        assert_eq!(
            shaft_gradient.attribute("href"),
            marker_gradient.attribute("href")
        );
        let stops = by_id(
            shaft_gradient
                .attribute("href")
                .unwrap()
                .strip_prefix('#')
                .unwrap(),
        );
        assert_eq!(
            stops.children().filter(|n| n.has_tag_name("stop")).count(),
            2
        );
    }
}

/// Minimal SHA-1 (crypto/sha1) for gradient identifiers.
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let mut message = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for block in message.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in block.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha1_matches_known_vectors() {
        assert_eq!(
            unique_gradient_id("abc"),
            "grad-a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        assert_eq!(
            unique_gradient_id(""),
            "grad-da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );
    }

    #[test]
    fn theme_colors_and_gradients() {
        assert!(is_theme_color("AA4") && is_theme_color("N7") && is_theme_color("N5N7"));
        assert!(!is_theme_color("N8") && !is_theme_color("AB2") && !is_theme_color("b1"));
        assert_eq!(darken("N5N7").as_deref(), Ok("N4"));
        assert!(is_gradient("linear-gradient(#000, #fff)"));
        assert!(!is_gradient("linear-gradient()"));
        assert!(is_opaque_literal("#fff") && is_opaque_literal("red"));
        assert!(!is_opaque_literal("#fff0") && !is_opaque_literal("N1"));
    }

    #[test]
    fn degree_vectors_match_v0_10_1() {
        // lib/color/gradient.go LinearGradientVector, `go run` of v0.10.1 on
        // each architecture: arm64 Go fuses the multiply-adds.
        #[cfg(target_arch = "aarch64")]
        let cases = [
            (
                "0deg",
                [
                    0x3fe0000000000000,
                    0x3ff0000000000000,
                    0x3fe0000000000000,
                    0,
                ],
            ),
            (
                "45deg",
                [
                    0x3c998d4d0da05570,
                    0x3ff0000000000000,
                    0x3fefffffffffffff,
                    0x3c6765753908cd20,
                ],
            ),
            (
                "90deg",
                [
                    0,
                    0x3fe0000000000000,
                    0x3ff0000000000000,
                    0x3fdfffffffffffff,
                ],
            ),
            (
                "180deg",
                [
                    0x3fdfffffffffffff,
                    0xbca0000000000000,
                    0x3fe0000000000001,
                    0x3ff0000000000000,
                ],
            ),
            (
                "225deg",
                [
                    0x3ff0000000000000,
                    0xbca52a4712eeaefb,
                    0x3c6765753908cd20,
                    0x3ff0000000000001,
                ],
            ),
            (
                "12.5deg",
                [
                    0x3fd7bd313a49059f,
                    0x3ff150d1fd793472,
                    0x3fe4216762db7d30,
                    0xbfb50d1fd7934720,
                ],
            ),
            (
                "-45deg",
                [
                    0x3fefffffffffffff,
                    0x3ff0000000000000,
                    0x3c998d4d0da05570,
                    0x3c6765753908cd20,
                ],
            ),
        ];
        #[cfg(not(target_arch = "aarch64"))]
        let cases = [
            (
                "0deg",
                [
                    0x3fe0000000000000,
                    0x3ff0000000000000,
                    0x3fe0000000000000,
                    0,
                ],
            ),
            (
                "45deg",
                [
                    0x3ca0000000000000,
                    0x3ff0000000000000,
                    0x3fefffffffffffff,
                    0,
                ],
            ),
            (
                "90deg",
                [
                    0,
                    0x3fe0000000000000,
                    0x3ff0000000000000,
                    0x3fdfffffffffffff,
                ],
            ),
            (
                "180deg",
                [
                    0x3fdfffffffffffff,
                    0xbca0000000000000,
                    0x3fe0000000000001,
                    0x3ff0000000000000,
                ],
            ),
            (
                "225deg",
                [
                    0x3ff0000000000000,
                    0xbca0000000000000,
                    0,
                    0x3ff0000000000000,
                ],
            ),
            (
                "12.5deg",
                [
                    0x3fd7bd313a49059f,
                    0x3ff150d1fd793472,
                    0x3fe4216762db7d30,
                    0xbfb50d1fd7934720,
                ],
            ),
            (
                "-45deg",
                [
                    0x3fefffffffffffff,
                    0x3ff0000000000000,
                    0x3ca0000000000000,
                    0,
                ],
            ),
        ];
        for (direction, want) in cases {
            let (got, angle) = linear_gradient_vector(direction);
            assert!(angle, "{direction}");
            assert_eq!(got.map(f64::to_bits), want, "{direction}");
        }
    }

    #[test]
    fn gradient_for_box_matches_v0_10_1() {
        let cases = [
            (
                "linear-gradient(45deg, red, blue)",
                200.0,
                100.0,
                "linear-gradient(63.43494882292201deg, red, blue)",
            ),
            (
                "linear-gradient(45deg, red, blue)",
                100.0,
                100.0,
                "linear-gradient(45deg, red, blue)",
            ),
            (
                "linear-gradient(90deg, red, blue)",
                200.0,
                100.0,
                "linear-gradient(90deg, red, blue)",
            ),
            (
                "linear-gradient(12.5deg, #fff, #000)",
                640.0,
                480.0,
                "linear-gradient(16.467304371251373deg, #fff, #000)",
            ),
            (
                "linear-gradient(45deg,red,blue)",
                300.0,
                100.0,
                "linear-gradient(71.56505117707799deg,red,blue)",
            ),
            (
                "linear-gradient(-30deg, red)",
                80.0,
                40.0,
                "linear-gradient(-49.10660535086909deg, red)",
            ),
            (
                "linear-gradient(to right, red, blue)",
                200.0,
                100.0,
                "linear-gradient(to right, red, blue)",
            ),
        ];
        for (paint, w, h, want) in cases {
            assert_eq!(gradient_for_box(paint, w, h), want, "{paint} {w} {h}");
        }
    }

    #[test]
    fn inverse_contrast_matches_v0_10_1() {
        let cases = [
            ([255, 255, 255], [0, 0, 0]),
            ([0, 0, 0], [255, 255, 255]),
            ([30, 30, 46], [225, 225, 209]),
            ([128, 128, 128], [0, 0, 0]),
            ([200, 180, 40], [55, 75, 215]),
        ];
        for (bg, want) in cases {
            assert_eq!(inverse_contrast(bg), want, "{bg:?}");
        }
    }

    #[test]
    fn stop_offsets_clamp_like_v0_10_1() {
        // lib/color/gradient.go gradientStopOffset + AuthoredOffset.
        // strconv.ParseFloat accepts `1_50` as 150 and clamps; in-range
        // separators keep the authored spelling.
        let g = Gradient {
            kind: "linear".into(),
            id: "g".into(),
            color_stops: vec![
                ("red".into(), "1_50%".into()),
                ("blue".into(), "-1_0%".into()),
                ("green".into(), "1_0%".into()),
                ("black".into(), "foo".into()),
            ],
            ..Gradient::default()
        };
        assert_eq!(
            gradient_to_svg(&g),
            "<linearGradient id=\"g\" x1=\"0%\" y1=\"0%\" x2=\"0%\" y2=\"100%\">\n\
             <stop offset=\"100%\" stop-color=\"red\" />\n\
             <stop offset=\"0%\" stop-color=\"blue\" />\n\
             <stop offset=\"1_0%\" stop-color=\"green\" />\n\
             <stop offset=\"foo\" stop-color=\"black\" />\n\
             </linearGradient>"
        );
        let parsed = parse_gradient("linear-gradient(red -10%, blue 150%, green)").unwrap();
        let svg = gradient_to_svg(&parsed);
        assert!(svg.contains("offset=\"0%\" stop-color=\"red\""), "{svg}");
        assert!(svg.contains("offset=\"100%\" stop-color=\"blue\""), "{svg}");
        assert!(
            svg.contains("offset=\"100.00%\" stop-color=\"green\""),
            "{svg}"
        );
    }
}
