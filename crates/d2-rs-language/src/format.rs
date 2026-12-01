// SPDX-License-Identifier: MPL-2.0
//! Native translation of pinned d2format. Output retains arbitrary AST bytes.
use std::borrow::Cow;

use crate::parser::key_scope::KeyScope;
use d2_rs_core::ast::keywords::{BOARD_KEYWORDS, is_reserved_keyword};
use d2_rs_core::ast::*;

mod markdown;
pub use markdown::format_markdown;

/// Format an AST node. Upstream mutates single-quoted raw spelling and synthetic
/// block-string ranges/values; shared nodes retain those same mutations here.
pub fn format(node: &Child) -> Vec<u8> {
    format_with_options(node, FormatOptions::default())
}

/// Per-call specials avoid global mutation while retaining upstream customization.
#[derive(Clone, Copy)]
pub struct FormatOptions<'a> {
    pub unquoted_key_specials: &'a str,
    pub unquoted_value_specials: &'a str,
}
impl Default for FormatOptions<'_> {
    fn default() -> Self {
        Self {
            unquoted_key_specials: UNQUOTED_KEY_SPECIALS,
            unquoted_value_specials: UNQUOTED_VALUE_SPECIALS,
        }
    }
}
pub fn format_with_options(node: &Child, options: FormatOptions<'_>) -> Vec<u8> {
    let mut printer = Printer {
        options,
        ..Default::default()
    };
    printer.node(node);
    printer.output
}
#[derive(Default)]
struct Printer<'a> {
    options: FormatOptions<'a>,
    output: Vec<u8>,
    indent: usize,
    in_key: bool,
    key_scope: KeyScope,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TokenPosition(u8);
impl TokenPosition {
    const STANDALONE: Self = Self(0);
    const ARRAY_ITEM: Self = Self(1);
    const BEFORE_MAP: Self = Self(2);
    const LINK: Self = Self(4);

    fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}
