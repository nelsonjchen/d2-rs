// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.9.0 d2svg LaTeX labels: the `Language == "latex"` branches of
// d2renderers/d2svg/d2svg.go drawConnection (1235-1249) and drawShape
// (2079-2109), which call d2renderers/d2latex.Render (mathjax.Render from
// github.com/d2lang/mathjax-go v0.1.0). The MathJax SVG itself comes from
// d2_rs_math::render_exact, which refuses rather than approximates any
// output it cannot reproduce byte-for-byte.

use std::fmt::Write as _;

use super::element::{ThemableElement, Theme};
use super::geo::Point;
use super::label::Position;
use super::shape::Shape;
use super::svgtext::format_float;
use crate::target::{TargetConnection, TargetShape};

// d2svg.go strips these from the LaTeX SVG output before embedding it.
const XML_DECL: &str = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
const DOCTYPE: &str = r#"<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.0//EN" "http://www.w3.org/TR/2001/REC-SVG-20010904/DTD/svg10.dtd">"#;

/// d2latex.Render, then latexLabel's default-stylesheet glyph compaction.
fn d2latex_render(tex: &str) -> Result<String, String> {
    // d2latex.Render validates before installing the parse-error wrapper.
    d2_rs_math::validate_input(tex).map_err(|error| error.to_string())?;
    let svg =
        d2_rs_math::render_exact(tex).map_err(|error| format!("latex failed to parse: {error}"))?;
    let svg = svg.replace(XML_DECL, "").replace(DOCTYPE, "");
    // latex.go: only the default stylesheet may rewrite glyph `d` attributes.
    if super::stylesheet::uses_default_stylesheet() {
        Ok(compact_mathjax_glyphs(&svg))
    } else {
        Ok(svg)
    }
}

/// drawShape's LaTeX label.
pub(crate) fn shape_label(
    w: &mut String,
    s: &TargetShape,
    sh: &dyn Shape,
    theme: Option<&Theme>,
) -> Result<(), String> {
    let render = d2latex_render(&s.label)?;
    let mut g = ThemableElement::new("g", theme);
    let mut position = Position::from_string(s.label_position_str());
    if position == Position::Unset {
        position = Position::InsideMiddleCenter;
    }
    let b = if position.is_outside() {
        sh.get_box()
    } else {
        sh.get_inner_box()
    };
    let label_tl = s.label_top_left(position, &b);
    g.set_translate(label_tl.x, label_tl.y);
    if s.motion_scale.0 != 0.0 {
        write!(g.transform, " scale({})", format_float(s.motion_scale.0)).unwrap();
    }
    g.color = s.get_font_color();
    g.content = render;
    w.push_str(&g.render());
    Ok(())
}

/// drawConnection's LaTeX label.
pub(crate) fn connection_label(
    w: &mut String,
    c: &TargetConnection,
    label_tl: Point,
    theme: Option<&Theme>,
) -> Result<(), String> {
    let render = d2latex_render(&c.label)?;
    let mut g = ThemableElement::new("g", theme);
    g.set_translate(label_tl.x, label_tl.y);
    g.color.clone_from(&c.color);
    g.content = render;
    w.push_str(&g.render());
    Ok(())
}

// latex.go compactMathJaxGlyphs. Only rewrite `d` on MathJax glyph paths.
fn compact_mathjax_glyphs(markup: &str) -> String {
    const PREFIX: &str = "<path data-c=\"";
    const PATH_ATTR: &str = "\" d=\"";
    let mut out = String::new();
    let mut cache: std::collections::HashMap<&str, String> = std::collections::HashMap::new();
    let mut copied = 0usize;
    let mut scan = 0usize;
    while let Some(rel) = markup[scan..].find(PREFIX) {
        scan += rel + PREFIX.len();
        let Some(end_code) = markup[scan..].find('"') else {
            break;
        };
        scan += end_code;
        if !markup[scan..].starts_with(PATH_ATTR) {
            continue;
        }
        let start = scan + PATH_ATTR.len();
        let Some(end) = markup[start..].find('"') else {
            break;
        };
        scan = start + end;
        let d = &markup[start..scan];
        // The cache lives for one label. Skip unusually large outlines, and
        // bound the number of different glyphs retained from long formulas.
        if d.len() > 16 << 10 {
            continue;
        }
        let short = if let Some(cached) = cache.get(d) {
            cached.clone()
        } else {
            let short = compact_glyph_path(d);
            if cache.len() < 128 {
                cache.insert(d, short.clone());
            }
            short
        };
        if short.len() < d.len() {
            if copied == 0 {
                out.reserve(markup.len());
            }
            out.push_str(&markup[copied..start]);
            out.push_str(&short);
            copied = scan;
        }
    }
    if copied == 0 {
        return markup.to_owned();
    }
    out.push_str(&markup[copied..]);
    out
}

