// SPDX-License-Identifier: MPL-2.0
//! Markdown strike transitions shared by SVG and the native scene builder:
//! rectangle interpolation and lib/textmeasure/markdown_strike.go planning.

struct Boundary<Color> {
    x: f64,
    y: f64,
    paint: Color,
    old: i32,
    new: i32,
}

pub struct StrikeRectangles<Color> {
    edges: std::iter::Peekable<std::vec::IntoIter<Boundary<Color>>>,
    old: i32,
    new: i32,
    progress: f64,
}

/// Sweep the old and new rectangles' boundaries in paint order.
/// Each tuple is a rectangle's left edge, top, width and color role.
pub fn tween_strike_rectangles<Color: Copy + Ord>(
    previous: impl Iterator<Item = (f64, f64, f64, Color)>,
    current: impl Iterator<Item = (f64, f64, f64, Color)>,
    progress: f64,
) -> StrikeRectangles<Color> {
    let boundaries = |(x, y, width, paint), is_old| {
        [(x, 1), (x + width, -1)].map(|(x, step)| Boundary {
            x,
            y,
            paint,
            old: if is_old { step } else { 0 },
            new: if is_old { 0 } else { step },
        })
    };
    let mut edges: Vec<_> = previous
        .flat_map(|span| boundaries(span, true))
        .chain(current.flat_map(|span| boundaries(span, false)))
        .collect();
    edges.sort_unstable_by(|a, b| {
        a.y.total_cmp(&b.y)
            .then(a.paint.cmp(&b.paint))
            .then(a.x.total_cmp(&b.x))
    });
    StrikeRectangles {
        edges: edges.into_iter().peekable(),
        old: 0,
        new: 0,
        progress,
    }
}

impl<Color> Iterator for StrikeRectangles<Color> {
    type Item = (f64, f64, f64, Color);

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(edge) = self.edges.next() {
            self.old += edge.old;
            self.new += edge.new;
            let fraction = match (self.old == 0, self.new == 0) {
                (true, true) => continue,
                (true, false) => self.progress,
                (false, true) => 1.0 - self.progress,
                (false, false) => 1.0,
            };
            let width = (self.edges.peek()?.x - edge.x) * fraction;
            if width > 0.0 {
                return Some((edge.x, edge.y, width, edge.paint));
            }
        }
        None
    }
}

/// A token of golang.org/x/net/html's Tokenizer over Goldmark output:
/// its kind, its raw byte range and, for tags, the lowercase name and
/// whether attributes follow.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlKind {
    Text,
    StartTag,
    EndTag,
    SelfClosingTag,
    Other,
}

struct HtmlToken<'a> {
    kind: HtmlKind,
    raw: &'a str,
    name: String,
    has_attr: bool,
}

impl HtmlToken<'_> {
    /// Tokenizer.Text for a text token: newlines converted, then unescaped.
    fn text(&self) -> String {
        let text = self.raw.replace("\r\n", "\n").replace('\r', "\n");
        if !text.contains('&') {
            return text;
        }
        String::from_utf8_lossy(&crate::markdown::html::unescape_html(text.as_bytes())).into_owned()
    }
}

fn is_html_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t' | 0x0c)
}

