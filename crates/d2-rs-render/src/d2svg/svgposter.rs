// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.10.1 lib/svgposter: still alternatives for embedded animated
// SVG images. Byte ranges follow encoding/xml Decoder.InputOffset so splices
// match Go.

use super::geo::go_format_v;
use super::svgtext::escape_text;
use base64::Engine as _;
use std::collections::HashMap;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XHTML_NS: &str = "http://www.w3.org/1999/xhtml";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const XML_URL: &str = "http://www.w3.org/XML/1998/namespace";

/// lib/svg.FittedImageAttribute.
pub(crate) const FITTED_IMAGE_ATTRIBUTE: &str = "data-d2-image-fit";

const POSTER_STYLES: &str = "<style>g[data-d2-still]{display:none}@media(prefers-reduced-motion:reduce){g[data-d2-moving]{display:none!important}g[data-d2-still]{display:inline!important}}</style>";
const HTML_POSTER_STYLES: &str = "<style>img[data-d2-still]{display:none!important}@media(prefers-reduced-motion:reduce){img[data-d2-moving]{display:none!important}img[data-d2-still]{display:block!important}}</style>";
const DATA_PREFIX: &str = "data:image/svg+xml;base64,";
const MOVING_ATTR: &str = " data-d2-moving=\"\"";
const STILL_ATTR: &str = " data-d2-still=\"\"";
const MOVING_GROUP: &str = "<g data-d2-moving=\"\">";
const STILL_GROUP: &str = "</g><g data-d2-still=\"\">";

/// d2svg.go renderValidated passes 512<<20.
pub(crate) const RENDER_MAX_OUTPUT: i64 = 512 << 20;

/// svgposter.Images. `None` from the inner scan means the document is unchanged.
pub(crate) fn apply_images(doc: Vec<u8>, max_output: i64) -> Result<Vec<u8>, String> {
    match images(&doc, max_output)? {
        None => Ok(doc),
        Some(out) => Ok(out),
    }
}

