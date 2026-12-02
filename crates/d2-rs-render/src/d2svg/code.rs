// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.9.0 d2svg code labels: the `Language != ""` chroma branches of
// d2renderers/d2svg/d2svg.go drawShape (2126-2189) and drawConnection
// (1266-1312), plus d2renderers/d2svg/code.go (svgEscaper, styleToSVG,
// styleAttr; themselves copied from chroma's SVG formatter). Chroma v2.27.0
// lexing (lexers.Get/Fallback, Tokenise, SplitTokensIntoLines) and style
// lookup (styles.Get, Style.Get, svg.StyleEntryToSVG) come from
// d2_rs_text::code.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use d2_rs_text::code::{self, chroma_style};

use super::element::{ThemableElement, Theme};
use super::geo::{self, Point};
use super::markdown::MarkdownRenderer;
use super::svgtext::format_float;
use crate::target::{TargetConnection, TargetShape};

/// lib/textmeasure.CODE_LINE_HEIGHT.
const CODE_LINE_HEIGHT: f64 = 1.3;
/// d2renderers/d2fonts.FONT_SIZE_M.
const FONT_SIZE_M: i64 = 16;

/// lexers.Get(language), falling back to lexers.Fallback, then
/// lexer.Tokenise(nil, label) and chroma.SplitTokensIntoLines.
fn token_lines(language: &str, label: &str) -> Result<Vec<Vec<code::Token>>, String> {
    let tokens = match code::lexer_name(language) {
        // lexers.Fallback: PlaintextRules (`.+` / `\n` as Text) after the
        // default TokeniseOptions' EnsureLF.
        None => code::plain(&label.replace("\r\n", "\n").replace('\r', "\n")),
        Some(name) => code::tokenize(language, label).ok_or_else(|| {
            format!("unsupported: {language} label (untranslated Chroma lexer {name})")
        })?,
    };
    Ok(code::split_lines(tokens))
}

/// code.go escapeCodeText. Walks bytes, matching utf8.DecodeRune: spaces and
/// tabs become U+00A0, quotes and CR/LF stay literal, and each C0 control,
/// U+FFFE, U+FFFF, or invalid UTF-8 byte becomes one U+FFFD.
fn escape_code_text(text: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let c = text[i];
        if c < 0x80 {
            match c {
                b'&' => out.push_str("&amp;"),
                b'<' => out.push_str("&lt;"),
                b'>' => out.push_str("&gt;"),
                b' ' => out.push('\u{00a0}'),
                b'\t' => out.push_str("\u{00a0}\u{00a0}\u{00a0}\u{00a0}"),
                b'\n' | b'\r' => out.push(c as char),
                0x00..=0x1f => out.push('\u{FFFD}'),
                _ => out.push(c as char),
            }
            i += 1;
            continue;
        }
        let (rune, width) = decode_xml_rune(&text[i..]);
        if (rune == 0xFFFD && width == 1) || rune == 0xFFFE || rune == 0xFFFF {
            out.push('\u{FFFD}');
        } else {
            out.push_str(std::str::from_utf8(&text[i..i + width]).unwrap());
        }
        i += width;
    }
    out
}

/// utf8.DecodeRune: a valid sequence returns its scalar and width; an invalid
/// leading byte returns (U+FFFD, 1).
fn decode_xml_rune(bytes: &[u8]) -> (u32, usize) {
    let valid = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) if err.valid_up_to() > 0 => {
            std::str::from_utf8(&bytes[..err.valid_up_to()]).unwrap()
        }
        Err(_) => return (0xFFFD, 1),
    };
    let scalar = valid.chars().next().unwrap();
    (scalar as u32, scalar.len_utf8())
}