// latex.go compactGlyphPath. Uppercase integer commands only; anything else
// stays verbatim so a foreign path grammar is never rewritten.
fn compact_glyph_path(d: &str) -> String {
    let bytes = d.as_bytes();
    if bytes.is_empty() || bytes[0] != b'M' {
        return d.to_owned();
    }
    let mut out = String::with_capacity(d.len());
    let mut x = 0i64;
    let mut y = 0i64;
    let mut move_x = 0i64;
    let mut move_y = 0i64;
    let mut previous = 0u8;
    let mut i = 0usize;
    while i < bytes.len() {
        let op = bytes[i];
        i += 1;
        let n = match op {
            b'Z' => {
                out.push('Z');
                x = move_x;
                y = move_y;
                previous = b'Z';
                continue;
            }
            b'H' | b'V' => 1,
            b'M' | b'L' | b'T' => 2,
            b'Q' => 4,
            _ => return d.to_owned(),
        };
        let mut abs = [0i64; 4];
        let mut relative = [0i64; 4];
        let mut origin = [x, y, x, y];
        if op == b'V' {
            origin[0] = y;
        }
        for k in 0..n {
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            let negative = i < bytes.len() && bytes[i] == b'-';
            if negative {
                i += 1;
            }
            let digits = i;
            let mut v = 0i64;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                let Some(next) = v
                    .checked_mul(10)
                    .and_then(|value| value.checked_add(i64::from(bytes[i] - b'0')))
                else {
                    return d.to_owned();
                };
                if next > 1 << 20 {
                    return d.to_owned();
                }
                v = next;
                i += 1;
            }
            if digits == i {
                return d.to_owned();
            }
            if negative {
                v = -v;
            }
            abs[k] = v;
            relative[k] = v - origin[k];
        }
        let absolute = glyph_command(op, previous, &abs[..n]);
        let delta = glyph_command(op + (b'a' - b'A'), previous, &relative[..n]);
        if delta.len() < absolute.len() {
            out.push_str(&delta);
            previous = op + (b'a' - b'A');
        } else {
            out.push_str(&absolute);
            previous = op;
        }
        match op {
            b'H' => x = abs[0],
            b'V' => y = abs[0],
            _ => {
                x = abs[n - 2];
                y = abs[n - 1];
            }
        }
        if op == b'M' {
            move_x = x;
            move_y = y;
        }
    }
    out
}

// latex.go glyphCommand. A leading minus delimits a number, so a repeated
// drawing command disappears before a negative first operand.
fn glyph_command(op: u8, previous: u8, values: &[i64]) -> String {
    let mut dst = String::new();
    if op != previous || op == b'M' || op == b'm' || values[0] >= 0 {
        dst.push(op as char);
    }
    for (i, value) in values.iter().enumerate() {
        if i > 0 && *value >= 0 {
            dst.push(' ');
        }
        dst.push_str(&value.to_string());
    }
    dst
}

#[cfg(test)]
mod tests {
    use super::{compact_glyph_path, compact_mathjax_glyphs};

    #[test]
    fn compact_glyph_path_matches_v0_10_1_vectors() {
        for path in [
            "M500 500L501 499L490 480L479 470Z",
            "M400 400Q403 405 411 420T410 411T400 405",
            "M-10 -3H-11H-12V-4V-5M510 500L511 503ZM512 501H513V502Z",
            "M100 100M101 101M102 102Z",
            "M1048576 -1048576L-1048576 1048576Z",
        ] {
            let got = compact_glyph_path(path);
            assert!(got.len() < path.len(), "did not shorten {path:?}: {got}");
        }
        for path in [
            "",
            "M0",
            "M1 2L3",
            "M4 5L6 7 8 9",
            "M1 2q3 4 5 6",
            "M3.5 4",
            "M0 0C1 2 3 4 5 6",
            "M1 2L+10 -10",
            "M1e2 20",
            "M0 0L1048577 4",
        ] {
            assert_eq!(compact_glyph_path(path), path);
        }
    }

    #[test]
    fn compact_mathjax_glyphs_rewrites_only_matching_d() {
        let d = "M100 200L101 201Z";
        let variant = "M100 200H101Z";
        let other =
            format!(r#"<path d="{d}"/><path data-c="1" fill="red" d="{d}"/><text>{d}</text>"#);
        let large = format!("M{} 0", "0".repeat(16 << 10));
        let input = |a: &str, b: &str| {
            format!(
                r#"{other}<path data-c="1" d="{a}"/><path data-c="1" d="{b}" transform="scale(2)"/> <path data-c="2" d="{a}"/><path data-c="3" d="{large}"/>"#
            )
        };
        assert_eq!(
            compact_mathjax_glyphs(&input(d, variant)),
            input("M100 200l1 1Z", "M100 200h1Z")
        );
    }
}
