// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.10.1 d2renderers/d2svg/stylesheet.go and the compact
// writeDiagramCSS / WriteAnimationStylesWithTransitions path in d2svg.go.

use std::fmt::Write as _;
use std::sync::LazyLock;

use super::fonts::FontCorpora;
use super::render::{BASE_STYLESHEET, RenderOpts};
use crate::target::TargetDiagram;

/// d2svg.UsesDefaultStylesheet. True unless a caller replaced BaseStylesheet.
pub(crate) fn uses_default_stylesheet() -> bool {
    true
}

fn theme_rule_whitespace(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

/// d2svg.compactCSS. Caller-supplied CSS and font data URLs never pass through it.
pub(crate) fn compact_css(css: &str) -> String {
    let css = css.as_bytes();
    let mut out = Vec::with_capacity(css.len());
    let mut prev = 0u8;
    let mut i = 0;
    while i < css.len() {
        let c = css[i];
        if theme_rule_whitespace(c) {
            while i + 1 < css.len() && theme_rule_whitespace(css[i + 1]) {
                i += 1;
            }
            if prev != 0
                && i + 1 < css.len()
                && !b"{};,>:".contains(&prev)
                && !b"{};,>".contains(&css[i + 1])
            {
                out.push(b' ');
            }
            i += 1;
            continue;
        }
        if c == b';' {
            let mut next = i + 1;
            while next < css.len() && theme_rule_whitespace(css[next]) {
                next += 1;
            }
            if next < css.len() && css[next] == b'}' {
                i += 1;
                continue;
            }
        }
        out.push(c);
        // Apple ImageIO skips the rule immediately following a nested at-rule
        // unless whitespace separates them.
        if c == b'}' && prev == b'}' {
            out.push(b' ');
        }
        prev = c;
        i += 1;
    }
    String::from_utf8(out)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

fn compact_base_stylesheet() -> &'static str {
    static CACHED: LazyLock<String> = LazyLock::new(|| compact_css(BASE_STYLESHEET));
    &CACHED
}

fn base_without_blend() -> &'static str {
    static CACHED: LazyLock<String> = LazyLock::new(|| drop_blend_rule(compact_base_stylesheet()));
    &CACHED
}

