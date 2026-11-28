// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/raw_html.go and parser/html_scan.go.
use super::{
    arena::NodeId,
    block_reader::BlockReader,
    context::{Context, NodeKind},
    reader_api::ReaderCursor,
    text::Segment,
};
impl Context {
    /// Comments, processing instructions, declarations and CDATA.
    pub fn parse_raw_html_delimited(&mut self, block: &mut impl ReaderCursor) -> Option<NodeId> {
        let (line, _) = block.peek_line();
        let line = line?;
        let bytes = line.bytes();
        let (closer, comment) = if bytes.starts_with(b"<!--") {
            (b"-->".as_slice(), true)
        } else if bytes.starts_with(b"<?") {
            (b"?>".as_slice(), false)
        } else if bytes.len() > 2 && bytes[1] == b'!' && bytes[2].is_ascii_alphabetic() {
            (b">".as_slice(), false)
        } else if bytes.starts_with(b"<![CDATA[") {
            (b"]]>".as_slice(), false)
        } else {
            return None;
        };
        let saved = block.position();
        let node = self.arena.insert(NodeKind::RawHtml {
            segments: Vec::new(),
        });
        if comment {
            let n = if bytes.starts_with(b"<!-->") {
                Some(5)
            } else if bytes.starts_with(b"<!--->") {
                Some(6)
            } else {
                None
            };
            if let Some(n) = n {
                let (_, segment) = block.peek_line();
                self.append_raw_html_segment(node, segment.with_stop(segment.start + n));
                block.advance(n);
                return Some(node);
            }
        }
        let mut offset = if comment { 4 } else { 0 };
        loop {
            let (line, segment) = block.peek_line();
            let Some(line) = line else { break };
            let bytes = line.bytes();
            let found = bytes[offset..]
                .windows(closer.len())
                .position(|v| v == closer);
            if let Some(index) = found {
                let n = (offset + index + closer.len()) as isize;
                self.append_raw_html_segment(node, segment.with_stop(segment.start + n));
                block.advance(n);
                return Some(node);
            }
            self.append_raw_html_segment(node, segment);
            offset = 0;
            block.advance_line();
        }
        block.set_position(saved.0, saved.1);
        None
    }
    fn append_raw_html_segment(&mut self, node: NodeId, segment: Segment) {
        let NodeKind::RawHtml { segments } = &mut self.arena.node_mut(node).data else {
            unreachable!()
        };
        segments.push(segment);
    }
}

