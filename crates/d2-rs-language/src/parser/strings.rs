// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Recursive key, string and substitution productions from pinned parse.go.
use super::*;
use d2_rs_core::ast::{
    DoubleQuotedString, InterpolationBox, KeyPath, Node, Shared, StringBox, Substitution,
    UnquotedString,
};

fn literal(value: String, raw: Option<String>) -> InterpolationBox {
    InterpolationBox {
        string: Some(Shared::new(value.into())),
        raw_string: raw.map(Shared::new),
        ..Default::default()
    }
}
pub(crate) fn decode_escape(r: char) -> char {
    match r {
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        _ => r,
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct StringContext {
    pub in_key: bool,
    pub in_array: bool,
    pub before_edge: bool,
    pub link: bool,
}

impl<R: RuneReader> Parser<R> {
    /// Parse an import after `@` (or `...@`) has been consumed.
    pub fn parse_import(&mut self, spread: bool) -> d2_rs_core::ast::Import {
        self.parse_import_in(spread, false)
    }
    pub(super) fn parse_import_in(
        &mut self,
        spread: bool,
        in_array: bool,
    ) -> d2_rs_core::ast::Import {
        // Upstream subtracts "$" here; its byte/column width equals "@".
        let mut start = self.position.subtract('$', self.utf16_positions);
        if spread {
            for _ in 0..3 {
                start = start.subtract('.', self.utf16_positions);
            }
        }
        let mut pre = String::new();
        while let Some(r) = self.peek() {
            if !matches!(r, '.' | '/') {
                self.rewind();
                break;
            }
            pre.push(r);
            self.commit();
        }
        let mut path = self
            .parse_key_path(
                StringContext {
                    in_array,
                    ..Default::default()
                },
                false,
            )
            .0
            .and_then(|key| key.path);
        if path.is_none() {
            self.error(start, self.position, "import requires a path");
        }
        if let Some(parts) = &path
            && parts.len() > 1
        {
            let first = parts.get(0).unwrap().read().clone().unwrap();
            let second = parts.get(1).unwrap().read().clone().unwrap();
            let remove = first.read().unquoted_string.is_some()
                && second.read().unquoted_string.is_some()
                && second.read().scalar_bytes() == b"d2";
            if remove {
                let mut entries: Vec<_> = parts.iter().map(|p| p.read().clone()).collect();
                entries.remove(1);
                path = Some(entries.into());
            }
        }
        d2_rs_core::ast::Import {
            range: Range {
                path: self.path.clone(),
                start,
                end: self.position,
            },
            spread,
            pre,
            path,
        }
    }
    pub fn parse_string(&mut self, in_key: bool) -> StringBox {
        self.parse_string_in(StringContext {
            in_key,
            ..Default::default()
        })
    }
    pub(super) fn parse_string_in(&mut self, context: StringContext) -> StringBox {
        let (r, newlines) = self.peek_not_space();
        if r.is_none() || newlines > 0 {
            self.rewind();
            return StringBox::default();
        }
        let r = r.unwrap();
        self.commit();
        match r {
            '"' => StringBox {
                double_quoted_string: Some(Shared::new(
                    self.parse_double_quoted_string(context.in_key),
                )),
                ..Default::default()
            },
            '\'' => StringBox {
                single_quoted_string: Some(Shared::new(self.parse_single_quoted_string())),
                ..Default::default()
            },
            '|' => StringBox {
                block_string: Some(Shared::new(self.parse_block_string())),
                ..Default::default()
            },
            _ => {
                self.replay(r);
                StringBox {
                    unquoted_string: self.parse_unquoted_string_in(context).map(Shared::new),
                    ..Default::default()
                }
            }
        }
    }
    pub fn parse_key(&mut self) -> Option<KeyPath> {
        self.parse_key_path(
            StringContext {
                before_edge: true,
                ..Default::default()
            },
            false,
        )
        .0
    }
    pub(super) fn error_after_dot(&mut self, dot_end: Position) {
        self.error(
            dot_end.subtract('.', self.utf16_positions),
            dot_end,
            "expected a key segment after .",
        );
    }
    pub(super) fn parse_key_path(
        &mut self,
        mut context: StringContext,
        allow_scoped_group: bool,
    ) -> (Option<KeyPath>, bool) {
        context.in_key = true;
        let mut range = Range {
            path: self.path.clone(),
            start: self.position,
            ..Default::default()
        };
        let mut path = Vec::new();
        let mut dot_end = None;
        let mut scoped_group = false;
        loop {
            let (r, newlines) = self.peek_not_space();
            if allow_scoped_group && dot_end.is_some() && newlines == 0 && r == Some('(') {
                self.commit();
                scoped_group = true;
                break;
            }
            self.rewind();
            let part = if newlines == 0 && !matches!(r, None | Some('(' | '.')) {
                self.parse_string_in(context)
            } else {
                StringBox::default()
            };
            let Some(s) = part.unbox() else {
                if let Some(dot_end) = dot_end {
                    self.error_after_dot(dot_end);
                }
                break;
            };
            if part.unquoted_string.is_some() && part.scalar_bytes().starts_with(b"@") {
                let text = part.scalar_string();
                self.error(
                    s.range().start,
                    s.range().end,
                    &format!("{text} is not a valid import, did you mean ...{text}?"),
                );
            }
            if path.is_empty() {
                range.start = s.range().start;
            }
            path.push(Some(Shared::new(part)));
            let (r, newlines) = self.peek_not_space();
            let Some(r) = r else {
                break;
            };
            if newlines > 0 || r != '.' {
                self.rewind();
                break;
            }
            self.commit();
            dot_end = Some(self.position);
        }
        if path.is_empty() {
            return (None, false);
        }
        range.end = path
            .last()
            .unwrap()
            .as_ref()
            .unwrap()
            .read()
            .unbox()
            .unwrap()
            .range()
            .end;
        for part in &path {
            let length = part.as_ref().unwrap().read().scalar_bytes().len();
            if length > 518 {
                self.error(
                    range.start,
                    range.end,
                    &format!("key length {length} exceeds maximum allowed length of 518"),
                );
                break;
            }
        }
        (
            Some(KeyPath {
                range,
                path: Some(path.into()),
            }),
            scoped_group,
        )
    }
    pub fn parse_substitution(&mut self, spread: bool) -> Option<Substitution> {
        let mut start = self.position.subtract('$', self.utf16_positions);
        if spread {
            for _ in 0..3 {
                start = start.subtract('.', self.utf16_positions);
            }
        }
        self.consume_substitution_open()
            .then(|| self.substitution_body(start, spread))
    }
    pub(super) fn consume_substitution_open(&mut self) -> bool {
        let (r, newlines) = self.peek_not_space();
        if newlines > 0 || r != Some('{') {
            self.rewind();
            return false;
        }
        self.commit();
        true
    }
    pub(super) fn substitution_body(&mut self, start: Position, spread: bool) -> Substitution {
        let path = self
            .parse_key_path(StringContext::default(), false)
            .0
            .and_then(|k| k.path);
        if path.is_none() {
            self.error(
                start,
                self.position,
                "substitution requires a variable name",
            );
        }
        let (r, newlines) = self.peek_not_space();
        if r.is_none() {
            self.error(
                start,
                self.reader_position,
                "substitutions must be terminated by }",
            );
        } else if newlines > 0 || r != Some('}') {
            self.rewind();
            self.error(
                start,
                self.position,
                "substitutions must be terminated by }",
            );
        } else {
            self.commit();
        }
        Substitution {
            range: Range {
                path: self.path.clone(),
                start,
                end: self.position,
            },
            spread,
            path,
        }
    }
    pub fn parse_double_quoted_string(&mut self, in_key: bool) -> DoubleQuotedString {
        let start = self.position.subtract('"', self.utf16_positions);
        let mut value = Vec::new();
        let mut decoded = String::new();
        let mut raw = String::new();
        loop {
            let Some(r) = self.peek() else {
                self.error(
                    start,
                    self.reader_position,
                    "double quoted strings must be terminated with \"",
                );
                break;
            };
            if r == '\n' {
                self.rewind();
                self.error(
                    start,
                    self.position,
                    "double quoted strings must be terminated with \"",
                );
                break;
            }
            self.commit();
            if !in_key
                && r == '$'
                && let Some(sub) = self.parse_substitution(false)
            {
                if !decoded.is_empty() {
                    value.push(literal(std::mem::take(&mut decoded), None));
                }
                // Upstream does not clear the raw builder at a substitution.
                value.push(InterpolationBox {
                    substitution: Some(Shared::new(sub)),
                    ..Default::default()
                });
                continue;
            }
            if r == '"' {
                break;
            }
            if r != '\\' {
                decoded.push(r);
                raw.push(r);
                continue;
            }
            let Some(r2) = self.read() else {
                self.error(
                    self.position.subtract('\\', self.utf16_positions),
                    self.reader_position,
                    "unfinished escape sequence",
                );
                self.error(
                    start,
                    self.reader_position,
                    "double quoted strings must be terminated with \"",
                );
                break;
            };
            if r2 == '\n' {
                continue;
            }
            decoded.push(decode_escape(r2));
            raw.push('\\');
            raw.push(r2);
        }
        if !decoded.is_empty() {
            value.push(literal(decoded, Some(raw)));
        }
        DoubleQuotedString {
            range: Range {
                path: self.path.clone(),
                start,
                end: self.position,
            },
            value: if value.is_empty() {
                None
            } else {
                Some(value.into())
            },
        }
    }
    pub fn parse_unquoted_string(&mut self, in_key: bool) -> Option<UnquotedString> {
        self.parse_unquoted_string_in(StringContext {
            in_key,
            ..Default::default()
        })
    }
    fn parse_unquoted_string_in(&mut self, mut context: StringContext) -> Option<UnquotedString> {
        let start = self.position;
        let mut last_non_space = start;
        let mut decoded = String::new();
        let mut raw = String::new();
        let mut has_raw = false;
        let mut hash_prefixed = false;
        let mut values = Vec::new();
        let mut pattern: Option<Vec<d2_rs_core::ast::ByteString>> = None;
        let mut last_pattern = 0;
        let mut import_spread = true;
        for want in "...@".chars() {
            let Some(r) = self.peek() else {
                import_spread = false;
                break;
            };
            if r != want {
                import_spread = false;
            }
        }
        self.rewind();
        if import_spread {
            let end = "...@"
                .chars()
                .fold(self.position, |p, r| p.advance(r, self.utf16_positions));
            self.error(
                self.position,
                end,
                "unquoted strings cannot begin with ...@ as that's import spread syntax",
            );
        }
        while let Some(r) = self.peek() {
            if self.in_edge_group && r == ')' {
                if self.ends_edge_group() {
                    self.rewind();
                    break;
                }
                self.rewind();
                self.peek();
                self.commit();
                last_non_space = self.position;
                decoded.push(r);
                if has_raw {
                    raw.push(r);
                }
                continue;
            }
            if matches!(r, '\n' | ';' | '{' | '}') || (r == ']' && context.in_array) {
                self.rewind();
                break;
            }
            if r == '#' {
                // d2parser/parse.go:1309. A link value keeps '#' when the
                // decoded prefix is an HTTP(S) URL and the hash is not a comment.
                let mut consumed_link_hash = false;
                if context.link && values.is_empty() && is_http_link_prefix(&decoded) {
                    context.link = false;
                    let peeked = self.peek();
                    let space = peeked.is_some_and(|next| is_space(next) && next != '\n');
                    let mut next = peeked;
                    while next.is_some_and(|ch| is_space(ch) && ch != '\n') {
                        next = self.peek();
                    }
                    let eof = next.is_none();
                    self.rewind();
                    if !space || eof || matches!(next, Some('\n' | '#')) {
                        self.peek();
                        consumed_link_hash = true;
                    } else {
                        break;
                    }
                }
                if !consumed_link_hash {
                    if context.in_key || context.in_array || self.position != start {
                        self.rewind();
                        break;
                    }
                    let next = self.peek();
                    self.rewind();
                    if next
                        .is_none_or(|next| is_space(next) || matches!(next, '#' | ';' | '{' | '}'))
                    {
                        break;
                    }
                    hash_prefixed = true;
                    self.peek();
                }
            }
            if context.in_key {
                if matches!(r, ':' | '.') {
                    self.rewind();
                    break;
                }
                if r == '<' && context.before_edge {
                    let edge = self.starts_left_arrow(!decoded.is_empty());
                    self.rewind();
                    if edge {
                        break;
                    }
                    self.peek();
                }
                if r == '-' {
                    let next = self.peek();
                    self.rewind();
                    if matches!(next, Some('-' | '>' | '*')) {
                        break;
                    }
                    self.peek();
                }
            }
            if r == '*' {
                let pieces = pattern.get_or_insert_default();
                if !decoded.is_empty() {
                    // An interpolation can start a shorter text fragment
                    // between wildcards. A prior offset outside it belongs to
                    // the old fragment (v0.10.0 parse.go:1336-1341).
                    if last_pattern > decoded.len() {
                        last_pattern = 0;
                    }
                    pieces.push(decoded.as_bytes()[last_pattern..].to_vec().into());
                }
                pieces.push("*".into());
                last_pattern = decoded.len() + 1;
            }
            self.commit();
            if !is_space(r) {
                last_non_space = self.position;
            }
            if !context.in_key && r == '$' && self.consume_substitution_open() {
                let sub_start = last_non_space.subtract('$', self.utf16_positions);
                if !decoded.is_empty() {
                    let spelling = if has_raw {
                        std::mem::take(&mut raw)
                    } else {
                        decoded.clone()
                    };
                    values.push(literal(std::mem::take(&mut decoded), Some(spelling)));
                    has_raw = false;
                }
                let sub = self.substitution_body(sub_start, false);
                values.push(InterpolationBox {
                    substitution: Some(Shared::new(sub)),
                    ..Default::default()
                });
                if hash_prefixed {
                    last_non_space = self.position;
                }
                continue;
            }
            if r != '\\' {
                decoded.push(r);
                if has_raw {
                    raw.push(r);
                }
                continue;
            }
            let Some(r2) = self.read() else {
                self.error(
                    self.position.subtract('\\', self.utf16_positions),
                    self.reader_position,
                    "unfinished escape sequence",
                );
                break;
            };
            if r2 == '\n' {
                let (r, newlines) = self.peek_not_space();
                if r.is_none() || newlines > 0 {
                    self.rewind();
                    break;
                }
                self.commit();
                self.replay(r.unwrap());
                continue;
            }
            if !has_raw {
                raw.push_str(&decoded);
                has_raw = true;
            }
            decoded.push(decode_escape(r2));
            raw.push('\\');
            raw.push(r2);
            if hash_prefixed {
                last_non_space = self.position;
            }
        }
        let decoded = decoded.trim_end_matches(is_space).to_owned();
        let spelling = if has_raw {
            let trimmed = raw.trim_end_matches(is_space);
            // Keep the first escaped whitespace when the trailing backslash is unpaired.
            let backslashes = trimmed.len() - trimmed.trim_end_matches('\\').len();
            if backslashes % 2 == 1
                && let Some(escaped) = raw[trimmed.len()..].chars().next()
            {
                raw[..trimmed.len() + escaped.len_utf8()].to_owned()
            } else {
                trimmed.to_owned()
            }
        } else {
            decoded.clone()
        };
        if let Some(pattern) = &mut pattern
            && last_pattern < decoded.len()
        {
            pattern.push(decoded.as_bytes()[last_pattern..].to_vec().into());
        }
        if decoded.is_empty() && values.is_empty() {
            return None;
        }
        if !decoded.is_empty() {
            values.push(literal(decoded, Some(spelling)));
        }
        Some(UnquotedString {
            range: Range {
                path: self.path.clone(),
                start,
                end: last_non_space,
            },
            value: Some(values.into()),
            pattern: pattern.map(Into::into),
        })
    }
    fn ends_edge_group(&mut self) -> bool {
        let (next, newlines) = self.peek_not_space();
        newlines > 0
            || next.is_none_or(|r| matches!(r, ';' | '#' | '{' | '}' | '[' | ']' | ':' | '.'))
    }
    fn starts_left_arrow(&mut self, has_source: bool) -> bool {
        let mut next = self.peek();
        if next == Some('\\') {
            while let Some(r) = self.peek().filter(|r| is_space(*r)) {
                if r == '\n' {
                    return true;
                }
            }
            return false;
        }
        if matches!(next, Some('-' | '>' | '*')) {
            return true;
        }
        if !has_source {
            return false;
        }
        while next.is_some_and(|r| r != '\n' && is_space(r)) {
            next = self.peek();
        }
        if self.in_edge_group && next == Some(')') {
            return !self.ends_edge_group();
        }
        next.is_some_and(|r| !matches!(r, '\n' | ';' | '#' | '{' | '}' | ':' | '.' | '(' | '@'))
    }
}

/// `d2parser/parse.go` `isHTTPLinkPrefix`. A fragment stays in the value only
/// when the decoded prefix is a contiguous HTTP(S) URL with a hostname.
fn is_http_link_prefix(value: &str) -> bool {
    if value.chars().any(|ch| ch == '#' || is_space(ch)) {
        return false;
    }
    let Ok(parsed) = crate::compiler::import_urls::parse(value.as_bytes(), false) else {
        return false;
    };
    (parsed.scheme == b"http" || parsed.scheme == b"https") && !hostname(&parsed.host).is_empty()
}

fn hostname(host: &[u8]) -> &[u8] {
    if host.first() == Some(&b'[') {
        return host
            .iter()
            .position(|byte| *byte == b']')
            .map(|end| &host[1..end])
            .unwrap_or(&[]);
    }
    match host.iter().rposition(|byte| *byte == b':') {
        Some(index) => &host[..index],
        None => host,
    }
}