impl std::ops::BitOr for TokenPosition {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}
impl Printer<'_> {
    fn put(&mut self, bytes: impl AsRef<[u8]>) {
        self.output.extend_from_slice(bytes.as_ref());
    }
    fn newline(&mut self) {
        self.put(b"\n");
        self.output.resize(self.output.len() + self.indent, b' ');
    }
    fn node(&mut self, node: &Child) {
        self.node_at(node, TokenPosition::STANDALONE);
    }
    fn node_at(&mut self, node: &Child, position: TokenPosition) {
        match node {
            Child::Null(_) => self.put("null"),
            Child::Suspension(n) => self.put(if n.read().value {
                "suspend"
            } else {
                "unsuspend"
            }),
            Child::Boolean(n) => self.put(if n.read().value { "true" } else { "false" }),
            Child::Number(n) => self.put(&n.read().raw),
            Child::Comment(n) => {
                let n = n.read();
                for (i, line) in n.value.split('\n').enumerate() {
                    if i > 0 {
                        self.newline();
                    }
                    self.put("#");
                    if !line.is_empty() {
                        self.put(" ");
                    }
                    self.put(line);
                }
            }
            Child::BlockComment(n) => {
                let n = n.read();
                self.put("\"\"\"");
                if n.range.one_line() {
                    self.put(" ");
                }
                self.lines(n.value.as_bytes(), n.range.one_line());
                if n.range.one_line() {
                    self.put(" ");
                } else {
                    self.newline();
                }
                self.put("\"\"\"");
            }
            Child::Unquoted(n) => {
                let n = n.read();
                self.interpolations(&n.value, false, !n.range.one_line(), position);
            }
            Child::DoubleQuoted(n) => {
                self.put("\"");
                self.interpolations(&n.read().value, true, false, position);
                self.put("\"");
            }
            Child::SingleQuoted(n) => {
                let mut n = n.write();
                let value = escape(
                    &n.value.to_text(),
                    Escape::Single,
                    self.in_key,
                    true,
                    self.options,
                );
                if n.raw.is_empty() {
                    n.raw = value.clone();
                }
                self.put("'");
                self.put(value);
                self.put("'");
            }
            Child::Block(n) => self.block(&mut n.write()),
            Child::Substitution(n) => {
                let n = n.read();
                if n.spread {
                    self.put("...");
                }
                self.put("${");
                self.path(&n.path);
                self.put("}");
            }
            Child::Import(n) => {
                let n = n.read();
                if n.spread {
                    self.put("...");
                }
                self.put("@");
                let pre = clean_path(&n.pre);
                if pre != "." {
                    self.put(pre);
                    self.put("/");
                }
                let Some(path) = &n.path else { return };
                let mut parts = path.iter();
                let Some(filename) = parts.next() else { return };
                let filename = clean_path(
                    &filename
                        .read()
                        .as_ref()
                        .expect("nil import filename")
                        .read()
                        .scalar_string(),
                );
                let selects_d2 = path.get(1).is_some_and(|part| {
                    let part = part.read();
                    let part = part.as_ref().expect("nil import component").read();
                    part.unquoted_string.is_some() && part.with_scalar_bytes(|bytes| bytes == b"d2")
                });
                if selects_d2 || filename.eq_ignore_ascii_case("null") {
                    self.node(&Child::DoubleQuoted(Shared::new(DoubleQuotedString::flat(
                        filename,
                    ))));
                } else {
                    self.optional(
                        raw_string_box_with_specials(
                            filename,
                            true,
                            self.options.unquoted_key_specials,
                            self.options.unquoted_value_specials,
                        )
                        .unbox(),
                    );
                }
                for part in parts {
                    self.put(".");
                    let part = part.read();
                    if let Some(node) = part.as_ref().expect("nil import component").read().unbox()
                    {
                        self.node_at(&node, position);
                    }
                }
            }
            Child::KeyPath(n) => self.key(&n.read()),
            Child::Edge(n) => self.map_key(&Key {
                edges: Some(vec![Some(n.clone())].into()),
                ..Default::default()
            }),
            Child::EdgeIndex(n) => {
                let n = n.read();
                self.put("[");
                if n.glob {
                    self.put("*");
                } else {
                    self.put(n.int.as_ref().expect("nil edge index").read().to_string());
                }
                self.put("]");
            }
            Child::Key(n) => self.map_key(&n.read()),
            Child::Array(n) => self.array(&n.read()),
            Child::Map(n) => self.map(&n.read()),
        }
    }
    fn optional(&mut self, node: Option<Child>) {
        if let Some(node) = node {
            self.node(&node);
        }
    }
    fn lines(&mut self, value: &[u8], one_line: bool) {
        // The parser preserves indentation verbatim in blocks with no nonblank lines.
        let indent = !one_line && !trim_space(value).is_empty();
        for line in value.split(|b| *b == b'\n') {
            if !one_line {
                if indent && !line.is_empty() {
                    self.newline();
                } else {
                    self.put("\n");
                }
            }
            self.put(line);
        }
    }
    fn interpolations(
        &mut self,
        boxes: &Option<SharedSlice<InterpolationBox>>,
        double: bool,
        continued: bool,
        position: TokenPosition,
    ) {
        let Some(boxes) = boxes else { return };
        let whole_token = boxes.len() == 1;
        for (index, b) in boxes.iter().enumerate() {
            let b = b.read();
            if let Some(sub) = &b.substitution {
                self.node(&Child::Substitution(sub.clone()));
                continue;
            }
            let value = b.string.as_ref().expect("nil interpolation string").read();
            let last = index + 1 == boxes.len();
            let spelling = b.raw_string.as_ref().map(Shared::read);
            let mut raw = match spelling.as_deref() {
                Some(raw)
                    if whole_token || (!double && matches_unquoted_fragment(raw, &value, last)) =>
                {
                    if double {
                        Cow::Borrowed(raw.as_str())
                    } else {
                        escape_raw(raw, self.in_key, continued, position, index == 0, last)
                    }
                }
                _ => Cow::Owned(escape(
                    &value.to_text(),
                    if double {
                        Escape::Double
                    } else {
                        Escape::Unquoted
                    },
                    self.in_key,
                    whole_token,
                    self.options,
                )),
            };
            if self.in_key
                && whole_token
                && !double
                && matches!(self.key_scope, KeyScope::Board | KeyScope::Shape)
            {
                let lower = crate::parser::go_lower(&raw);
                if is_reserved_keyword(&lower)
                    && (self.key_scope == KeyScope::Board
                        || !BOARD_KEYWORDS.contains(&lower.as_str()))
                {
                    raw = Cow::Owned(lower);
                }
            }
            self.put(raw.as_bytes());
        }
    }
    fn block(&mut self, n: &mut BlockString) {
        let extend = n.quote.chars().next_back().unwrap_or('|');
        let mut opening = format!("|{}", n.quote);
        let mut closing = format!("{}|", n.quote);
        while contains(n.value.as_bytes(), opening.as_bytes())
            || contains(n.value.as_bytes(), closing.as_bytes())
        {
            opening.push(extend);
            closing.pop();
            closing.push(extend);
            closing.push('|');
        }
        if n.range == Range::default() {
            if n.value.as_bytes().contains(&b'\n') {
                n.range.start.line = 1;
                n.range.end.line = 2;
            }
            n.value = trim_space(n.value.as_bytes()).to_vec().into();
        }
        self.put(opening);
        self.put(&n.tag);
        if !n.range.one_line() {
            self.indent += 2;
        } else {
            self.put(" ");
        }
        self.lines(n.value.as_bytes(), n.range.one_line());
        if !n.range.one_line() {
            self.indent -= 2;
            self.newline();
        } else if !n.value.as_bytes().is_empty() {
            self.put(" ");
        }
        self.put(closing);
    }
    fn path(&mut self, path: &Option<SharedSlice<Option<Shared<StringBox>>>>) {
        for (i, slot) in path.iter().flat_map(SharedSlice::iter).enumerate() {
            if i > 0 {
                self.put(".");
            }
            self.optional(
                slot.read()
                    .as_ref()
                    .expect("nil path component")
                    .read()
                    .unbox(),
            );
        }
    }
    fn key(&mut self, key: &KeyPath) {
        self.in_key = true;
        self.path(&key.path);
        self.in_key = false;
    }
    fn field_path(&mut self, key: &KeyPath) -> KeyScope {
        let parent = self.key_scope;
        self.in_key = true;
        for (index, slot) in key.path.iter().flat_map(SharedSlice::iter).enumerate() {
            if index > 0 {
                self.put(".");
            }
            let slot = slot.read();
            let part = slot.as_ref().expect("nil path component").read();
            self.optional(part.unbox());
            self.key_scope = self.key_scope.child(&unquoted_name(&part));
        }
        self.in_key = false;
        std::mem::replace(&mut self.key_scope, parent)
    }
    fn arrow(&mut self, e: &Edge) {
        self.put(if e.src_arrow.is_empty() {
            "-"
        } else {
            &e.src_arrow
        });
        if e.dst_arrow.is_empty() {
            self.put("-");
        } else {
            if !e.src_arrow.is_empty() {
                self.put("-");
            }
            self.put(&e.dst_arrow);
        }
        if let Some(dst) = &e.dst {
            self.put(" ");
            self.key(&dst.read());
        }
    }
    fn map_key(&mut self, key: &Key) {
        if key.ampersand {
            self.put("&");
        } else if key.not_ampersand {
            self.put("!&");
        }
        let (value_scope, link) = self.key_scope.assignment(key);
        if let Some(path) = &key.key {
            self.field_path(&path.read());
        }
        let value_pos = if link {
            TokenPosition::LINK
        } else {
            TokenPosition::STANDALONE
        };
        if let Some(edges) = key.edges.as_ref().filter(|edges| !edges.is_empty()) {
            let first = edges.get(0).expect("nonempty edges");
            let first = first.read();
            let first = first.as_ref().expect("nil edge").read();
            if key.key.is_some() {
                self.put(".");
            }
            let grouped = key.key.is_some()
                || key.edge_index.is_some()
                || key.edge_key.is_some()
                || first.src_arrow == "*";
            if grouped {
                self.put("(");
            }
            let parent = std::mem::replace(&mut self.key_scope, KeyScope::Shape);
            if let Some(src) = &first.src {
                self.key(&src.read());
                self.put(" ");
            }
            self.arrow(&first);
            for edge in edges.iter().skip(1) {
                self.put(" ");
                self.arrow(&edge.read().as_ref().expect("nil edge").read());
            }
            self.key_scope = parent;
            if grouped {
                self.put(")");
            }
            if let Some(i) = &key.edge_index {
                self.node(&Child::EdgeIndex(i.clone()));
            }
            if let Some(k) = &key.edge_key {
                self.put(".");
                self.key(&k.read());
            }
        }
        let primary = key.primary.unbox();
        let has_primary = primary.is_some();
        if let Some(primary) = primary {
            self.put(": ");
            self.node_at(&primary, TokenPosition::BEFORE_MAP | value_pos);
        }
        if let Some(value) = key.value.unbox() {
            self.put(if has_primary { " " } else { ": " });
            let parent = std::mem::replace(&mut self.key_scope, value_scope);
            self.node_at(&value, value_pos);
            self.key_scope = parent;
        }
    }
    fn array(&mut self, a: &Array) {
        self.put("[");
        let one = a.range.one_line();
        if !one {
            self.indent += 2;
        }
        let mut previous = a.range.clone();
        let mut has_previous = false;
        for (i, b) in a.nodes.iter().flat_map(SharedSlice::iter).enumerate() {
            let b = b.read();
            let node = b.unbox().expect("nil array node");
            let range = node.range();
            if i > 0
                && b.comment.is_some()
                && range.start.line == previous.end.line
                && range.one_line()
            {
                self.put(" ");
                self.node(&node);
                continue;
            }
            if !one {
                if has_previous && range.start.line - previous.end.line > 1 {
                    self.put("\n");
                }
                self.newline();
            } else if i > 0 {
                self.put("; ");
            }
            self.node_at(&node, TokenPosition::ARRAY_ITEM);
            previous = range;
            has_previous = true;
        }
        if !one {
            self.indent -= 2;
            self.newline();
        }
        self.put("]");
    }
    fn map(&mut self, m: &Map) {
        let file = m.is_file_map();
        let count = m.nodes.as_ref().map_or(0, SharedSlice::len);
        let one = !file && (count == 0 || m.range.one_line());
        if !file {
            self.put("{");
            if !one {
                self.indent += 2;
            }
        }
        let mut previous = m.range.clone();
        let mut has_previous = false;
        for (i, b) in m.nodes.iter().flat_map(SharedSlice::iter).enumerate() {
            let b = b.read();
            let node = b.unbox().expect("nil map node");
            let range = node.range();
            if i > 0
                && b.comment.is_some()
                && range.start.line == previous.end.line
                && range.one_line()
            {
                self.put(" ");
                self.node(&node);
                continue;
            }
            if !one {
                // Scenarios and steps inherit the state at their declaration.
                if has_previous
                    && (range.start.line - previous.end.line > 1
                        || (self.key_scope == KeyScope::Board && is_board_node(&b)))
                {
                    self.put("\n");
                }
                if !file || i > 0 {
                    self.newline();
                }
            } else if i > 0 {
                self.put("; ");
            }
            self.node(&node);
            previous = range;
            has_previous = true;
        }
        if !file {
            if !one {
                self.indent -= 2;
                self.newline();
            }
            self.put("}");
        } else if count > 0 {
            self.put("\n");
        }
    }
}
fn unquoted_name(part: &StringBox) -> String {
    part.unquoted_string.as_ref().map_or_else(String::new, |_| {
        crate::parser::go_lower(&part.scalar_string())
    })
}

