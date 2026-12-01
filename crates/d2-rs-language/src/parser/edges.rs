// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Map keys, edge groups and indices from pinned d2parser/parse.go.
use super::strings::StringContext;
use super::*;
use d2_rs_core::ast::{Edge, EdgeIndex, Key, KeyPath, Shared};
fn has_key(k: &Key) -> bool {
    k.key.is_some() || k.edges.as_ref().is_some_and(|e| !e.is_empty())
}
impl<R: RuneReader> Parser<R> {
    pub fn parse_map_key(&mut self) -> Option<Key> {
        let mut key = Key {
            range: Range {
                path: self.path.clone(),
                start: self.position,
                ..Default::default()
            },
            ..Default::default()
        };
        self.map_key_contents(&mut key);
        key.range.end = self.position;
        has_key(&key).then_some(key)
    }
    fn map_key_contents(&mut self, key: &mut Key) {
        let Some(r) = self.peek() else {
            return;
        };
        if r == '!' {
            if self.peek() == Some('&') {
                self.commit();
                key.not_ampersand = true;
            } else {
                self.rewind();
            }
        } else if r == '&' {
            self.commit();
            key.ampersand = true;
        } else {
            self.rewind();
        }
        let marker_end = self.position;
        let errors_before = self.errors.errors.as_ref().map_or(0, Vec::len);
        self.map_key_operand(key);
        if (key.ampersand || key.not_ampersand)
            && !has_key(key)
            && self.errors.errors.as_ref().map_or(0, Vec::len) == errors_before
        {
            self.error(
                key.range.start,
                marker_end,
                "filter requires a key or connection",
            );
        }
    }
    fn map_key_operand(&mut self, key: &mut Key) {
        let Some(r) = self.peek() else {
            return;
        };
        if r == '(' {
            self.commit();
            self.parse_edge_group(key);
            return;
        }
        self.rewind();
        let (path, scoped_group) = self.parse_key_path(
            StringContext {
                before_edge: true,
                ..Default::default()
            },
            true,
        );
        let path = path.map(Shared::new);
        key.key = path.clone();
        if scoped_group {
            self.parse_edge_group(key);
            return;
        }
        let (r, newlines) = self.peek_not_space();
        let Some(r) = r else {
            return;
        };
        if newlines > 0 {
            self.rewind();
            return;
        }
        match r {
            '(' => {
                self.commit();
                if path.is_some() {
                    self.error(
                        self.position.subtract('(', self.utf16_positions),
                        self.position,
                        "expected . before scoped connection",
                    );
                }
                self.parse_edge_group(key);
            }
            '<' | '>' | '-' => {
                self.rewind();
                key.key = None;
                self.parse_edges(key, path);
                self.parse_map_key_value(key);
            }
            _ => {
                self.rewind();
                self.parse_map_key_value(key);
            }
        }
    }
    fn parse_map_key_value(&mut self, key: &mut Key) {
        let (r, newlines) = self.peek_not_space();
        let Some(r) = r else {
            return;
        };
        if newlines > 0 {
            self.rewind();
            return;
        }
        match r {
            '{' => {
                self.rewind();
                if !has_key(key) {
                    return;
                }
            }
            ':' => {
                self.commit();
                if !has_key(key) {
                    self.error(key.range.start, self.position, "map value without key");
                }
            }
            _ => {
                self.rewind();
                return;
            }
        }
        let (value_scope, link) = self.key_scope.assignment(key);
        let parent = std::mem::replace(&mut self.key_scope, value_scope);
        key.value = self.parse_value_in(StringContext {
            link,
            ..Default::default()
        });
        if key.value.unbox().is_none() {
            self.error(
                self.position.subtract(':', self.utf16_positions),
                self.position,
                "missing value after colon",
            );
        }
        let scalar = key.value.scalar_box();
        if scalar.unbox().is_some() {
            let (r, newlines) = self.peek_not_space();
            if newlines > 0 || r != Some('{') {
                self.rewind();
                self.key_scope = parent;
                return;
            }
            self.commit();
            self.replay('{');
            key.primary = scalar;
            key.value = self.parse_value();
        }
        self.key_scope = parent;
    }
    fn parse_edge_group(&mut self, key: &mut Key) {
        let group_start = self.position.subtract('(', self.utf16_positions);
        self.in_edge_group = true;
        let src = self.parse_key().map(Shared::new);
        self.parse_edges(key, src);
        self.in_edge_group = false;
        let (r, newlines) = self.peek_not_space();
        if r != Some(')') || newlines > 0 {
            self.rewind();
            self.error(
                group_start,
                self.position,
                "edge groups must be terminated with )",
            );
            return;
        }
        self.commit();
        if key.edges.as_ref().is_none_or(|edges| edges.is_empty()) {
            self.error(
                group_start,
                self.position,
                "edge groups must contain a connection",
            );
        }
        let (r, newlines) = self.peek_not_space();
        if r.is_none() || newlines > 0 {
            self.rewind();
            return;
        }
        if r == Some('[') {
            self.commit();
            key.edge_index = self.parse_edge_index().map(Shared::new);
        } else {
            self.rewind();
        }
        let (r, newlines) = self.peek_not_space();
        if r.is_none() || newlines > 0 {
            self.rewind();
            return;
        }
        if r == Some('.') {
            self.commit();
            let dot_end = self.position;
            key.edge_key = self
                .parse_key_path(StringContext::default(), false)
                .0
                .map(Shared::new);
            if key.edge_key.is_none() {
                self.error_after_dot(dot_end);
            }
        } else {
            self.rewind();
        }
        self.parse_map_key_value(key);
    }
    pub fn parse_edge_index(&mut self) -> Option<EdgeIndex> {
        let mut index = EdgeIndex {
            range: Range {
                path: self.path.clone(),
                start: self.position.subtract('[', self.utf16_positions),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut text = String::new();
        loop {
            // Leave entry, value and comment delimiters for the enclosing parser.
            let Some(r) = self
                .peek()
                .filter(|r| !matches!(r, '\n' | ';' | ':' | '{' | '}' | '#'))
            else {
                self.rewind();
                self.error(index.range.start, self.position, "unterminated edge index");
                return None;
            };
            self.commit();
            if r == ']' {
                break;
            }
            text.push(r);
        }
        index.range.end = self.position;
        let token = text.trim_matches(is_space);
        if token == "*" {
            index.glob = true;
            return Some(index);
        }
        // Rust's integer parser accepts a leading sign, so check the first byte.
        if token.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            match token.parse::<i64>() {
                Ok(value) => {
                    index.int = Some(Shared::new(value));
                    return Some(index);
                }
                Err(error) if *error.kind() == std::num::IntErrorKind::PosOverflow => {
                    self.error(index.range.start, self.position, "edge index is too large");
                    return None;
                }
                Err(_) => {}
            }
        }
        self.error(
            index.range.start,
            self.position,
            "edge index must be a nonnegative decimal integer or *",
        );
        None
    }
    fn parse_edges(&mut self, key: &mut Key, mut src: Option<Shared<KeyPath>>) {
        let mut edges = Vec::new();
        loop {
            let mut edge = Edge {
                range: Range {
                    path: self.path.clone(),
                    start: src.as_ref().map_or(self.position, |s| s.read().range.start),
                    ..Default::default()
                },
                src: src.clone(),
                ..Default::default()
            };
            let (r, newlines) = self.peek_not_space();
            let Some(r) = r else {
                break;
            };
            if newlines > 0 {
                self.rewind();
                break;
            }
            if matches!(r, '<' | '*') {
                edge.src_arrow = r.to_string();
            } else if r != '-' {
                self.rewind();
                break;
            }
            if src.is_none() {
                let start = self.lookahead_position.subtract(r, self.utf16_positions);
                self.error(start, self.lookahead_position, "connection missing source");
                edge.range.start = start;
            }
            self.commit();
            let valid = self.edge_contents(&mut edge);
            edge.range.end = self.position;
            if !valid {
                break;
            }
            let dst = self.parse_key().map(Shared::new);
            if let Some(dst) = &dst {
                edge.dst = Some(dst.clone());
                edge.range.end = dst.read().range.end;
            } else {
                self.error(
                    edge.range.start,
                    self.position,
                    "connection missing destination",
                );
            }
            edges.push(Some(Shared::new(edge)));
            src = dst;
        }
        if !edges.is_empty() {
            key.edges = Some(edges.into());
        }
    }
    fn edge_contents(&mut self, edge: &mut Edge) -> bool {
        let first_char_end = self.position;
        let mut single_hyphen = edge.src_arrow.is_empty();
        loop {
            let Some(r) = self.peek() else {
                self.error(
                    edge.range.start,
                    self.reader_position,
                    "unterminated connection",
                );
                return false;
            };
            match r {
                '>' | '*' => {
                    edge.dst_arrow = r.to_string();
                    self.commit();
                    return true;
                }
                '\\' => {
                    self.commit();
                    let (r, newlines) = self.peek_not_space();
                    let Some(r) = r else {
                        continue;
                    };
                    if newlines == 0 {
                        self.rewind();
                        self.error(
                            edge.range.start,
                            self.reader_position,
                            "only newline escapes are allowed in connections",
                        );
                        return false;
                    }
                    if newlines > 1 {
                        self.rewind();
                        continue;
                    }
                    self.commit();
                    self.replay(r);
                }
                '-' => {
                    self.commit();
                    single_hyphen = false;
                }
                _ => {
                    self.rewind();
                    if single_hyphen {
                        self.error(
                            first_char_end.subtract('-', self.utf16_positions),
                            first_char_end,
                            "use -- for an undirected connection",
                        );
                    }
                    return true;
                }
            }
        }
    }
}
