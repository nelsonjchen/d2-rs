// SPDX-License-Identifier: MPL-2.0
//! Sampled sketch fills from D2 v0.10.0 d2renderers/d2sketch/pencil_fill.go.

use std::borrow::Cow;
use std::fmt::Write as _;

use d2_rs_math::svg_color;

use super::super::markup::{
    attr, float_attr, href_attributes, literal_id, local_iri, open_element, render_attributes,
};
use super::super::svgtext::{format_float, svg_id};
use super::{Position, TargetShape, ThemableElement, color};
use crate::sketch_fill::SketchFillTransition;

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
    let width = s.width as f64;
    let height = s.height as f64;
    let Some(fill) = transition(s).and_then(|t| t.sample(width, height)) else {
        return original;
    };
    if fill.bands.is_empty() {
        return fill.paper.to_owned();
    }
    let mut path = String::new();
    for band in fill.bands {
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
    background.fill = fill.paper.to_owned();
    output.push_str(&background.render());

    let mut pencil = ThemableElement::new("use", None);
    pencil.add_attributes(href_attributes(format!("#{stroke_id}")));
    pencil.fill = fill.ink.to_owned();
    output.push_str(&pencil.render());
    if fill.graphite_opacity > 0.0 {
        pencil.fill = "N1".into();
        pencil.add_attributes([float_attr("opacity", fill.graphite_opacity)]);
        output.push_str(&pencil.render());
    }
    output.push_str("</pattern></defs>");
    local_iri(&id)
}

fn transition(s: &TargetShape) -> Option<SketchFillTransition<'_>> {
    let t = s.sketch_fill_transition.as_ref()?;
    Some(SketchFillTransition {
        from: &t.from,
        to: &t.to,
        progress: t.progress.0,
    })
}

pub(super) fn texture_paint<'a>(s: &'a TargetShape, rendered_fill: &'a str) -> Cow<'a, str> {
    transition(s).map_or(
        Cow::Borrowed(rendered_fill),
        SketchFillTransition::texture_paint,
    )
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
