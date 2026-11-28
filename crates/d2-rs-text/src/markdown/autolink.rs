// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/scanner.go, parser/auto_link.go, ast/inline.go.
use super::{
    arena::NodeId,
    bytes::Bytes,
    context::{Context, NodeKind},
    inline::Text,
    reader_api::ReaderCursor,
    text::Segment,
};
use serde::{Deserialize, Serialize};

/// Goldmark v2 ScanURL: a 2-32 character scheme, a colon, then URL bytes.
pub fn find_url_index(b: &[u8]) -> Option<usize> {
    if !b.first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut i = 1;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || matches!(b[i], b'+' | b'-' | b'.')) {
        i += 1;
    }
    if i == 1 || i > 32 || i >= b.len() || b[i] != b':' {
        return None;
    }
    i += 1;
    while i < b.len() && b[i] > 32 && !matches!(b[i], b'<' | b'>') {
        i += 1;
    }
    Some(i)
}

/// Goldmark v2 ScanEmail: at most 64 local-part bytes, then a domain.
pub fn find_email_index(b: &[u8]) -> Option<usize> {
    let limit = b.len().min(64);
    let mut i = 0;
    while i < limit && (b[i].is_ascii_alphanumeric() || b"!#$%&'*+-./=?^_`{|}~".contains(&b[i])) {
        i += 1;
    }
    if i == 0 || b.get(i) != Some(&b'@') {
        return None;
    }
    i += 1;
    if i >= b.len() {
        return None;
    }
    let n = scan_domain(&b[i..]);
    (n != 0).then_some(i + n)
}

// ScanDomain: dot-separated labels, at most 255 bytes after the first label.
fn scan_domain(b: &[u8]) -> usize {
    let mut n = scan_domain_label(b);
    if n == 0 {
        return 0;
    }
    while n < b.len() && b[n] == b'.' {
        let m = scan_domain_label(&b[n + 1..]);
        if m == 0 {
            break;
        }
        n += 1 + m;
        if n > 255 {
            return 0;
        }
    }
    n
}

// scanDomainLabel: an alphanumeric start, at most 63 bytes, no trailing '-'.
fn scan_domain_label(b: &[u8]) -> usize {
    if !b.first().is_some_and(u8::is_ascii_alphanumeric) {
        return 0;
    }
    let limit = b.len().min(63);
    let mut i = 1;
    while i < limit && (b[i].is_ascii_alphanumeric() || b[i] == b'-') {
        i += 1;
    }
    while i > 1 && b[i - 1] == b'-' {
        i -= 1;
    }
    i
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AutoLink {
    pub typ: u8,
    pub value: NodeId,
    pub protocol: Option<Bytes>,
}
impl Context {
    pub fn parse_autolink(&mut self, block: &mut impl ReaderCursor) -> Option<NodeId> {
        let (line, segment) = block.peek_line();
        let line = line.expect("autolink parser reached EOF");
        let bytes = line.bytes();
        let (stop, typ) = if let Some(stop) = find_email_index(&bytes[1..]) {
            (stop, 1)
        } else {
            (find_url_index(&bytes[1..])?, 2)
        };
        let stop = stop + 1;
        if bytes.get(stop) != Some(&b'>') {
            return None;
        }
        let value = self.arena.insert(NodeKind::Text(Text::new(Segment::new(
            segment.start + 1,
            segment.start + stop as isize,
        ))));
        block.advance(stop as isize + 1);
        Some(self.arena.insert(NodeKind::AutoLink(AutoLink {
            typ,
            value,
            protocol: None,
        })))
    }
    pub fn autolink_label(&self, id: NodeId, source: &Bytes) -> Bytes {
        let NodeKind::AutoLink(link) = &self.arena.node(id).data else {
            panic!("not an autolink")
        };
        let NodeKind::Text(text) = &self.arena.node(link.value).data else {
            panic!("not autolink text")
        };
        text.segment.value_shared(source)
    }
    pub fn autolink_url(&self, id: NodeId, source: &Bytes) -> Bytes {
        let NodeKind::AutoLink(link) = &self.arena.node(id).data else {
            panic!("not an autolink")
        };
        let label = self.autolink_label(id, source);
        if let Some(protocol) = &link.protocol {
            let mut value = protocol.bytes().to_vec();
            value.extend_from_slice(b"://");
            value.extend_from_slice(&label.bytes());
            Bytes::new(&value)
        } else {
            label
        }
    }
}