/// x/net/html Tokenizer.Next over a complete input, including its raw text
/// elements. Comments, doctypes and bogus comments are `Other`.
fn html_tokens(src: &str) -> Vec<HtmlToken<'_>> {
    let bytes = src.as_bytes();
    let mut tokens = Vec::new();
    let mut text_start = 0;
    let mut i = 0;
    let mut raw_end_tag: Option<String> = None;
    fn push_text<'a>(tokens: &mut Vec<HtmlToken<'a>>, src: &'a str, from: usize, to: usize) {
        if to > from {
            tokens.push(HtmlToken {
                kind: HtmlKind::Text,
                raw: &src[from..to],
                name: String::new(),
                has_attr: false,
            });
        }
    }
    while i < bytes.len() {
        if let Some(name) = raw_end_tag.take() {
            // readRawOrRCDATA: everything up to the matching end tag is text.
            let lower = src[i..].to_ascii_lowercase();
            let needle = format!("</{name}");
            let mut end = bytes.len();
            let mut from = 0;
            while let Some(found) = lower[from..].find(&needle) {
                let at = from + found;
                let next = bytes.get(i + at + needle.len()).copied();
                if next.is_none_or(|b| is_html_space(b) || b == b'/' || b == b'>') {
                    end = i + at;
                    break;
                }
                from = at + 1;
            }
            push_text(&mut tokens, src, i, end);
            i = end;
            text_start = i;
            continue;
        }
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let next = bytes.get(i + 1).copied();
        let closing = next == Some(b'/');
        let name_start = if closing { i + 2 } else { i + 1 };
        let letter = bytes.get(name_start).is_some_and(u8::is_ascii_alphabetic);
        if !letter {
            let other_end = if src[i..].starts_with("<!--") {
                src[i + 4..]
                    .find("-->")
                    .map_or(bytes.len(), |n| i + 4 + n + 3)
            } else if next == Some(b'!') || next == Some(b'?') || closing {
                if closing && bytes.get(i + 2) == Some(&b'>') {
                    // "</>" is ignored.
                    push_text(&mut tokens, src, text_start, i);
                    i += 3;
                    text_start = i;
                    continue;
                }
                src[i..].find('>').map_or(bytes.len(), |n| i + n + 1)
            } else {
                i += 1;
                continue;
            };
            push_text(&mut tokens, src, text_start, i);
            tokens.push(HtmlToken {
                kind: HtmlKind::Other,
                raw: &src[i..other_end],
                name: String::new(),
                has_attr: false,
            });
            i = other_end;
            text_start = i;
            continue;
        }
        push_text(&mut tokens, src, text_start, i);
        let mut j = name_start;
        while j < bytes.len() && !is_html_space(bytes[j]) && bytes[j] != b'/' && bytes[j] != b'>' {
            j += 1;
        }
        let name = src[name_start..j].to_ascii_lowercase();
        let mut has_attr = false;
        loop {
            while j < bytes.len() && (is_html_space(bytes[j]) || bytes[j] == b'/') {
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            if bytes[j] == b'>' {
                j += 1;
                break;
            }
            has_attr = true;
            j += 1;
            while j < bytes.len()
                && !is_html_space(bytes[j])
                && !matches!(bytes[j], b'=' | b'/' | b'>')
            {
                j += 1;
            }
            while j < bytes.len() && is_html_space(bytes[j]) {
                j += 1;
            }
            if bytes.get(j) == Some(&b'=') {
                j += 1;
                while j < bytes.len() && is_html_space(bytes[j]) {
                    j += 1;
                }
                match bytes.get(j) {
                    Some(&quote) if quote == b'"' || quote == b'\'' => {
                        j = src[j + 1..]
                            .find(quote as char)
                            .map_or(bytes.len(), |n| j + 1 + n + 1);
                    }
                    _ => {
                        while j < bytes.len() && !is_html_space(bytes[j]) && bytes[j] != b'>' {
                            j += 1;
                        }
                    }
                }
            }
        }
        let kind = if closing {
            HtmlKind::EndTag
        } else if j >= 2 && bytes[j - 1] == b'>' && bytes[j - 2] == b'/' {
            HtmlKind::SelfClosingTag
        } else {
            HtmlKind::StartTag
        };
        if kind == HtmlKind::StartTag
            && matches!(
                name.as_str(),
                "iframe"
                    | "noembed"
                    | "noframes"
                    | "noscript"
                    | "plaintext"
                    | "script"
                    | "style"
                    | "textarea"
                    | "title"
                    | "xmp"
            )
        {
            raw_end_tag = Some(name.clone());
        }
        tokens.push(HtmlToken {
            kind,
            raw: &src[i..j],
            name,
            has_attr,
        });
        i = j;
        text_start = i;
    }
    push_text(&mut tokens, src, text_start, bytes.len());
    tokens
}

fn is_strike_tag(name: &str) -> bool {
    matches!(name, "del" | "s" | "strike")
}

fn may_contain_strike(source: &str) -> bool {
    source.contains(['~', '<'])
}