fn is_board_node(node: &MapNodeBox) -> bool {
    let Some(key) = &node.map_key else {
        return false;
    };
    let key = key.read();
    let Some(path) = &key.key else { return false };
    let path = path.read();
    let Some(parts) = path.path.as_ref().filter(|parts| parts.len() == 1) else {
        return false;
    };
    let part = parts.get(0).expect("one path component");
    let part = part.read();
    BOARD_KEYWORDS
        .contains(&unquoted_name(&part.as_ref().expect("nil path component").read()).as_str())
}

fn escape_raw(
    raw: &str,
    in_key: bool,
    continued: bool,
    position: TokenPosition,
    first: bool,
    last: bool,
) -> Cow<'_, str> {
    let openers = if in_key { "'\"|(&" } else { "'\"|[@" };
    let folded_opener = continued
        && first
        && (raw.starts_with(|ch| openers.contains(ch))
            || raw.starts_with("...")
            || (in_key && raw.starts_with("!&")));
    let hash_opener = raw.starts_with('#')
        && (position == TokenPosition::ARRAY_ITEM || !first || in_key || (last && raw == "#"));
    let folded_edge = continued && in_key && raw.contains(['-', '<']);
    let array_bracket = position == TokenPosition::ARRAY_ITEM && raw.contains(']');
    let primary_dollar =
        position.intersects(TokenPosition::BEFORE_MAP) && last && raw.ends_with('$');
    // d2format/escape.go escapeRawInContext: link values keep an internal '#'.
    let internal_hash = raw.bytes().position(|byte| byte == b'#') > Some(0)
        && (!position.intersects(TokenPosition::LINK)
            || (position.intersects(TokenPosition::BEFORE_MAP) && last && raw.ends_with('#')));
    if !(folded_opener
        || hash_opener
        || folded_edge
        || array_bracket
        || primary_dollar
        || internal_hash)
    {
        return Cow::Borrowed(raw);
    }

    // Escape only context-sensitive characters that have no escape already.
    let mut output = String::new();
    if folded_opener || hash_opener {
        output.push('\\');
    }
    let mut start = 0;
    let mut bytes = raw.bytes().enumerate();
    while let Some((index, byte)) = bytes.next() {
        if byte == b'\\' {
            bytes.next();
            continue;
        }
        if (folded_edge
            && (byte == b'<'
                || (byte == b'-'
                    && matches!(raw.as_bytes().get(index + 1), Some(b'-' | b'>' | b'*')))))
            || (array_bracket && byte == b']')
            || (primary_dollar && index == raw.len() - 1)
            || (internal_hash && index > 0 && byte == b'#')
        {
            output.push_str(&raw[start..index]);
            output.push('\\');
            start = index;
        }
    }
    if output.is_empty() {
        Cow::Borrowed(raw)
    } else {
        output.push_str(&raw[start..]);
        Cow::Owned(output)
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
fn trim_space(mut value: &[u8]) -> &[u8] {
    while !value.is_empty() {
        let (r, n) = crate::parser::decode_rune(value);
        if !crate::parser::is_space(r) {
            break;
        }
        value = &value[n..];
    }
    // Invalid suffix bytes terminate trimming, like Go's TrimSpace.
    while !value.is_empty() {
        let mut start = value.len() - 1;
        while start > 0 && value[start] & 0xc0 == 0x80 {
            start -= 1;
        }
        let (r, n) = crate::parser::decode_rune(&value[start..]);
        if start + n != value.len() || !crate::parser::is_space(r) {
            break;
        }
        value = &value[..start];
    }
    value
}
#[derive(Clone, Copy)]
enum Escape {
    Single,
    Double,
    Unquoted,
}
fn matches_unquoted_fragment(raw: &str, value: &ByteString, last: bool) -> bool {
    if !raw.contains('\\') {
        return raw.as_bytes() == value.as_bytes();
    }
    let text = value.to_text();
    let mut remaining = text.chars();
    let mut raw = raw.chars();
    while let Some(mut rune) = raw.next() {
        if rune == '\\' {
            let Some(escaped) = raw.next() else {
                return false;
            };
            rune = crate::parser::decode_escape(escaped);
        }
        match remaining.next() {
            Some(want) if want == rune => {}
            None if last && crate::parser::is_space(rune) => {}
            _ => return false,
        }
    }
    remaining.next().is_none()
}

fn escape(
    value: &str,
    kind: Escape,
    in_key: bool,
    whole_token: bool,
    options: FormatOptions<'_>,
) -> String {
    if matches!(kind, Escape::Unquoted) && whole_token {
        if value.is_empty() {
            return "\"\"".into();
        }
        if value.eq_ignore_ascii_case("null") {
            return "'null'".into();
        }
    }
    let mut out = String::new();
    for (i, r) in value.char_indices() {
        if r == '\n' {
            out.push_str("\\n");
            continue;
        }
        let slash = match kind {
            Escape::Single => {
                if r == '\'' {
                    out.push('\'');
                }
                false
            }
            Escape::Double => r == '"' || r == '\\' || (!in_key && r == '$'),
            Escape::Unquoted => match r {
                '\'' | '"' | '|' => i == 0,
                '-' if in_key => value.as_bytes().get(i + 1) == Some(&b'-'),
                '&' if in_key => i == 0,
                _ => {
                    if in_key {
                        options.unquoted_key_specials.contains(r)
                    } else {
                        options.unquoted_value_specials.contains(r)
                    }
                }
            },
        };
        if slash {
            out.push('\\');
        }
        out.push(r);
    }
    out
}
fn clean_path(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts = Vec::new();
    for p in path.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push(p);
                }
            }
            _ => parts.push(p),
        }
    }
    let result = format!("{}{}", if absolute { "/" } else { "" }, parts.join("/"));
    if result.is_empty() {
        ".".into()
    } else {
        result
    }
}