fn images(doc: &[u8], max_output: i64) -> Result<Option<Vec<u8>>, String> {
    if !contains_fold_ascii(doc, "image/svg") {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut prev = 0usize;
    let mut html_posters = false;
    let mut style_at = 0usize;
    let mut decoder = Decoder::new(doc);
    loop {
        let at = decoder.offset();
        let token = match decoder.token() {
            Ok(Some(token)) => token,
            Ok(None) => break,
            Err(()) => return Ok(None),
        };
        let Token::Start { name, attrs } = token else {
            continue;
        };
        let in_svg = name.space.is_empty() || name.space == SVG_NS;
        let is_html_img = name.space == XHTML_NS && name.local == "img";
        if (in_svg && name.local == "g") || is_html_img {
            if has_poster_marker(&attrs) {
                if decoder.skip().is_err() {
                    return Ok(None);
                }
                continue;
            }
            if in_svg {
                continue;
            }
        }
        let is_svg_image = in_svg && name.local == "image";
        if !is_svg_image && !is_html_img {
            continue;
        }
        let start_end = decoder.offset();
        let Some(mark) = doc[at..start_end].iter().position(|b| *b == b'<') else {
            continue;
        };
        let at = at + mark;
        let start_tag = &doc[at..start_end];
        if start_tag.len() < 2 || start_tag[start_tag.len() - 1] != b'>' {
            continue;
        }
        let close_len = if start_tag[start_tag.len() - 2] == b'/' {
            2
        } else {
            1
        };

        if is_html_img {
            let Some(src) = find_html_image_source(&attrs, start_tag) else {
                continue;
            };
            if src.span.end >= start_tag.len() - close_len {
                continue;
            }
            let Some(data) = decode_svg_data_uri(&src.uri) else {
                continue;
            };
            let Some(poster) = static_svg(&data) else {
                continue;
            };
            if decoder.skip().is_err() {
                return Ok(None);
            }
            let elem_end = decoder.offset();
            let tail = &doc[start_end..elem_end];
            let open_body = &start_tag[..start_tag.len() - close_len];
            let close_delim = &start_tag[start_tag.len() - close_len..];
            let encoded_len = encoded_len(poster.len());
            let mut size = i64_len(start_tag) * 2
                + i64_len(tail) * 2
                + i64_len(MOVING_ATTR)
                + i64_len(STILL_ATTR)
                + i64_len(DATA_PREFIX)
                - i64_len_range(src.span.end - src.span.value)
                + encoded_len as i64;
            if prev == 0 {
                size += i64_len(POSTER_STYLES);
            }
            if over_limit(
                &[
                    out.len() as i64,
                    (at - prev) as i64,
                    size,
                    (doc.len() - elem_end) as i64,
                    i64_len(HTML_POSTER_STYLES),
                ],
                max_output,
            ) {
                return Err(limit_error(max_output));
            }
            out.extend_from_slice(&doc[prev..at]);
            if prev == 0 {
                style_at = out.len();
                out.extend_from_slice(POSTER_STYLES.as_bytes());
            }
            out.extend_from_slice(open_body);
            out.extend_from_slice(MOVING_ATTR.as_bytes());
            out.extend_from_slice(close_delim);
            out.extend_from_slice(tail);
            out.extend_from_slice(&open_body[..src.span.value]);
            out.extend_from_slice(DATA_PREFIX.as_bytes());
            out.extend_from_slice(STANDARD.encode(&poster).as_bytes());
            out.extend_from_slice(&open_body[src.span.end..]);
            out.extend_from_slice(STILL_ATTR.as_bytes());
            out.extend_from_slice(close_delim);
            out.extend_from_slice(tail);
            prev = elem_end;
            html_posters = true;
            continue;
        }

        let (href_attr, xlink_attr) = find_svg_image_sources(&attrs, start_tag);
        let mut repls: Vec<AttrReplacement> = Vec::new();
        if href_attr.found {
            let Some(data) = decode_svg_data_uri(&href_attr.uri) else {
                continue;
            };
            let Some(poster) = static_svg(&data) else {
                continue;
            };
            repls.push(AttrReplacement {
                span: href_attr.span,
                poster,
            });
            if xlink_attr.found {
                if xlink_attr.uri == href_attr.uri {
                    repls.push(AttrReplacement {
                        span: xlink_attr.span,
                        poster: repls[0].poster.clone(),
                    });
                } else if let Some(x_data) = decode_svg_data_uri(&xlink_attr.uri) {
                    if let Some(x_poster) = static_svg(&x_data) {
                        repls.push(AttrReplacement {
                            span: xlink_attr.span,
                            poster: x_poster,
                        });
                    }
                }
            }
        } else if xlink_attr.found {
            let Some(data) = decode_svg_data_uri(&xlink_attr.uri) else {
                continue;
            };
            let Some(poster) = static_svg(&data) else {
                continue;
            };
            repls.push(AttrReplacement {
                span: xlink_attr.span,
                poster,
            });
        } else {
            continue;
        }
        if decoder.skip().is_err() {
            return Ok(None);
        }
        let elem_end = decoder.offset();
        let tail = &doc[start_end..elem_end];
        let mut tag = start_tag.to_vec();
        let (id, has_id) = start_attribute(&tag, "id");
        let mut group = Vec::new();
        if has_id {
            group.extend_from_slice(b"<g ");
            group.extend_from_slice(&tag[id.start..id.end + 1]);
            group.push(b'>');
            let removed = id.end + 1 - id.start;
            let mut stripped = Vec::with_capacity(tag.len() - removed);
            stripped.extend_from_slice(&tag[..id.start]);
            stripped.extend_from_slice(&tag[id.end + 1..]);
            tag = stripped;
            for repl in &mut repls {
                if id.start < repl.span.start {
                    repl.span.start -= removed;
                    repl.span.value -= removed;
                    repl.span.end -= removed;
                }
            }
        }
        if repls.len() == 2 && repls[1].span.value < repls[0].span.value {
            repls.swap(0, 1);
        }
        let mut still_delta = 0i64;
        for repl in &repls {
            still_delta += i64_len(DATA_PREFIX) + encoded_len(repl.poster.len()) as i64
                - (repl.span.end - repl.span.value) as i64;
        }
        let mut size = i64_len(&tag) * 2
            + still_delta
            + i64_len(tail) * 2
            + i64_len("</g>")
            + i64_len(MOVING_GROUP)
            + i64_len(STILL_GROUP)
            + i64_len(&group);
        if has_id {
            size += i64_len("</g>");
        }
        if prev == 0 {
            size += i64_len(POSTER_STYLES);
        }
        if html_posters {
            size += i64_len(HTML_POSTER_STYLES);
        }
        if over_limit(
            &[
                out.len() as i64,
                (at - prev) as i64,
                size,
                (doc.len() - elem_end) as i64,
            ],
            max_output,
        ) {
            return Err(limit_error(max_output));
        }
        out.extend_from_slice(&doc[prev..at]);
        if prev == 0 {
            style_at = out.len();
            out.extend_from_slice(POSTER_STYLES.as_bytes());
        }
        out.extend_from_slice(&group);
        out.extend_from_slice(MOVING_GROUP.as_bytes());
        out.extend_from_slice(&tag);
        out.extend_from_slice(tail);
        out.extend_from_slice(STILL_GROUP.as_bytes());
        let mut pos = 0usize;
        for repl in &repls {
            out.extend_from_slice(&tag[pos..repl.span.value]);
            out.extend_from_slice(DATA_PREFIX.as_bytes());
            out.extend_from_slice(STANDARD.encode(&repl.poster).as_bytes());
            pos = repl.span.end;
        }
        out.extend_from_slice(&tag[pos..]);
        out.extend_from_slice(tail);
        out.extend_from_slice(b"</g>");
        if has_id {
            out.extend_from_slice(b"</g>");
        }
        prev = elem_end;
    }
    if prev == 0 {
        return Ok(None);
    }
    out.extend_from_slice(&doc[prev..]);
    if html_posters {
        let mut with_styles = Vec::with_capacity(out.len() + HTML_POSTER_STYLES.len());
        with_styles.extend_from_slice(&out[..style_at]);
        with_styles.extend_from_slice(HTML_POSTER_STYLES.as_bytes());
        with_styles.extend_from_slice(&out[style_at..]);
        return Ok(Some(with_styles));
    }
    Ok(Some(out))
}

fn limit_error(max_output: i64) -> String {
    format!("SVG with reduced-motion posters exceeds {max_output} bytes")
}

fn i64_len(bytes: impl AsRef<[u8]>) -> i64 {
    bytes.as_ref().len() as i64
}

fn i64_len_range(n: usize) -> i64 {
    n as i64
}

fn encoded_len(n: usize) -> usize {
    n.div_ceil(3) * 4
}

fn over_limit(parts: &[i64], max_output: i64) -> bool {
    let mut sum = 0i64;
    for part in parts {
        match sum.checked_add(*part) {
            Some(next) => sum = next,
            None => return true,
        }
    }
    sum > max_output
}

use base64::engine::general_purpose::STANDARD;

/// svgposter.Reveal.
pub(crate) fn reveal(
    element: &str,
    attribute: &str,
    base: &str,
    attr: impl Fn(&str) -> String,
) -> Option<String> {
    if !attr("href").is_empty()
        || (element != "set" && (element != "animate" || attr("fill").trim() != "freeze"))
    {
        return None;
    }
    match attr("begin").trim() {
        "" | "0" | "0s" | "0ms" => {}
        _ => return None,
    }
    if attr("repeatCount").trim() == "indefinite" || attr("repeatDur").trim() == "indefinite" {
        return None;
    }
    let values = attr("values");
    let to = if element == "animate" && !values.trim().is_empty() {
        last_smil_value(&values)
    } else {
        attr("to").trim().to_owned()
    };
    let base = base.trim();
    match attribute {
        "opacity" => {
            let start = base.parse::<f64>().ok()?;
            let end = to.parse::<f64>().ok()?;
            if start == 0.0 && end > 0.0 && end <= 1.0 {
                return Some(go_format_v(end));
            }
        }
        "visibility" => {
            if (base == "hidden" || base == "collapse") && to == "visible" {
                return Some(to);
            }
        }
        "display" if base == "none" && (to == "inline" || to == "block") => {
            return Some(to);
        }
        _ => {}
    }
    None
}

fn last_smil_value(values: &str) -> String {
    let values = values.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    if values.is_empty() {
        return String::new();
    }
    let start = values.rfind(';').map(|i| i + 1).unwrap_or(0);
    values[start..].trim().to_owned()
}

struct Splice {
    from: usize,
    to: usize,
    value: String,
}

struct StackNode {
    start: usize,
    start_end: usize,
    attrs: Vec<Attr>,
    style: bool,
}

/// svgposter.Static. `None` is Go's nil poster (unchanged or malformed).
pub(crate) fn static_svg(data: &[u8]) -> Option<Vec<u8>> {
    if !contains_bytes(data, b"style")
        && !contains_bytes(data, b"animate")
        && !contains_bytes(data, b"set")
    {
        return None;
    }
    let mut stack: Vec<StackNode> = Vec::new();
    let mut edits: Vec<Splice> = Vec::new();
    let mut reveals: Vec<Splice> = Vec::new();
    let mut decoder = Decoder::new(data);
    let mut root_open = 0usize;
    let mut has_css = false;
    loop {
        let before = decoder.offset();
        let token = match decoder.token() {
            Ok(Some(token)) => token,
            Ok(None) => break,
            Err(()) => return None,
        };
        match token {
            Token::Start { name, attrs } => {
                let end = decoder.offset();
                if stack.is_empty() {
                    if name.local != "svg" || root_open != 0 {
                        return None;
                    }
                    root_open = end;
                }
                if !stack.is_empty() && (name.space.is_empty() || name.space == SVG_NS) {
                    match name.local.as_str() {
                        "animate" | "animateTransform" | "animateMotion" | "animateColor"
                        | "set" => {
                            let parent = stack.last().unwrap();
                            let attribute = attr_value(&attrs, "attributeName");
                            let base = attr_value(&parent.attrs, &attribute);
                            if let Some(value) = reveal(&name.local, &attribute, &base, |key| {
                                attr_value(&attrs, key)
                            }) {
                                if let Some(span) = start_attribute(
                                    &data[parent.start..parent.start_end],
                                    &attribute,
                                )
                                .1
                                .then(|| {
                                    start_attribute(
                                        &data[parent.start..parent.start_end],
                                        &attribute,
                                    )
                                    .0
                                }) {
                                    let from = parent.start + span.value;
                                    reveals.push(Splice {
                                        from,
                                        to: parent.start + span.end,
                                        value,
                                    });
                                }
                            }
                            if decoder.skip().is_err() {
                                return None;
                            }
                            edits.push(Splice {
                                from: before,
                                to: decoder.offset(),
                                value: String::new(),
                            });
                            continue;
                        }
                        _ => {}
                    }
                }
                if attr_value(&attrs, "style")
                    .to_lowercase()
                    .contains("animation")
                {
                    has_css = true;
                }
                stack.push(StackNode {
                    start: before,
                    start_end: end,
                    attrs,
                    style: name.local == "style",
                });
            }
            Token::Chars(text) => {
                let Some(parent) = stack.last() else {
                    continue;
                };
                if !parent.style {
                    continue;
                }
                if let Some(rewritten) = disable_keyframes(text.as_bytes()) {
                    edits.push(Splice {
                        from: before,
                        to: decoder.offset(),
                        value: escape_text(&rewritten),
                    });
                    has_css = true;
                }
            }
            Token::End => {
                if stack.is_empty() {
                    return None;
                }
                stack.pop();
            }
            Token::Other => {}
        }
    }
    if !stack.is_empty() || root_open == 0 || (edits.is_empty() && !has_css) {
        return None;
    }
    edits.extend(reveals);
    if has_css {
        if data[root_open - 2] == b'/' {
            return None;
        }
        edits.push(Splice {
            from: root_open,
            to: root_open,
            value: "<style xmlns=\"http://www.w3.org/2000/svg\">*{animation:none!important;transition:none!important}</style>".to_owned(),
        });
    }
    edits.sort_by(|a, b| a.from.cmp(&b.from).then(a.to.cmp(&b.to)));
    let mut out = Vec::new();
    let mut pos = 0usize;
    for splice in edits {
        out.extend_from_slice(&data[pos..splice.from]);
        out.extend_from_slice(splice.value.as_bytes());
        pos = splice.to;
    }
    out.extend_from_slice(&data[pos..]);
    Some(out)
}

fn attr_value(attrs: &[Attr], key: &str) -> String {
    for attr in attrs {
        if attr.name.local == key && (attr.name.space.is_empty() || key == "href") {
            return attr.value.clone();
        }
    }
    String::new()
}

/// svgposter.disableKeyframes.
fn disable_keyframes(css: &[u8]) -> Option<String> {
    let mut out = String::new();
    let mut last = 0usize;
    let mut parens = 0i32;
    let mut at_rule_start = true;
    let mut i = 0usize;
    while i < css.len() {
        let c = css[i];
        i += 1;
        match c {
            b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' => continue,
            b'/' => {
                if i < css.len() && css[i] == b'*' {
                    if let Some(n) = css[i + 1..].windows(2).position(|w| w == b"*/") {
                        i += n + 3;
                    } else {
                        i = css.len();
                    }
                    continue;
                }
            }
            b'\'' | b'"' => {
                while i < css.len() {
                    let ch = css[i];
                    i += 1;
                    if ch == b'\\' && i < css.len() {
                        i += 1;
                    } else if ch == c {
                        break;
                    }
                }
            }
            b'\\' => {
                if i < css.len() {
                    i += 1;
                }
            }
            b'(' => parens += 1,
            b')' => {
                if parens > 0 {
                    parens -= 1;
                }
            }
            b'{' | b'}' | b';' => {
                if parens == 0 {
                    at_rule_start = true;
                    continue;
                }
            }
            b'@' if at_rule_start => {
                let mut end = i;
                while end < css.len()
                    && (css[end] == b'-'
                        || css[end].is_ascii_uppercase()
                        || css[end].is_ascii_lowercase())
                {
                    end += 1;
                }
                let name = &css[i..end];
                if name.eq_ignore_ascii_case(b"keyframes")
                    || name.eq_ignore_ascii_case(b"-webkit-keyframes")
                {
                    out.push_str(std::str::from_utf8(&css[last..i]).unwrap_or(""));
                    out.push_str("d2-static-");
                    last = i;
                }
            }
            _ => {}
        }
        at_rule_start = false;
    }
    if last == 0 {
        return None;
    }
    out.push_str(std::str::from_utf8(&css[last..]).unwrap_or(""));
    Some(out)
}

#[derive(Clone, Debug)]
struct Name {
    space: String,
    local: String,
}

#[derive(Clone, Debug)]
struct Attr {
    name: Name,
    value: String,
}

struct AttrSpan {
    start: usize,
    value: usize,
    end: usize,
}

struct ImageAttr {
    uri: String,
    span: AttrSpan,
    found: bool,
}

struct AttrReplacement {
    span: AttrSpan,
    poster: Vec<u8>,
}

fn has_poster_marker(attrs: &[Attr]) -> bool {
    attrs.iter().any(|attr| {
        attr.name.space.is_empty()
            && (attr.name.local == "data-d2-moving" || attr.name.local == "data-d2-still")
    })
}

fn find_svg_image_sources(attrs: &[Attr], start_tag: &[u8]) -> (ImageAttr, ImageAttr) {
    let mut href = ImageAttr {
        uri: String::new(),
        span: AttrSpan {
            start: 0,
            value: 0,
            end: 0,
        },
        found: false,
    };
    let mut xlink = href.clone_empty();
    if attrs.is_empty() {
        return (href, xlink);
    }
    visit_start_attributes(start_tag, |index, raw_key, span| {
        if index >= attrs.len() {
            return false;
        }
        let attr = &attrs[index];
        if attr.name.local != "href" || !raw_key_matches(raw_key, &attr.name) {
            return true;
        }
        match attr.name.space.as_str() {
            "" => {
                href = ImageAttr {
                    uri: attr.value.clone(),
                    span,
                    found: true,
                }
            }
            XLINK_NS | "xlink" => {
                xlink = ImageAttr {
                    uri: attr.value.clone(),
                    span,
                    found: true,
                }
            }
            _ => {}
        }
        true
    });
    (href, xlink)
}

impl ImageAttr {
    fn clone_empty(&self) -> Self {
        Self {
            uri: String::new(),
            span: AttrSpan {
                start: 0,
                value: 0,
                end: 0,
            },
            found: false,
        }
    }
}

fn find_html_image_source(attrs: &[Attr], start_tag: &[u8]) -> Option<ImageAttr> {
    let mut fitted = false;
    let mut src_idx = None;
    for (index, attr) in attrs.iter().enumerate() {
        if !attr.name.space.is_empty() {
            continue;
        }
        match attr.name.local.as_str() {
            FITTED_IMAGE_ATTRIBUTE => fitted = true,
            "data-d2-moving" | "data-d2-still" => return None,
            "src" => src_idx = Some(index),
            _ => {}
        }
    }
    let src_idx = src_idx?;
    if !fitted {
        return None;
    }
    let mut src = None;
    visit_start_attributes(start_tag, |index, raw_key, span| {
        if index != src_idx {
            return true;
        }
        if raw_key_matches(raw_key, &attrs[src_idx].name) {
            src = Some(ImageAttr {
                uri: attrs[src_idx].value.clone(),
                span,
                found: true,
            });
        }
        false
    });
    src.filter(|src| src.found)
}

fn raw_key_matches(raw_key: &str, name: &Name) -> bool {
    match raw_key.split_once(':') {
        None => name.space.is_empty() && raw_key == name.local,
        Some((prefix, local)) => {
            if prefix.is_empty() || local != name.local {
                return false;
            }
            if name.space == "xlink" {
                return prefix == "xlink";
            }
            !name.space.is_empty()
        }
    }
}

fn start_attribute(tag: &[u8], name: &str) -> (AttrSpan, bool) {
    let mut found = AttrSpan {
        start: 0,
        value: 0,
        end: 0,
    };
    let mut ok = false;
    visit_start_attributes(tag, |_index, key, span| {
        if key == name {
            found = span;
            ok = true;
            return false;
        }
        true
    });
    (found, ok)
}

fn visit_start_attributes(tag: &[u8], mut visit: impl FnMut(usize, &str, AttrSpan) -> bool) {
    if tag.is_empty() || tag[0] != b'<' {
        return;
    }
    let space = |c: u8| c == b' ' || c == b'\t' || c == b'\r' || c == b'\n';
    let mut pos = 1usize;
    while pos < tag.len() && !space(tag[pos]) && tag[pos] != b'>' && tag[pos] != b'/' {
        pos += 1;
    }
    let mut index = 0usize;
    while pos < tag.len() {
        while pos < tag.len() && space(tag[pos]) {
            pos += 1;
        }
        let start = pos;
        while pos < tag.len()
            && !space(tag[pos])
            && tag[pos] != b'='
            && tag[pos] != b'>'
            && tag[pos] != b'/'
        {
            pos += 1;
        }
        if pos == start {
            return;
        }
        let key = std::str::from_utf8(&tag[start..pos]).unwrap_or("");
        while pos < tag.len() && space(tag[pos]) {
            pos += 1;
        }
        if pos == tag.len() || tag[pos] != b'=' {
            return;
        }
        pos += 1;
        while pos < tag.len() && space(tag[pos]) {
            pos += 1;
        }
        if pos == tag.len() || (tag[pos] != b'"' && tag[pos] != b'\'') {
            return;
        }
        let quote = tag[pos];
        pos += 1;
        let value = pos;
        while pos < tag.len() && tag[pos] != quote {
            pos += 1;
        }
        if pos == tag.len() {
            return;
        }
        if !visit(
            index,
            key,
            AttrSpan {
                start,
                value,
                end: pos,
            },
        ) {
            return;
        }
        pos += 1;
        index += 1;
    }
}

fn decode_svg_data_uri(uri: &str) -> Option<Vec<u8>> {
    let uri = trim_space_ascii(uri);
    if uri.len() < 5 || !equal_fold_ascii(&uri[..5], "data:") {
        return None;
    }
    let (meta, body) = uri[5..].split_once(',')?;
    let (media_type, params) = match meta.split_once(';') {
        Some((media, params)) => (media, Some(params)),
        None => (meta, None),
    };
    if !equal_fold_ascii(trim_space_ascii(media_type), "image/svg+xml") {
        return None;
    }
    let mut base64_encoded = false;
    if let Some(mut params) = params {
        loop {
            let (param, rest, more) = match params.split_once(';') {
                Some((param, rest)) => (param, rest, true),
                None => (params, "", false),
            };
            let trimmed = trim_space_ascii(param);
            if equal_fold_ascii(trimmed, "base64") {
                if more {
                    return None;
                }
                base64_encoded = true;
                break;
            }
            if let Some((key, value)) = trimmed.split_once('=') {
                if equal_fold_ascii(trim_space_ascii(key), "charset") {
                    let value = trim_space_ascii(value).trim_matches('"');
                    if !equal_fold_ascii(value, "utf-8")
                        && !equal_fold_ascii(value, "utf8")
                        && !equal_fold_ascii(value, "us-ascii")
                        && !equal_fold_ascii(value, "ascii")
                    {
                        return None;
                    }
                }
            }
            if !more {
                break;
            }
            params = rest;
        }
    }
    if base64_encoded {
        return decode_base64_payload(body);
    }
    Some(lenient_percent_decode(body))
}

fn lenient_percent_decode(s: &str) -> Vec<u8> {
    if !s.as_bytes().contains(&b'%') {
        return s.as_bytes().to_vec();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn decode_base64_payload(body: &str) -> Option<Vec<u8>> {
    let mut bytes = if body.as_bytes().contains(&b'%') {
        path_unescape(body)?
    } else {
        body.as_bytes().to_vec()
    };
    if bytes
        .iter()
        .any(|c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c'))
    {
        bytes.retain(|c| !matches!(c, b' ' | b'\t' | b'\r' | b'\n' | b'\x0c'));
    }
    if bytes.len() % 4 != 0 && !bytes.ends_with(b"=") {
        base64::engine::general_purpose::STANDARD_NO_PAD
            .decode(&bytes)
            .ok()
    } else {
        STANDARD.decode(&bytes).ok()
    }
}

/// net/url.PathUnescape. `+` stays `+`. Invalid `%` escapes fail. The result
/// is raw bytes: Go strings can hold the non-UTF-8 sequences PathUnescape returns.
pub(super) fn path_unescape(s: &str) -> Option<Vec<u8>> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn trim_space_ascii(s: &str) -> &str {
    s.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '\u{000c}'))
}

fn equal_fold_ascii(s: &str, lower: &str) -> bool {
    if s.len() != lower.len() {
        return false;
    }
    s.bytes()
        .zip(lower.bytes())
        .all(|(c, want)| c.to_ascii_lowercase() == want)
}

fn contains_fold_ascii(bytes: &[u8], lower: &str) -> bool {
    if lower.is_empty() {
        return true;
    }
    if bytes.len() < lower.len() {
        return false;
    }
    let lower = lower.as_bytes();
    let first = lower[0];
    let upper = if first.is_ascii_lowercase() {
        first - (b'a' - b'A')
    } else {
        first
    };
    let limit = bytes.len() - lower.len();
    for i in 0..=limit {
        if bytes[i] != first && bytes[i] != upper {
            continue;
        }
        let mut matched = true;
        for (j, want) in lower.iter().enumerate().skip(1) {
            let mut c = bytes[i + j];
            if c.is_ascii_uppercase() {
                c += b'a' - b'A';
            }
            if c != *want {
                matched = false;
                break;
            }
        }
        if matched {
            return true;
        }
    }
    false
}
fn contains_bytes(hay: &[u8], needle: &[u8]) -> bool {
    hay.len() >= needle.len() && hay.windows(needle.len()).any(|window| window == needle)
}

enum Token {
    Start { name: Name, attrs: Vec<Attr> },
    End,
    Chars(String),
    Other,
}

struct Frame {
    space: String,
    local: String,
    saved_ns: HashMap<String, String>,
}

struct Decoder<'a> {
    data: &'a [u8],
    pos: usize,
    offset: usize,
    next: Option<u8>,
    failed: bool,
    need_close: bool,
    stack: Vec<Frame>,
    ns: HashMap<String, String>,
}

impl<'a> Decoder<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            offset: 0,
            next: None,
            failed: false,
            need_close: false,
            stack: Vec::new(),
            ns: HashMap::new(),
        }
    }

    fn offset(&self) -> usize {
        self.offset
    }

    fn token(&mut self) -> Result<Option<Token>, ()> {
        if self.failed {
            return Err(());
        }
        if self.need_close {
            self.need_close = false;
            self.pop_frame()?;
            return Ok(Some(Token::End));
        }
        let b = match self.getc() {
            Ok(b) => b,
            Err(End::Eof) => {
                if !self.stack.is_empty() {
                    self.failed = true;
                    return Err(());
                }
                return Ok(None);
            }
            Err(End::Syntax) => {
                self.failed = true;
                return Err(());
            }
        };
        if b != b'<' {
            self.ungetc(b);
            let text = self.text(None, false)?;
            return Ok(Some(Token::Chars(text)));
        }
        let b = self.must_getc()?;
        match b {
            b'/' => self.end_element(),
            b'?' => self.proc_inst(),
            b'!' => self.markup(),
            _ => {
                self.ungetc(b);
                self.start_element()
            }
        }
    }

    fn skip(&mut self) -> Result<(), ()> {
        let mut depth = 0i64;
        loop {
            match self.token()? {
                Some(Token::Start { .. }) => depth += 1,
                Some(Token::End) => {
                    if depth == 0 {
                        return Ok(());
                    }
                    depth -= 1;
                }
                Some(_) => {}
                None => return Err(()),
            }
        }
    }

    fn end_element(&mut self) -> Result<Option<Token>, ()> {
        let name = self.nsname()?;
        self.space();
        if self.must_getc()? != b'>' {
            return self.fail();
        }
        let frame = self.pop_frame()?;
        if frame.local != name.local || frame.space != name.space {
            return self.fail();
        }
        Ok(Some(Token::End))
    }

    fn proc_inst(&mut self) -> Result<Option<Token>, ()> {
        let _ = self.name()?;
        self.space();
        let mut prev = 0u8;
        loop {
            let b = self.must_getc()?;
            if prev == b'?' && b == b'>' {
                break;
            }
            prev = b;
        }
        Ok(Some(Token::Other))
    }

    fn markup(&mut self) -> Result<Option<Token>, ()> {
        match self.must_getc()? {
            b'-' => {
                if self.must_getc()? != b'-' {
                    return self.fail();
                }
                let mut b0 = 0u8;
                let mut b1 = 0u8;
                loop {
                    let b = self.must_getc()?;
                    if b0 == b'-' && b1 == b'-' {
                        if b != b'>' {
                            return self.fail();
                        }
                        break;
                    }
                    b0 = b1;
                    b1 = b;
                }
                Ok(Some(Token::Other))
            }
            b'[' => {
                for expected in b"CDATA[" {
                    if self.must_getc()? != *expected {
                        return self.fail();
                    }
                }
                let text = self.text(None, true)?;
                Ok(Some(Token::Chars(text)))
            }
            _ => {
                // Directive. Quoted '>' does not end it.
                let mut quote = 0u8;
                loop {
                    let b = self.must_getc()?;
                    if quote == 0 && b == b'>' {
                        break;
                    }
                    if quote == 0 && (b == b'\'' || b == b'"') {
                        quote = b;
                    } else if b == quote {
                        quote = 0;
                    }
                }
                Ok(Some(Token::Other))
            }
        }
    }

    fn start_element(&mut self) -> Result<Option<Token>, ()> {
        let raw = self.nsname()?;
        let mut raw_attrs = Vec::new();
        let empty = loop {
            self.space();
            let b = self.must_getc()?;
            if b == b'/' {
                if self.must_getc()? != b'>' {
                    return self.fail();
                }
                break true;
            }
            if b == b'>' {
                break false;
            }
            self.ungetc(b);
            let name = self.nsname()?;
            self.space();
            if self.must_getc()? != b'=' {
                return self.fail();
            }
            self.space();
            let value = self.attr_val()?;
            raw_attrs.push((name, value));
        };
        let saved_ns = self.ns.clone();
        for (name, value) in &raw_attrs {
            if name.space == "xmlns" {
                self.ns.insert(name.local.clone(), value.clone());
            }
            if name.space.is_empty() && name.local == "xmlns" {
                self.ns.insert(String::new(), value.clone());
            }
        }
        let name = self.translate(&raw, true);
        let attrs = raw_attrs
            .iter()
            .map(|(raw_name, value)| Attr {
                name: self.translate(raw_name, false),
                value: value.clone(),
            })
            .collect();
        self.stack.push(Frame {
            space: raw.space,
            local: raw.local,
            saved_ns,
        });
        if empty {
            self.need_close = true;
        }
        Ok(Some(Token::Start { name, attrs }))
    }

    fn translate(&self, name: &Name, element: bool) -> Name {
        if name.space == "xmlns" || (name.space.is_empty() && name.local == "xmlns") {
            return name.clone();
        }
        if name.space.is_empty() && !element {
            return name.clone();
        }
        if name.space == "xml" {
            return Name {
                space: XML_URL.to_owned(),
                local: name.local.clone(),
            };
        }
        if let Some(url) = self.ns.get(&name.space) {
            return Name {
                space: url.clone(),
                local: name.local.clone(),
            };
        }
        name.clone()
    }

    fn pop_frame(&mut self) -> Result<Frame, ()> {
        let frame = self.stack.pop().ok_or(())?;
        self.ns = frame.saved_ns.clone();
        Ok(frame)
    }

    fn nsname(&mut self) -> Result<Name, ()> {
        let s = self.name()?;
        if s.matches(':').count() > 1 {
            return Err(());
        }
        Ok(match s.split_once(':') {
            Some((space, local)) if !space.is_empty() && !local.is_empty() => Name {
                space: space.to_owned(),
                local: local.to_owned(),
            },
            _ => Name {
                space: String::new(),
                local: s,
            },
        })
    }

    fn name(&mut self) -> Result<String, ()> {
        let mut buf = Vec::new();
        let b = self.must_getc()?;
        if b < 0x80 && !is_name_byte(b) {
            self.ungetc(b);
            return self.fail();
        }
        buf.push(b);
        loop {
            let b = match self.getc() {
                Ok(b) => b,
                Err(End::Eof) => break,
                Err(End::Syntax) => return self.fail(),
            };
            if b < 0x80 && !is_name_byte(b) {
                self.ungetc(b);
                break;
            }
            buf.push(b);
        }
        String::from_utf8(buf).map_err(|_| ())
    }

    fn attr_val(&mut self) -> Result<String, ()> {
        let b = self.must_getc()?;
        if b == b'"' || b == b'\'' {
            return self.text(Some(b), false);
        }
        self.fail()
    }

    fn text(&mut self, quote: Option<u8>, cdata: bool) -> Result<String, ()> {
        let mut buf = Vec::new();
        let mut b0 = 0u8;
        let mut b1 = 0u8;
        let mut trunc = 0usize;
        loop {
            let b = match self.getc() {
                Ok(b) => b,
                Err(End::Eof) => {
                    if cdata {
                        return self.fail();
                    }
                    break;
                }
                Err(End::Syntax) => return self.fail(),
            };
            if quote.is_none() && b0 == b']' && b1 == b']' && b == b'>' {
                if cdata {
                    trunc = 2;
                    break;
                }
                return self.fail();
            }
            if b == b'<' && !cdata {
                if quote.is_some() {
                    return self.fail();
                }
                self.ungetc(b'<');
                break;
            }
            if quote == Some(b) {
                break;
            }
            if b == b'&' && !cdata {
                let before = buf.len();
                buf.push(b'&');
                let next = self.must_getc()?;
                let mut have = None;
                if next == b'#' {
                    buf.push(next);
                    let mut base = 10;
                    let mut digit = self.must_getc()?;
                    if digit == b'x' {
                        base = 16;
                        buf.push(digit);
                        digit = self.must_getc()?;
                    }
                    let start = buf.len();
                    while digit.is_ascii_digit() || (base == 16 && digit.is_ascii_hexdigit()) {
                        buf.push(digit);
                        digit = self.must_getc()?;
                    }
                    if digit != b';' {
                        self.ungetc(digit);
                    } else {
                        let digits = String::from_utf8_lossy(&buf[start..]).into_owned();
                        buf.push(b';');
                        if let Ok(n) = u32::from_str_radix(&digits, base) {
                            if let Some(ch) = char::from_u32(n) {
                                have = Some(ch.to_string());
                            }
                        }
                    }
                } else {
                    self.ungetc(next);
                    if !self.read_name_into(&mut buf)? {
                        // not a name; fall through
                    }
                    let after = self.must_getc()?;
                    if after != b';' {
                        self.ungetc(after);
                    } else {
                        let name = String::from_utf8_lossy(&buf[before + 1..]).into_owned();
                        buf.push(b';');
                        have = match name.as_str() {
                            "lt" => Some("<".to_owned()),
                            "gt" => Some(">".to_owned()),
                            "amp" => Some("&".to_owned()),
                            "apos" => Some("'".to_owned()),
                            "quot" => Some("\"".to_owned()),
                            _ => None,
                        };
                        if have.is_none() && !is_xml_name(&name) {
                            // invalid name already consumed; strict mode errors below
                        }
                    }
                }
                if let Some(text) = have {
                    buf.truncate(before);
                    buf.extend_from_slice(text.as_bytes());
                    b0 = 0;
                    b1 = 0;
                    continue;
                }
                return self.fail();
            }
            if b == b'\r' {
                buf.push(b'\n');
            } else if b1 == b'\r' && b == b'\n' {
                // already wrote \n for \r
            } else {
                buf.push(b);
            }
            b0 = b1;
            b1 = b;
        }
        buf.truncate(buf.len() - trunc);
        let text = String::from_utf8(buf).map_err(|_| ())?;
        if !text.chars().all(is_xml_char) {
            return self.fail();
        }
        Ok(text)
    }

    fn read_name_into(&mut self, buf: &mut Vec<u8>) -> Result<bool, ()> {
        let b = match self.getc() {
            Ok(b) => b,
            Err(_) => return self.fail(),
        };
        if b < 0x80 && !is_name_byte(b) {
            self.ungetc(b);
            return Ok(false);
        }
        buf.push(b);
        loop {
            let b = match self.getc() {
                Ok(b) => b,
                Err(End::Eof) => return Ok(true),
                Err(End::Syntax) => return self.fail(),
            };
            if b < 0x80 && !is_name_byte(b) {
                self.ungetc(b);
                break;
            }
            buf.push(b);
        }
        Ok(true)
    }

    fn space(&mut self) {
        loop {
            let b = match self.getc() {
                Ok(b) => b,
                Err(_) => return,
            };
            if !matches!(b, b' ' | b'\r' | b'\n' | b'\t') {
                self.ungetc(b);
                return;
            }
        }
    }

    fn getc(&mut self) -> Result<u8, End> {
        if self.failed {
            return Err(End::Syntax);
        }
        if let Some(b) = self.next.take() {
            self.offset += 1;
            return Ok(b);
        }
        if self.pos >= self.data.len() {
            return Err(End::Eof);
        }
        let b = self.data[self.pos];
        self.pos += 1;
        self.offset += 1;
        Ok(b)
    }

    fn must_getc(&mut self) -> Result<u8, ()> {
        self.getc().map_err(|_| ())
    }

    fn ungetc(&mut self, b: u8) {
        self.next = Some(b);
        self.offset -= 1;
    }

    fn fail<T>(&mut self) -> Result<T, ()> {
        self.failed = true;
        Err(())
    }
}