/// lib/textmeasure markdownWithoutStrike: the rendered markup without its
/// strike tags, and the struck byte ranges within it.
fn markdown_without_strike(source: &str) -> (String, Vec<[usize; 2]>) {
    let rendered = crate::markdown::html::render_markdown_html(source.as_bytes());
    let mut plain = String::new();
    let mut spans: Vec<[usize; 2]> = Vec::new();
    let mut depth = 0;
    for token in html_tokens(&rendered) {
        match token.kind {
            HtmlKind::StartTag | HtmlKind::EndTag if is_strike_tag(&token.name) => {
                if token.kind == HtmlKind::StartTag {
                    depth += 1;
                } else if depth > 0 {
                    depth -= 1;
                }
                continue;
            }
            HtmlKind::Text if depth > 0 && !token.raw.is_empty() => {
                let (start, end) = (plain.len(), plain.len() + token.raw.len());
                match spans.last_mut() {
                    Some(last) if last[1] == start => last[1] = end,
                    _ => spans.push([start, end]),
                }
            }
            _ => {}
        }
        plain.push_str(token.raw);
    }
    (plain, spans)
}

/// lib/textmeasure MarkdownStrikeChanged: whether only the struck ranges of
/// a Markdown label changed, compared on the rendered markup.
pub fn markdown_strike_changed(from: &str, to: &str) -> bool {
    if from == to || !may_contain_strike(from) && !may_contain_strike(to) {
        return false;
    }
    let (a, sa) = markdown_without_strike(from);
    let (b, sb) = markdown_without_strike(to);
    a == b && sa != sb
}

/// lib/textmeasure PlainMarkdownStrikes: the struck literal byte ranges of a
/// matching single paragraph. `Some(empty)` is a match without strikes;
/// `None` means different wording or formatting.
pub fn plain_markdown_strikes(plain: &str, markdown: &str) -> Option<Vec<[usize; 2]>> {
    if plain.is_empty() || plain.contains(['\r', '\n']) {
        return None;
    }
    let rendered = crate::markdown::html::render_markdown_html(markdown.as_bytes());
    let body = rendered.trim().strip_prefix("<p>")?.strip_suffix("</p>")?;
    let mut spans = Vec::new();
    let (mut offset, mut start, mut depth) = (0, 0, 0_i32);
    for token in html_tokens(body) {
        match token.kind {
            HtmlKind::Text => {
                let text = token.text();
                if !plain[offset..].starts_with(text.as_str()) {
                    return None;
                }
                offset += text.len();
            }
            HtmlKind::StartTag | HtmlKind::EndTag => {
                if token.has_attr || !is_strike_tag(&token.name) {
                    return None;
                }
                if token.kind == HtmlKind::StartTag {
                    if depth == 0 {
                        start = offset;
                    }
                    depth += 1;
                } else {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                    if depth == 0 && offset > start {
                        spans.push([start, offset]);
                    }
                }
            }
            HtmlKind::SelfClosingTag | HtmlKind::Other => return None,
        }
    }
    (offset == plain.len() && depth == 0).then_some(spans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words_match_struck_markdown() {
        // d2lib/ink_transitions_test.go TestPlainMarkdownStrikeRoundTrip.
        assert_eq!(
            plain_markdown_strikes("Retired API", "~~Retired API~~"),
            Some(vec![[0, 11]])
        );
        assert_eq!(
            plain_markdown_strikes("Version 1 active", "Version ~~1~~ active"),
            Some(vec![[8, 9]])
        );
        assert_eq!(plain_markdown_strikes("Healthy", "Healthy"), Some(vec![]));
        assert_eq!(
            plain_markdown_strikes("a & b", "~~a~~ & b"),
            Some(vec![[0, 1]])
        );
        // Other formatting or wording is not a strike-only change.
        assert_eq!(
            plain_markdown_strikes("Use old API", "Use **old** API"),
            None
        );
        assert_eq!(
            plain_markdown_strikes("Use old API", "Use ~~new~~ API"),
            None
        );
        assert_eq!(plain_markdown_strikes("a\nb", "a ~~b~~"), None);
    }

    #[test]
    fn strike_only_markdown_edits() {
        assert!(markdown_strike_changed("webhook v1", "webhook ~~v1~~"));
        assert!(markdown_strike_changed("~~a~~ b", "a ~~b~~"));
        assert!(!markdown_strike_changed("webhook v1", "webhook v2"));
        assert!(!markdown_strike_changed("~~a~~", "~~a~~"));
        assert!(!markdown_strike_changed("a *b*", "a b"));
    }
}