/// Canonical parseable spelling of each key component. Empty paths return None,
/// preserving the source API's nil result independently of empty byte output.
pub fn key_path(path: &KeyPath) -> Option<Vec<Vec<u8>>> {
    key_path_with_options(path, FormatOptions::default())
}
pub fn key_path_with_options(path: &KeyPath, options: FormatOptions<'_>) -> Option<Vec<Vec<u8>>> {
    let parts = path.path.as_ref().filter(|p| !p.is_empty())?;
    Some(
        parts
            .iter()
            .map(|slot| {
                canonical_component(
                    &slot.read().as_ref().expect("nil key component").read(),
                    options,
                )
            })
            .collect(),
    )
}
/// Canonicalize scalar values, ignoring input quote forms as upstream does.
pub fn format_key_path(path: &[StringBox]) -> Vec<u8> {
    format_key_path_with_options(path, FormatOptions::default())
}
pub fn format_key_path_with_options(path: &[StringBox], options: FormatOptions<'_>) -> Vec<u8> {
    let mut output = Vec::new();
    for (i, part) in path.iter().enumerate() {
        if i > 0 {
            output.push(b'.');
        }
        output.extend(canonical_component(part, options));
    }
    output
}
fn canonical_component(part: &StringBox, options: FormatOptions<'_>) -> Vec<u8> {
    // d2format/keypath.go's plainKey path avoids temporary shared AST nodes.
    // Input quote forms are ignored, reserved words are lowercased, and null
    // remains quoted. Custom specials still decide whether quoting is required.
    if let Some(bytes) = part.with_scalar_bytes(|bytes| {
        (!bytes.is_empty()
            && bytes.iter().all(|byte| {
                (byte.is_ascii_alphanumeric() || *byte == b'_')
                    && !options.unquoted_key_specials.as_bytes().contains(byte)
            }))
        .then(|| {
            let mut spelling = bytes.to_ascii_lowercase();
            if spelling == b"null" {
                return b"'null'".to_vec();
            }
            if !is_reserved_keyword(std::str::from_utf8(&spelling).expect("ASCII key")) {
                spelling.copy_from_slice(bytes);
            }
            spelling
        })
    }) {
        return bytes;
    }
    // Reconstruct spelling without changing the caller's stored bytes.
    let bytes = ByteString::from(part.scalar_bytes());
    let value = raw_string_box_with_specials(
        bytes,
        true,
        options.unquoted_key_specials,
        options.unquoted_value_specials,
    );
    let mut printer = Printer {
        options,
        in_key: true,
        ..Default::default()
    };
    printer.optional(value.unbox());
    printer.output
}