/// code.go styleAttr.
fn style_attr(styles: &std::collections::BTreeMap<i32, String>, kind: &str) -> String {
    let Some(mut tt) = chroma_style::token_type(kind) else {
        return String::new();
    };
    if !styles.contains_key(&tt) {
        tt = chroma_style::sub_category(tt);
        if !styles.contains_key(&tt) {
            tt = chroma_style::category(tt);
            if !styles.contains_key(&tt) {
                return String::new();
            }
        }
    }
    let mut out = styles[&tt].clone();
    let mut classes = Vec::new();
    if out.contains(r#"font-weight="bold""#) {
        out = out.replacen(r#"font-weight="bold""#, "", 1);
        classes.push("text-mono-bold");
    }
    if out.contains(r#"font-style="italic""#) {
        out = out.replacen(r#"font-style="italic""#, "", 1);
        classes.push("text-mono-italic");
    }
    if !classes.is_empty() {
        out.push_str(&format!(r#"class="{}""#, classes.join(" ")));
    }
    out.trim().to_owned()
}

/// The shared `<text>` line loop of both branches.
fn write_lines(
    w: &mut String,
    lines: &[Vec<code::Token>],
    dark: bool,
    text_class: &str,
    fill: &str,
    override_color: bool,
) {
    let styles = if override_color {
        chroma_style::svg_styles_overridden(dark)
    } else {
        chroma_style::svg_styles(dark)
    };
    let fill_attr = if fill.is_empty() {
        String::new()
    } else {
        format!(r#" fill="{}""#, super::markup::escape_attribute(fill))
    };
    for (index, tokens) in lines.iter().enumerate() {
        // 1+float64(index)*lineHeight: Go ARM64 fuses this into FMADDD.
        let y = geo::go_fmadd(index as f64, CODE_LINE_HEIGHT, 1.0);
        write!(
            w,
            r#"<text class="{text_class}" x="0" y="{}em"{fill_attr}>"#,
            format_float(y)
        )
        .unwrap();
        for token in tokens {
            let text = escape_code_text(token.value.as_bytes());
            let attr = style_attr(styles, token.kind);
            if attr.is_empty() {
                w.push_str(&text);
            } else {
                write!(w, "<tspan {attr}>{text}</tspan>").unwrap();
            }
        }
        w.push_str("</text>");
    }
}

fn code_font_paint(
    w: &mut String,
    defined: &mut BTreeSet<String>,
    markdown: &MarkdownRenderer<'_>,
    color: &str,
    label_width: i64,
    label_height: i64,
    enabled: bool,
) -> (String, String) {
    let mut text_class = "text-mono".to_owned();
    if !enabled {
        return (text_class, String::new());
    }
    let projected =
        super::color::paint_in_box(w, defined, color, 0.0, 0.0, label_width, label_height);
    let (class, fill) = markdown.fill_paint(&projected);
    if !class.is_empty() {
        text_class.push(' ');
        text_class.push_str(&class);
    }
    (text_class, fill)
}

fn font_size_style(font_size: i64) -> String {
    if font_size != FONT_SIZE_M {
        format!(r#" style="font-size:{font_size}""#)
    } else {
        String::new()
    }
}

/// drawShape's syntax-highlighted code label.
pub(crate) fn shape_code(
    w: &mut String,
    s: &TargetShape,
    b: &geo::Box,
    theme: Option<&Theme>,
    defined: &mut BTreeSet<String>,
    markdown: &MarkdownRenderer<'_>,
) -> Result<(), String> {
    let (text_class, fill) = code_font_paint(
        w,
        defined,
        markdown,
        &s.color,
        s.label_width,
        s.label_height,
        s.code_font_color,
    );
    for is_light in [true, false] {
        // d2svg.go tokenises once per theme pass: Chroma's Raku mutators
        // rewrite the shared lexer rules, so the dark pass can differ.
        let lines = token_lines(&s.language, &s.label)?;
        let dark = !is_light;
        let class = if is_light { "light-code" } else { "dark-code" };
        write!(
            w,
            r#"<g transform="translate({} {})" class="{class}"{}>"#,
            format_float(b.top_left.x),
            format_float(b.top_left.y),
            font_size_style(s.font_size)
        )
        .unwrap();
        let mut rect = ThemableElement::new("rect", theme);
        if s.sequence_role == "note" {
            rect.width = b.width;
            rect.height = b.height;
        } else {
            rect.width = s.width as f64;
            rect.height = s.height as f64;
            rect.stroke.clone_from(&s.stroke);
        }
        rect.class_name = "shape".into();
        rect.style = format!(
            "fill:{};stroke-width:{};",
            chroma_style::background(dark),
            format_float(s.rendered_stroke_width())
        );
        w.push_str(&rect.render());
        // Padding = 0.5em
        let padding = s.font_size as f64 / 2.0;
        write!(
            w,
            r#"<g transform="translate({} {})">"#,
            format_float(padding),
            format_float(padding)
        )
        .unwrap();
        write_lines(w, &lines, dark, &text_class, &fill, s.code_font_color);
        w.push_str("</g></g>");
    }
    Ok(())
}

/// drawConnection's syntax-highlighted code label.
pub(crate) fn connection_label(
    w: &mut String,
    c: &TargetConnection,
    label_tl: Point,
    _theme: Option<&Theme>,
    defined: &mut BTreeSet<String>,
    markdown: &MarkdownRenderer<'_>,
) -> Result<(), String> {
    let (text_class, fill) = code_font_paint(
        w,
        defined,
        markdown,
        &c.color,
        c.label_width,
        c.label_height,
        c.code_font_color,
    );
    for is_light in [true, false] {
        // Tokenised per theme pass, as in drawConnection.
        let lines = token_lines(&c.language, &c.label)?;
        let class = if is_light { "light-code" } else { "dark-code" };
        write!(
            w,
            r#"<g transform="translate({} {})" class="{class}"{}>"#,
            format_float(label_tl.x),
            format_float(label_tl.y),
            font_size_style(c.font_size)
        )
        .unwrap();
        write_lines(w, &lines, !is_light, &text_class, &fill, c.code_font_color);
        w.push_str("</g>");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn style_attr_moves_bold_and_italic_into_classes_like_code_go() {
        let mut styles = std::collections::BTreeMap::new();
        styles.insert(
            1000,
            r##"fill="#cba6f7" font-weight="bold" font-style="italic""##.to_owned(),
        );
        styles.insert(3100, r##"fill="#a6e3a1""##.to_owned());
        // Exact, then SubCategory, then Category lookups.
        assert_eq!(
            style_attr(&styles, "KeywordType"),
            r##"fill="#cba6f7"  class="text-mono-bold text-mono-italic""##
        );
        assert_eq!(
            style_attr(&styles, "LiteralStringDouble"),
            r##"fill="#a6e3a1""##
        );
        assert_eq!(style_attr(&styles, "Punctuation"), "");
        assert_eq!(
            escape_code_text(b"a <b>\t&\"c\""),
            "a\u{00a0}&lt;b&gt;\u{00a0}\u{00a0}\u{00a0}\u{00a0}&amp;\"c\""
        );
        assert_eq!(
            escape_code_text("]]>\u{1}\u{fffe}".as_bytes()),
            "]]&gt;\u{fffd}\u{fffd}"
        );
    }

    #[test]
    fn unknown_languages_use_the_plaintext_fallback() {
        let lines = token_lines("d2", "x: {\r\n  y\n}").unwrap();
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().flatten().all(|t| t.kind == "Text"));
    }

    #[test]
    fn escape_code_text_matches_v0_10_1_vectors() {
        // code_escaping_test.go TestEscapeCodeText.
        let cases: &[(&str, &[u8], &str)] = &[
            ("empty", b"", ""),
            (
                "plain_ascii",
                b"func main(){\"hello\" 'x'}",
                "func\u{00a0}main(){\"hello\"\u{00a0}'x'}",
            ),
            (
                "no_replacements_ascii",
                b"identifier_123\"quote\"'apos'",
                "identifier_123\"quote\"'apos'",
            ),
            (
                "indentation_spaces_and_tabs",
                b"\t  x := 1",
                "\u{00a0}\u{00a0}\u{00a0}\u{00a0}\u{00a0}\u{00a0}x\u{00a0}:=\u{00a0}1",
            ),
            (
                "valid_xml_whitespace",
                b"a\nb\rc\r\n\td",
                "a\nb\rc\r\n\u{00a0}\u{00a0}\u{00a0}\u{00a0}d",
            ),
            (
                "xml_entities_and_cdata_end",
                b"a & b < c > d ]]> \"e\" 'f'",
                "a\u{00a0}&amp;\u{00a0}b\u{00a0}&lt;\u{00a0}c\u{00a0}&gt;\u{00a0}d\u{00a0}]]&gt;\u{00a0}\"e\"\u{00a0}'f'",
            ),
            (
                "non_ascii_utf8_and_xml_boundaries",
                "é Ω 日本語 😀 \u{7f} \u{80} \u{a0} \u{D7FF} \u{E000} \u{FFFD} \u{10000} \u{10FFFF}"
                    .as_bytes(),
                "é\u{00a0}Ω\u{00a0}日本語\u{00a0}😀\u{00a0}\u{7f}\u{00a0}\u{80}\u{00a0}\u{a0}\u{00a0}\u{D7FF}\u{00a0}\u{E000}\u{00a0}\u{FFFD}\u{00a0}\u{10000}\u{00a0}\u{10FFFF}",
            ),
            (
                "control_chars",
                b"a\x00b\x07c\x08d\x0be\x0cf\x1b[31mred\x1b[0mg\x1fh",
                "a\u{FFFD}b\u{FFFD}c\u{FFFD}d\u{FFFD}e\u{FFFD}f\u{FFFD}[31mred\u{FFFD}[0mg\u{FFFD}h",
            ),
            (
                "xml_disallowed_noncharacters",
                "start\u{FFFE}mid\u{FFFF}end".as_bytes(),
                "start\u{FFFD}mid\u{FFFD}end",
            ),
            (
                "utf8_encoded_surrogates_and_invalid_utf8",
                b"a\xed\xa0\x80b\xed\xbf\xbfc\xc0\x80d\xe2\x82e\x80\xfff",
                "a\u{FFFD}\u{FFFD}\u{FFFD}b\u{FFFD}\u{FFFD}\u{FFFD}c\u{FFFD}\u{FFFD}d\u{FFFD}\u{FFFD}e\u{FFFD}\u{FFFD}f",
            ),
            ("single_char_tokens", b"\x1b", "\u{FFFD}"),
            ("single_nonchar_token", "\u{FFFE}".as_bytes(), "\u{FFFD}"),
            ("single_invalid_byte_token", b"\xff", "\u{FFFD}"),
            (
                "mixed_edges",
                "\u{0}\t<&> é\u{FFFF}\u{7}".as_bytes(),
                "\u{FFFD}\u{00a0}\u{00a0}\u{00a0}\u{00a0}&lt;&amp;&gt;\u{00a0}é\u{FFFD}\u{FFFD}",
            ),
        ];
        for (name, input, want) in cases {
            assert_eq!(escape_code_text(input), *want, "{name}");
            assert!(std::str::from_utf8(escape_code_text(input).as_bytes()).is_ok());
        }
        for byte in 0u8..=255 {
            let input = [byte];
            let want = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b' ' => "\u{00a0}",
                b'\t' => "\u{00a0}\u{00a0}\u{00a0}\u{00a0}",
                b'\n' | b'\r' => std::str::from_utf8(&input).unwrap(),
                b if !(0x20..0x80).contains(&b) => "\u{FFFD}",
                _ => std::str::from_utf8(&input).unwrap(),
            };
            assert_eq!(escape_code_text(&input), want, "byte {byte:#04x}");
        }
    }
}
