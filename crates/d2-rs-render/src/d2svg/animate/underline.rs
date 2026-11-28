// SPDX-License-Identifier: MPL-2.0
// Port of the plain label ink effects in d2svg/object_writer.go.

use super::super::element::{ThemableElement, Theme};
use super::super::geo::{go_fmadd, go_fmsub};
use super::super::markup::attr;
use super::super::render::render_text;
use super::super::svgtext::{escape_text, format_float};
use crate::target::TargetMarkdownStrike;

/// Complementary clips relative to the browser's actual glyph run.
pub(crate) fn clips(progress: f64) -> (String, String) {
    let right = format_float((1.0 - progress) * 100.0);
    let left = format_float(progress * 100.0);
    (
        format!("inset(-100% {right}% -100% -100%) fill-box"),
        format!("inset(-100% -100% -100% {left}%) fill-box"),
    )
}

pub(crate) fn write_label(
    out: &mut String,
    text: &mut ThemableElement<'_>,
    label: &str,
    height: f64,
    progress: Option<f64>,
) {
    if let Some(progress) = progress {
        const UNDERLINE: &str = " text-underline";
        if text.class_name.ends_with(UNDERLINE) {
            text.class_name
                .truncate(text.class_name.len() - UNDERLINE.len());
        }
        if progress == 1.0 {
            text.class_name.push_str(UNDERLINE);
        } else if progress > 0.0 {
            let mut plain_text = text.clone();
            let mut ink = text.clone();
            let (decorated, plain) = clips(progress);
            plain_text.style.push_str(&format!(";clip-path:{plain}"));
            ink.class_name.push_str(UNDERLINE);
            ink.style
                .push_str(&format!(";clip-path:{decorated};user-select:none"));
            ink.add_attributes([attr("aria-hidden", "true")]);

            let line_height =
                height / (label.bytes().filter(|&byte| byte == b'\n').count() + 1) as f64;
            for line in label.split('\n') {
                plain_text.content = escape_text(line);
                ink.content.clone_from(&plain_text.content);
                out.push_str(&plain_text.render());
                out.push_str(&ink.render());
                plain_text.y += line_height;
                ink.y += line_height;
            }
            return;
        }
    }
    text.content = render_text(label, text.x, height);
    out.push_str(&text.render());
}

/// objectWriter.plainStrike and MarkdownStrikeTransition.PlainRules.
pub(crate) fn write_strike(
    out: &mut String,
    text: &ThemableElement<'_>,
    strike: &TargetMarkdownStrike,
    width: f64,
    font_size: f64,
    theme: Option<&Theme>,
    linked: bool,
) {
    if strike.progress.0 >= 1.0 {
        return;
    }
    let left = text.x - width / 2.0;
    let y = go_fmsub(0.3, font_size, text.y);
    for [start, end] in &strike.plain_ranges {
        let mut rule = ThemableElement::new("rect", theme);
        rule.x = go_fmadd(start.0, width, left);
        rule.y = y;
        rule.width = (end.0 - start.0) * width * (1.0 - strike.progress.0);
        rule.height = (font_size / 16.0).max(1.0);
        rule.fill.clone_from(&text.fill);
        if linked {
            rule.class_name = "text-link".into();
        }
        out.push_str(&rule.render());
    }
}