enum End {
    Eof,
    Syntax,
}

fn is_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b':' | b'.' | b'-')
}

fn is_xml_name(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_alphabetic() && first != '_' && first != ':' {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '.' | '-'))
}

fn is_xml_char(c: char) -> bool {
    let r = c as u32;
    r == 0x09
        || r == 0x0A
        || r == 0x0D
        || (0x20..=0xD7FF).contains(&r)
        || (0xE000..=0xFFFD).contains(&r)
        || (0x10000..=0x10FFFF).contains(&r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attr_map<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> String + 'a {
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, value)| (*value).to_owned())
                .unwrap_or_default()
        }
    }

    #[test]
    fn reveal_matches_smil_values_contract() {
        let cases = [
            ("0;1;", "1", true),
            ("0; 1 ; ", "1", true),
            ("0;0.25;0.75;", "0.75", true),
            ("1;", "1", true),
            ("0;\t1\n;\r ; ", "1", true),
            (" ; ; ", "", false),
            (";;;", "", false),
            (";", "", false),
            ("1;0;", "", false),
        ];
        for (values, want, ok) in cases {
            let got = reveal(
                "animate",
                "opacity",
                "0",
                attr_map(&[("values", values), ("fill", "freeze")]),
            );
            assert_eq!(got.is_some(), ok, "{values}");
            if ok {
                assert_eq!(got.unwrap(), want, "{values}");
            }
        }
        assert!(
            reveal(
                "animate",
                "opacity",
                "0",
                attr_map(&[
                    ("values", "0;1;"),
                    ("fill", "freeze"),
                    ("repeatCount", " indefinite ")
                ])
            )
            .is_none()
        );
        assert!(reveal("set", "opacity", "0", attr_map(&[("values", "0;1;")])).is_none());
        assert_eq!(
            reveal(
                "animate",
                "visibility",
                "hidden",
                attr_map(&[("values", "hidden;visible;",), ("fill", "freeze")])
            )
            .as_deref(),
            Some("visible")
        );
        assert_eq!(
            reveal(
                "animate",
                "display",
                "none",
                attr_map(&[("values", "none; block ; "), ("fill", "freeze")])
            )
            .as_deref(),
            Some("block")
        );
    }

    #[test]
    fn static_posters_match_v0101() {
        assert_eq!(
            static_svg(
                br#"<svg><rect opacity="0"><set attributeName="opacity" to="1"/></rect></svg>"#
            ),
            Some(br#"<svg><rect opacity="1"></rect></svg>"#.to_vec())
        );
        assert_eq!(
            static_svg(br#"<svg><rect opacity="0"><animate attributeName="opacity" values="0;1;" fill="freeze"/></rect></svg>"#),
            Some(br#"<svg><rect opacity="1"></rect></svg>"#.to_vec())
        );
        assert_eq!(
            static_svg(br#"<svg><rect opacity="0"><animate attributeName="opacity" values="0; 1 ; " fill="freeze"/></rect></svg>"#),
            Some(br#"<svg><rect opacity="1"></rect></svg>"#.to_vec())
        );
        assert_eq!(
            static_svg(br#"<svg><rect opacity="0"><set attributeName="opacity" to="1" begin="click"/></rect><style>@keyframes pulse{to{opacity:1}}</style></svg>"#),
            Some(br#"<svg><style xmlns="http://www.w3.org/2000/svg">*{animation:none!important;transition:none!important}</style><rect opacity="0"></rect><style>@d2-static-keyframes pulse{to{opacity:1}}</style></svg>"#.to_vec())
        );
        assert!(static_svg(br#"<svg style="animation:pulse 1s"/>"#).is_none());
        let cdata = static_svg(br#"<svg><style><![CDATA[/* @keyframes comment */ @media (min-width: 0px) { @KEYFRAMES bounce {from{opacity:1}to{opacity:0}} } .badge[data-name='@keyframes'] { fill:red; animation:bounce 1s infinite !important }]]></style><rect class="badge" style="animation:bounce 1s infinite!important"/></svg>"#).unwrap();
        let text = String::from_utf8(cdata).unwrap();
        assert!(text.contains("@d2-static-KEYFRAMES bounce"), "{text}");
        assert!(text.contains("/* @keyframes comment */"), "{text}");
        assert!(
            text.contains(".badge[data-name=&#39;@keyframes&#39;] { fill:red"),
            "{text}"
        );
        assert!(text.contains("animation:none!important"), "{text}");
    }

    #[test]
    fn images_round_trip_matches_v0101_shapes() {
        let icon = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="3" opacity="0"><animate attributeName="opacity" to="1" dur="1s" fill="freeze"/></circle></svg>"#;
        let uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(icon));
        let doc = format!(r#"<svg><image id="badge" href="{uri}"/></svg>"#);
        let out = apply_images(doc.as_bytes().to_vec(), 1 << 20).unwrap();
        let poster = static_svg(icon).unwrap();
        let poster_uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(&poster));
        let text = String::from_utf8(out.clone()).unwrap();
        assert!(text.contains(POSTER_STYLES), "{text}");
        assert!(
            text.contains(r#"<g id="badge"><g data-d2-moving="">"#),
            "{text}"
        );
        assert!(
            text.contains(&format!(r#"<image  href="{uri}"/>"#)),
            "{text}"
        );
        assert!(
            text.contains(&format!(r#"<image  href="{poster_uri}"/>"#)),
            "{text}"
        );
        assert_eq!(
            poster,
            br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="3" opacity="1"></circle></svg>"#
        );
        let again = apply_images(out.clone(), 1 << 20).unwrap();
        assert_eq!(again, out);
        let err = apply_images(doc.into_bytes(), (out.len() as i64) - 1).unwrap_err();
        assert!(err.contains("exceeds"), "{err}");

        let xdoc = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image xlink:href="{uri}" width="20" height="20"/></svg>"#
        );
        let xout = String::from_utf8(apply_images(xdoc.into_bytes(), 1 << 20).unwrap()).unwrap();
        assert!(
            xout.contains(&format!(
                r#"<g data-d2-still=""><image xlink:href="{poster_uri}" width="20" height="20"/></g>"#
            )),
            "{xout}"
        );

        let malformed = format!(r#"<svg><image href="{uri}"></svg>"#);
        assert_eq!(
            apply_images(malformed.as_bytes().to_vec(), 1 << 20).unwrap(),
            malformed.as_bytes()
        );
        let plain = b"<svg><rect/></svg>".to_vec();
        assert_eq!(apply_images(plain.clone(), 1 << 20).unwrap(), plain);
    }

    #[test]
    fn html_img_poster_inserts_both_style_blocks() {
        let icon = br#"<svg xmlns="http://www.w3.org/2000/svg"><rect opacity="0"><set attributeName="opacity" to="1"/></rect></svg>"#;
        let b64 = STANDARD.encode(icon);
        let doc = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject width="40" height="20"><img data-d2-image-fit="" src="data:IMAGE/SVG+XML;base64,{b64}" xmlns="http://www.w3.org/1999/xhtml" alt=""/></foreignObject></svg>"#
        );
        let out = String::from_utf8(apply_images(doc.into_bytes(), 1 << 20).unwrap()).unwrap();
        assert!(out.contains(HTML_POSTER_STYLES), "{out}");
        assert!(out.contains(POSTER_STYLES), "{out}");
        assert!(out.contains("data-d2-moving=\"\""), "{out}");
        assert!(out.contains("data-d2-still=\"\""), "{out}");
        let poster = static_svg(icon).unwrap();
        assert!(out.contains(&STANDARD.encode(&poster)), "{out}");
    }
    fn path_escape(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
                out.push(b as char);
            } else {
                out.push_str(&format!("%{b:02X}"));
            }
        }
        out
    }

    fn round_trip(doc: &str) -> Vec<u8> {
        let out = apply_images(doc.as_bytes().to_vec(), 1 << 20).unwrap();
        let again = apply_images(out.clone(), 1 << 20).unwrap();
        assert_eq!(
            again,
            out,
            "not idempotent:\n{}",
            String::from_utf8_lossy(&out)
        );
        let exact = apply_images(doc.as_bytes().to_vec(), out.len() as i64).unwrap();
        assert_eq!(exact, out);
        assert!(apply_images(doc.as_bytes().to_vec(), out.len() as i64 - 1).is_err());
        out
    }

    #[test]
    fn images_match_v0101_go_contracts() {
        let icon = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="3" opacity="0"><animate attributeName="opacity" to="1" dur="1s" fill="freeze"/></circle></svg>"#;
        let poster = static_svg(icon).unwrap();
        let b64 = STANDARD.encode(icon);

        let uri = format!("data:image/svg+xml;base64,{b64}");
        let poster_uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(&poster));

        let declared = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="{uri}" width="20" height="20"/></svg>"#
        );
        let declared_out = String::from_utf8(round_trip(&declared)).unwrap();
        assert!(
            declared_out.contains(&format!(r#"xlink:href="{poster_uri}""#)),
            "{declared_out}"
        );

        let custom = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xl="http://www.w3.org/1999/xlink"><image xl:href="{uri}" width="20" height="20"/></svg>"#
        );
        let custom_out = String::from_utf8(round_trip(&custom)).unwrap();
        assert!(
            custom_out.contains(&format!(r#"xl:href="{poster_uri}""#)),
            "{custom_out}"
        );

        let with_id = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><image xmlns:xlink="http://www.w3.org/1999/xlink" id="badge" xlink:href="{uri}"/></svg>"#
        );
        let id_out = String::from_utf8(round_trip(&with_id)).unwrap();
        assert_eq!(id_out.matches(r#"id="badge""#).count(), 1, "{id_out}");
        assert!(
            id_out.contains(r#"<g id="badge"><g data-d2-moving="">"#),
            "{id_out}"
        );

        for untouched in [
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://example.com/other"><image xlink:href="{uri}"/></svg>"#
            ),
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:foo="http://example.com/foo"><image foo:href="{uri}"/></svg>"#
            ),
            format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:foo="xlink"><image foo:href="{uri}"/></svg>"#
            ),
            format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><image foo:href="{uri}"/></svg>"#),
        ] {
            assert_eq!(
                apply_images(untouched.as_bytes().to_vec(), 1 << 20).unwrap(),
                untouched.as_bytes()
            );
        }

        let alongside = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:foo="xlink"><image xlink:href="{uri}" foo:href="{uri}"/></svg>"#
        );
        let alongside_out = String::from_utf8(round_trip(&alongside)).unwrap();
        assert!(
            alongside_out.contains(&format!(
                r#"<g data-d2-still=""><image xlink:href="{poster_uri}" foo:href="{uri}"/></g>"#
            )),
            "{alongside_out}"
        );

        let set_icon = br#"<svg xmlns="http://www.w3.org/2000/svg"><rect opacity="0"><set attributeName="opacity" to="1"/></rect></svg>"#;
        let set_poster = static_svg(set_icon).unwrap();
        let set_uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(set_icon));
        let set_poster_uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(&set_poster));
        let titled = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image xlink:href="{set_uri}"><title>Icon</title></image></svg>"#
        );
        let titled_out = String::from_utf8(round_trip(&titled)).unwrap();
        assert!(titled_out.contains(&format!(r#"<g data-d2-moving=""><image xlink:href="{set_uri}"><title>Icon</title></image></g>"#)), "{titled_out}");
        assert!(titled_out.contains(&format!(r#"<g data-d2-still=""><image xlink:href="{set_poster_uri}"><title>Icon</title></image></g>"#)), "{titled_out}");

        let hero = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink"><image id="hero" xlink:href="{set_uri}"><title>Hero</title><desc>Spinning</desc></image></svg>"#
        );
        let hero_out = String::from_utf8(round_trip(&hero)).unwrap();
        assert!(
            hero_out.contains(r#"<g id="hero"><g data-d2-moving="">"#),
            "{hero_out}"
        );
        assert!(hero_out.contains(&format!(r#"xlink:href="{set_poster_uri}"><title>Hero</title><desc>Spinning</desc></image></g></g>"#)), "{hero_out}");

        for raw in [
            format!(r#"<svg><image href="{set_uri}"></svg>"#),
            format!(r#"<svg><image href="{set_uri}"/><image href="{set_uri}"></svg>"#),
            format!(r#"<svg><image href="{set_uri}"/><image href="{set_uri}">"#),
        ] {
            assert_eq!(
                apply_images(raw.as_bytes().to_vec(), 1 << 20).unwrap(),
                raw.as_bytes(),
                "{raw}"
            );
        }

        let circle = br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="4" opacity="0"><animate attributeName="opacity" to="1" dur="1s" fill="freeze"/></circle></svg>"#;
        let circle_poster_uri = format!(
            "data:image/svg+xml;base64,{}",
            STANDARD.encode(static_svg(circle).unwrap())
        );
        let circle_b64 = STANDARD.encode(circle);
        let escaped = String::from_utf8(circle.to_vec())
            .unwrap()
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;");
        let spaced = format!(
            " data: image/svg+xml ; charset=utf-8 ; BASE64 ,{} ",
            circle_b64
        );
        let broken_pad = format!("{} \n\t {}", &circle_b64[..12], &circle_b64[12..]);
        let matching = [
            format!("DATA:IMAGE/SVG+XML;BASE64,{circle_b64}"),
            format!("Data:Image/Svg+Xml;Base64,{circle_b64}"),
            format!("data:image/svg+xml;charset=utf-8;base64,{circle_b64}"),
            format!("DATA:IMAGE/SVG+XML;CHARSET=UTF-8;BASE64,{circle_b64}"),
            format!("data:image/svg+xml;charset=&quot;utf-8&quot;;base64,{circle_b64}"),
            spaced,
            format!(
                "data:IMAGE/SVG+XML,{}",
                path_escape(std::str::from_utf8(circle).unwrap())
            ),
            format!("data:image/svg+xml;base64,{broken_pad}"),
            format!(
                "data:image/svg+xml;base64,{}",
                circle_b64.replace('=', "%3D")
            ),
            format!(
                "data:image/svg+xml;base64,{}",
                base64::engine::general_purpose::STANDARD_NO_PAD.encode(circle)
            ),
            format!("data:image/svg&#43;xml;base64,{circle_b64}"),
            format!("data:image/svg+xml,{escaped}"),
        ];
        for uri in &matching {
            let doc =
                format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="{uri}"/></svg>"#);
            let out = String::from_utf8(round_trip(&doc)).unwrap();
            assert!(
                out.contains(&format!(
                    r#"<g data-d2-moving=""><image href="{uri}"/></g>"#
                )),
                "moving lost original\nuri={uri}\n{out}"
            );
            assert!(
                out.contains(&format!(
                    r#"<g data-d2-still=""><image href="{circle_poster_uri}"/></g>"#
                )),
                "still missing poster\nuri={uri}\n{out}"
            );
        }

        let non_matching = [
            format!("data:image/svg+xml-other;base64,{circle_b64}"),
            format!("data:image/svg+xml;base64;charset=utf-8,{circle_b64}"),
            format!("data:image/svg+xml;base64;,{circle_b64}"),
            format!("data:image/png;base64,{circle_b64}"),
            format!("data:image/svg+xml;charset=iso-8859-1;base64,{circle_b64}"),
            format!("data:image/\u{017f}vg+xml;base64,{circle_b64}"),
        ];
        for uri in &non_matching {
            let doc =
                format!(r#"<svg xmlns="http://www.w3.org/2000/svg"><image href="{uri}"/></svg>"#);
            assert_eq!(
                apply_images(doc.as_bytes().to_vec(), 1 << 20).unwrap(),
                doc.as_bytes(),
                "{uri}"
            );
        }

        let asset = br#"<svg><rect><animate attributeName="opacity" values="1;0;1" dur="1s"/></rect></svg>"#;
        let asset_uri = format!("data:image/svg+xml;base64,{}", STANDARD.encode(asset));
        for display in ["block", "none"] {
            let doc =
                format!(r#"<svg><image style="display:{display}" href="{asset_uri}"/></svg>"#);
            let out = String::from_utf8(round_trip(&doc)).unwrap();
            assert!(
                out.contains(&format!(
                    r#"<g data-d2-moving=""><image style="display:{display}"#
                )),
                "{out}"
            );
            assert!(
                out.contains(&format!(
                    r#"<g data-d2-still=""><image style="display:{display}"#
                )),
                "{out}"
            );
        }

        let html = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject width="40" height="20"><img data-d2-image-fit="" xmlns="http://www.w3.org/1999/xhtml" src="DATA:IMAGE/SVG+XML;CHARSET=UTF-8;BASE64,{b64}"></img></foreignObject></svg>"#
        );
        let html_out = String::from_utf8(round_trip(&html)).unwrap();
        assert!(
            html_out.contains(&format!(
                r#"src="DATA:IMAGE/SVG+XML;CHARSET=UTF-8;BASE64,{b64}" data-d2-moving=""></img>"#
            )),
            "{html_out}"
        );
        assert!(
            html_out.contains(&format!(r#"src="{poster_uri}" data-d2-still=""></img>"#)),
            "{html_out}"
        );
        assert!(
            html_out.contains(&format!(
                "<foreignObject width=\"40\" height=\"20\">{HTML_POSTER_STYLES}{POSTER_STYLES}<img"
            )),
            "{html_out}"
        );

        let unfitted = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><img xmlns="http://www.w3.org/1999/xhtml" src="data:IMAGE/SVG+XML;base64,{b64}"/></foreignObject></svg>"#
        );
        assert_eq!(
            apply_images(unfitted.as_bytes().to_vec(), 1 << 20).unwrap(),
            unfitted.as_bytes()
        );
    }
}