/// `regexp.MustCompile(\.blend\{[^{}]*\}).ReplaceAllString`.
fn drop_blend_rule(css: &str) -> String {
    let bytes = css.as_bytes();
    let needle = b".blend{";
    let mut out = String::with_capacity(css.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(needle) {
            let body = &bytes[i + needle.len()..];
            if let Some(end) = body.iter().position(|c| *c == b'}')
                && !body[..end].contains(&b'{')
            {
                i += needle.len() + end + 1;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

/// svgstyle.FontFace. Embedded WOFF and WOFF2 data URLs stay unquoted.
pub(crate) fn font_face(scope: &str, class: &str, family: &str, uri: &str) -> String {
    let embedded = uri.starts_with("data:application/font-woff;base64,")
        || uri.starts_with("data:font/woff2;base64,");
    let needs_quotes =
        !embedded || uri.contains([' ', '\t', '\r', '\n', '\u{000c}', '(', ')', '\'', '"', '\\']);
    let uri = if needs_quotes {
        format!("\"{uri}\"")
    } else {
        uri.to_owned()
    };
    let selector = if scope.is_empty() {
        format!(".{class}")
    } else {
        format!(".{scope} .{class}")
    };
    format!("{selector}{{font-family:{family}}}@font-face{{font-family:{family};src:url({uri})}}")
}

/// svgstyle.StyleText.
pub(crate) fn style_text(css: &str) -> String {
    if css.contains(['<', '&']) || css.contains("]]>") {
        format!("<![CDATA[{}]]>", css.replace("]]>", "]]]]><![CDATA[>"))
    } else {
        css.to_owned()
    }
}

/// d2svg.closeStyle. Ordinary CSS stays plain XML text.
pub(crate) fn close_style(buf: &mut String, content_start: usize) {
    let css = &buf[content_start..];
    if css.contains(['<', '&']) || css.contains("]]>") {
        let text = style_text(css);
        buf.truncate(content_start);
        buf.push_str(&text);
    }
    buf.push_str("</style>");
}

fn write_cdata(buf: &mut String, css: &str) {
    buf.push_str(&css.replace("]]>", "]]]]><![CDATA[>"));
}

/// d2svg.writeDiagramCSS. Leaves the compact stylesheet open for pattern or
/// animation rules. Returns the content offset `close_style` expects, or 0
/// when the legacy elements were already closed.
pub(crate) fn write_diagram_css(
    buf: &mut String,
    hash: &str,
    source: &str,
    font_family: Option<&str>,
    mono_font_family: Option<&str>,
    corpus: &str,
    corpora: Option<&FontCorpora>,
    classes: Option<&std::collections::BTreeSet<String>>,
    theme: &str,
    custom_fonts: &d2_rs_text::d2fonts::CustomFonts,
    compact: bool,
) -> Result<usize, String> {
    if !compact {
        super::fonts::embed_fonts(
            buf,
            hash,
            source,
            font_family,
            mono_font_family,
            corpus,
            corpora,
            custom_fonts,
        )?;
        buf.push_str(r#"<style type="text/css"><![CDATA["#);
        write_cdata(buf, BASE_STYLESHEET);
        write_cdata(buf, theme);
        buf.push_str("]]></style>");
        return Ok(0);
    }
    buf.push_str("<style>");
    let start = buf.len();
    super::fonts::write_font_css(
        buf,
        hash,
        source,
        font_family,
        mono_font_family,
        corpus,
        corpora,
        custom_fonts,
        true,
    )?;
    // Unknown classes can introduce a blend at runtime, including a
    // user-defined D2 class with that name.
    if classes.is_none() || classes.is_some_and(|classes| classes.contains("blend")) {
        buf.push_str(compact_base_stylesheet());
    } else {
        buf.push_str(base_without_blend());
    }
    buf.push_str(&compact_css(theme));
    Ok(start)
}

/// d2svg.WriteAnimationStylesWithTransitions.
pub(crate) fn write_animation_styles(
    buf: &mut String,
    diagram_hash: &str,
    source: &str,
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    transitions: &str,
) -> Result<(), String> {
    let mut stylesheet = super::theme_css::theme_css(
        diagram_hash,
        opts.theme_id,
        opts.dark_theme_id,
        opts.theme_overrides.as_ref(),
        opts.dark_theme_overrides.as_ref(),
    )?;
    let (corpora, classes) = super::fonts::collect_font_corpora_and_classes(source);
    let compact = uses_default_stylesheet();
    if compact {
        stylesheet = match &classes {
            None => super::theme_css::prune_theme_css(&stylesheet, &[source]),
            Some(classes) => super::theme_css::prune_theme_css_with_classes(
                &stylesheet,
                Some(classes.clone()),
                &[],
            ),
        };
    }
    let start = write_diagram_css(
        buf,
        diagram_hash,
        source,
        diagram.font_family.as_deref(),
        diagram.mono_font_family.as_deref(),
        &diagram.get_nested_corpus()?,
        corpora.as_ref(),
        classes.as_ref(),
        &stylesheet,
        &opts.custom_fonts,
        compact,
    )?;
    if compact {
        buf.push_str(transitions);
        close_style(buf, start);
    }
    if opts.sketch == Some(true) {
        super::sketch::define_fill_patterns(buf, diagram_hash);
    }
    if !compact && !transitions.is_empty() {
        buf.push_str(r#"<style type="text/css"><![CDATA["#);
        write_cdata(buf, transitions);
        buf.push_str("]]></style>");
    }
    Ok(())
}

/// Compact fill-pattern rule appended to the open stylesheet.
pub(crate) fn write_pattern_rule(buf: &mut String, pattern: &str, diagram_hash: &str) {
    write!(
        buf,
        ".{pattern}-overlay{{fill:url(#{pattern}-{diagram_hash});mix-blend-mode:multiply}}"
    )
    .unwrap();
}
