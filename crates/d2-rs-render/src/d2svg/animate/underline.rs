// SPDX-License-Identifier: MPL-2.0
// Port of d2svg.objectWriter.animatedUnderline and svg.UnderlineClips.

use super::super::element::ThemableElement;
use super::super::markup::attr;
use super::super::render::render_text;
use super::super::svgtext::{escape_text, format_float};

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
    mut text: ThemableElement<'_>,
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
            let mut ink = text.clone();
            let (decorated, plain) = clips(progress);
            text.style.push_str(&format!(";clip-path:{plain}"));
            ink.class_name.push_str(UNDERLINE);
            ink.style
                .push_str(&format!(";clip-path:{decorated};user-select:none"));
            ink.add_attributes([attr("aria-hidden", "true")]);

            let line_height =
                height / (label.bytes().filter(|&byte| byte == b'\n').count() + 1) as f64;
            for line in label.split('\n') {
                text.content = escape_text(line);
                ink.content.clone_from(&text.content);
                out.push_str(&text.render());
                out.push_str(&ink.render());
                text.y += line_height;
                ink.y += line_height;
            }
            return;
        }
    }
    text.content = render_text(label, text.x, height);
    out.push_str(&text.render());
}