/// Prefix language of Goldmark's openTagRegexp/closeTagRegexp. This accepts
/// byte slices like regexp.FindIndex; reader-specific EOF/lookahead semantics
/// belong to the separate Markdown reader adapter.
pub fn match_tag_prefix(source: &[u8], closing: bool) -> Option<usize> {
    let prefix: &[u8] = if closing { b"</" } else { b"<" };
    if !source.starts_with(prefix) {
        return None;
    }
    let mut i = prefix.len();
    if !source.get(i).is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    i += 1;
    while source
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
    {
        i += 1;
    }
    loop {
        let mut end = i;
        while end < source.len() {
            match source[end] {
                b' ' | b'\t' | b'\n' => end += 1,
                b'\r' if source.get(end + 1) == Some(&b'\n') => end += 2,
                _ => break,
            }
        }
        if !closing && source.get(end) == Some(&b'/') {
            end += 1;
        }
        if source.get(end) == Some(&b'>') {
            return Some(end + 1);
        }
        if closing {
            return None;
        }
        let before = i;
        while source
            .get(i)
            .is_some_and(|b| matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        {
            i += 1;
        }
        if i == before
            || !source
                .get(i)
                .is_some_and(|b| b.is_ascii_alphabetic() || matches!(b, b'_' | b':'))
        {
            return None;
        }
        i += 1;
        while source
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-'))
        {
            i += 1;
        }
        let after_name = i;
        while source
            .get(i)
            .is_some_and(|b| matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        {
            i += 1;
        }
        if source.get(i) != Some(&b'=') {
            i = after_name;
            continue;
        }
        i += 1;
        while source
            .get(i)
            .is_some_and(|b| matches!(b, b'\r' | b'\n' | b' ' | b'\t'))
        {
            i += 1;
        }
        let first = *source.get(i)?;
        if matches!(first, b'\'' | b'"') {
            i += 1;
            while source.get(i).is_some_and(|&b| b != first) {
                i += 1;
            }
            if source.get(i) != Some(&first) {
                return None;
            }
            i += 1;
        } else {
            let start = i;
            while source
                .get(i)
                .is_some_and(|&b| b > 32 && !matches!(b, b'"' | b'\'' | b'=' | b'<' | b'>' | 96))
            {
                i += 1;
            }
            if i == start {
                return None;
            }
        }
    }
}

fn attr_separator(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

fn unquoted_attr_byte(byte: u8) -> bool {
    byte > b' ' && byte < 0xff && !matches!(byte, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
}

fn advance_while(block: &mut BlockReader<'_>, predicate: impl Fn(u8) -> bool) -> usize {
    let length = block.peek_line().0.map_or(0, |line| {
        line.bytes().iter().take_while(|&&b| predicate(b)).count()
    });
    if length != 0 {
        block.advance(length as isize);
    }
    length
}

fn skip_attr_separators(block: &mut BlockReader<'_>) -> bool {
    let mut consumed = false;
    while advance_while(block, attr_separator) != 0 {
        consumed = true;
    }
    consumed
}

fn scan_attr_value(block: &mut BlockReader<'_>) -> bool {
    skip_attr_separators(block);
    let first = block.peek();
    if matches!(first, b'\'' | b'"') {
        block.advance(1);
        while let (Some(line), _) = block.peek_line() {
            if let Some(offset) = line.bytes().iter().position(|&byte| byte == first) {
                block.advance((offset + 1) as isize);
                return true;
            }
            block.advance_line();
        }
        return false;
    }
    advance_while(block, unquoted_attr_byte) != 0
}

fn scan_open_tag_attrs(block: &mut BlockReader<'_>) {
    while skip_attr_separators(block)
        && (block.peek().is_ascii_alphabetic() || matches!(block.peek(), b'_' | b':'))
    {
        advance_while(block, |b| {
            b.is_ascii_alphanumeric() || matches!(b, b':' | b'.' | b'_' | b'-')
        });
        let name_end = block.position();
        skip_attr_separators(block);
        if block.peek() == b'=' {
            block.advance(1);
            if scan_attr_value(block) {
                continue;
            }
        }
        block.set_position(name_end.0, name_end.1);
    }
}

fn scan_tag(block: &mut BlockReader<'_>, closing: bool) -> bool {
    block.advance(if closing { 2 } else { 1 });
    if !block.peek().is_ascii_alphabetic() {
        return false;
    }
    advance_while(block, |b| b.is_ascii_alphanumeric() || b == b'-');
    if !closing {
        scan_open_tag_attrs(block);
    }
    // Tag ends accept CR only as part of CRLF. Open-tag attributes consume
    // separators with their own rules before reaching this check.
    loop {
        match block.peek() {
            b' ' | b'\t' | b'\n' => {
                advance_while(block, |b| matches!(b, b' ' | b'\t' | b'\n'));
            }
            b'\r' => {
                block.advance(1);
                if block.peek() != b'\n' {
                    return false;
                }
                block.advance(1);
            }
            _ => break,
        }
    }
    if !closing && block.peek() == b'/' {
        block.advance(1);
    }
    if block.peek() != b'>' {
        return false;
    }
    block.advance(1);
    true
}

impl Context {
    /// Complete Goldmark rawHTMLParser entry point for the block reader used
    /// during inline parsing.
    pub fn parse_raw_html(&mut self, block: &mut BlockReader<'_>) -> Option<NodeId> {
        let (line, _) = block.peek_line();
        let line = line?;
        let bytes = line.bytes();
        let closing = if bytes.len() > 1 && bytes[1].is_ascii_alphanumeric() {
            false
        } else if bytes.len() > 2 && bytes[1] == b'/' && bytes[2].is_ascii_alphanumeric() {
            true
        } else {
            return self.parse_raw_html_delimited(block);
        };
        let saved = block.position();
        let matched = scan_tag(block, closing);
        let finish = block.position();
        block.set_position(saved.0, saved.1);
        if !matched {
            return None;
        }
        let node = self.arena.insert(NodeKind::RawHtml {
            segments: Vec::new(),
        });
        loop {
            let (line, segment) = block.peek_line();
            if line.is_none() {
                break;
            }
            let current = block.position().0;
            let start = if current == saved.0 {
                saved.1.start
            } else {
                segment.start
            };
            let stop = if current == finish.0 {
                finish.1.start
            } else {
                segment.stop
            };
            self.append_raw_html_segment(node, Segment::new(start, stop));
            if current == finish.0 {
                block.advance(stop - start);
                break;
            }
            block.advance_line();
        }
        Some(node)
    }
}
