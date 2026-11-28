// SPDX-License-Identifier: MPL-2.0
//! Sampled sketch fills from D2 v0.10.0 d2renderers/d2sketch/pencil_fill.go.

use std::borrow::Cow;
use std::fmt::Write as _;

use d2_rs_math::svg_color;

use super::super::geo::{go_fmadd, go_fmsub, go_fnmsub};
use super::super::markup::{
    attr, float_attr, href_attributes, literal_id, local_iri, open_element, render_attributes,
};
use super::super::svgtext::{format_float, svg_id};
use super::{Position, TargetShape, ThemableElement, color};

pub(crate) fn valid_pencil_paint(paint: &str) -> bool {
    if color::is_theme_color(paint) {
        return true;
    }
    if let Some(digits) = paint.strip_prefix('#') {
        return matches!(digits.len(), 3 | 6) && digits.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let lower = d2_rs_core::ir::go_lowercase_text(paint);
    matches!(lower.as_str(), "currentcolor" | "transparent")
        || svg_color::css_named_rgb(&lower).is_some()
}

/// A single user-space paint server covers the entire silhouette, including
/// the separate walls and rim of a cylinder.
pub(super) fn pencil_paint(
    s: &TargetShape,
    original: String,
    diagram_hash: &str,
    x: i64,
    y: i64,
    output: &mut String,
) -> String {
    let Some(t) = &s.sketch_fill_transition else {
        return original;
    };
    if s.width <= 0 || s.height <= 0 {
        return original;
    }
    let (mut paper, mut ink, mut progress) = (&t.from, &t.to, t.progress.0);
    if ink.eq_ignore_ascii_case("transparent") || ink.eq_ignore_ascii_case("none") {
        std::mem::swap(&mut paper, &mut ink);
        progress = 1.0 - progress;
    }
    if progress <= 0.0 {
        return paper.clone();
    }
    if progress >= 1.0 {
        return ink.clone();
    }

    let (width, height) = (s.width as f64, s.height as f64);
    let count = ((width + height) / 8.0).ceil().min(64.0) as usize;
    let step = (width + height) / count as f64;
    let settle = ((progress - 0.72) / 0.28).max(0.0);
    let settle_squared = settle * settle;
    let settle_weight = 3.0 - 2.0 * settle;
    // Match the Go arm64 compiler's contractions in SamplePencilFill.
    let graphite_opacity = 0.18 * go_fmsub(settle_squared, settle_weight, 1.0);
    let half_step = go_fmadd(0.32, settle_squared * settle_weight, 0.19);
    let mut path = String::new();
    for i in 0..count {
        let center_step = i as f64 + 0.5;
        let center = center_step * step;
        let start = 0.70 * i as f64 / (count - 1).max(1) as f64;
        let length = ((progress - start) / 0.20).clamp(0.0, 1.0);
        if length == 0.0 {
            break;
        }
        let mut lo = go_fnmsub(center_step, step, width).max(0.0) - step;
        let mut hi = height.min(center) + step;
        if i % 2 == 1 {
            std::mem::swap(&mut lo, &mut hi);
        }
        let end = go_fmadd(hi - lo, length, lo);
        let lo_x = go_fnmsub(center_step, step, lo);
        let end_x = go_fnmsub(center_step, step, end);
        let mut band = [
            (go_fmsub(half_step, step, lo_x), lo),
            (go_fmadd(half_step, step, lo_x), lo),
            (go_fmadd(half_step, step, end_x), end),
            (go_fmsub(half_step, step, end_x), end),
        ];
        if i % 2 == 1 {
            band.swap(0, 2);
        }
        for ((x, y), command) in band.into_iter().zip(['M', 'L', 'L', 'L']) {
            write!(path, "{command}{} {}", format_float(x), format_float(y)).unwrap();
        }
        path.push('Z');
    }

    let id = literal_id(&format!("pencil-{diagram_hash}-{}", svg_id(&s.id)));
    let stroke_id = format!("{}-strokes", id.as_str());
    output.push_str("<defs>");
    write!(
        output,
        "<path{} />",
        render_attributes(&[attr("id", &stroke_id), attr("d", path)])
    )
    .unwrap();
    output.push_str(&open_element(
        "pattern",
        &[
            attr("id", id.as_str()),
            attr("patternUnits", "userSpaceOnUse"),
            attr("x", x.to_string()),
            attr("y", y.to_string()),
            attr("width", s.width.to_string()),
            attr("height", s.height.to_string()),
            attr("viewBox", format!("0 0 {} {}", s.width, s.height)),
        ],
    ));
    let mut background = ThemableElement::new("rect", None);
    background.width = width;
    background.height = height;
    background.fill.clone_from(paper);
    output.push_str(&background.render());

    let mut pencil = ThemableElement::new("use", None);
    pencil.add_attributes(href_attributes(format!("#{stroke_id}")));
    pencil.fill.clone_from(ink);
    output.push_str(&pencil.render());
    if graphite_opacity > 0.0 {
        pencil.fill = "N1".into();
        pencil.add_attributes([float_attr("opacity", graphite_opacity)]);
        output.push_str(&pencil.render());
    }
    output.push_str("</pattern></defs>");
    local_iri(&id)
}

pub(super) fn texture_paint<'a>(s: &'a TargetShape, rendered_fill: &'a str) -> Cow<'a, str> {
    let Some(t) = &s.sketch_fill_transition else {
        return Cow::Borrowed(rendered_fill);
    };
    let progress = t.progress.0;
    if progress == 0.0 {
        return Cow::Borrowed(&t.from);
    }
    if progress == 1.0 {
        return Cow::Borrowed(&t.to);
    }
    let (Some(from), Some(to)) = (svg_color::parse(&t.from), svg_color::parse(&t.to)) else {
        // Preserve unresolved theme tokens for both light and dark themes.
        return Cow::Borrowed(if progress < 0.5 { &t.from } else { &t.to });
    };
    Cow::Owned(interpolate_hex(from, to, progress))
}

fn interpolate_hex(from: [f64; 4], to: [f64; 4], progress: f64) -> String {
    let [r1, g1, b1, a1] = from.map(|c| (c * 255.0).round());
    let [r2, g2, b2, a2] = to.map(|c| (c * 255.0).round());
    let alpha = go_fmadd(a2 - a1, progress, a1);
    let weight = if a1 != a2 && alpha > 0.0 {
        progress * a2 / alpha
    } else {
        progress
    };
    let mix = |a, b| go_fmadd(b - a, weight, a).round() as u8;
    let mut fill = format!("#{:02x}{:02x}{:02x}", mix(r1, r2), mix(g1, g2), mix(b1, b2));
    let alpha = alpha.round() as u8;
    if alpha != 255 {
        write!(fill, "{alpha:02x}").unwrap();
    }
    fill
}

pub(crate) fn markdown_background(s: &TargetShape, sketch: bool) -> Cow<'_, str> {
    if sketch && let Some(t) = &s.sketch_fill_transition {
        let position = Position::from_string(s.label_position_str());
        if t.progress.0 > 0.0
            && t.progress.0 < 1.0
            && !position.is_outside()
            && !position.is_border()
        {
            return Cow::Borrowed("");
        }
        return texture_paint(s, &s.fill);
    }
    Cow::Borrowed(&s.fill)
}
