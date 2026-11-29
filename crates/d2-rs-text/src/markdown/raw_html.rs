// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/raw_html.go and parser/html_scan.go.
use super::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    context::{Context, NodeKind},
    reader::Reader,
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

/// The reader operations html_scan.go's tag scanners use (Goldmark v2
/// text.Reader: Peek, PeekLine, Advance, Position and SetPosition).
pub trait TagReader {
    fn tag_peek(&mut self) -> u8;
    fn tag_peek_line(&mut self) -> Option<Bytes>;
    fn tag_advance(&mut self, n: isize);
    fn tag_position(&mut self) -> (isize, Segment);
    fn tag_set_position(&mut self, line: isize, pos: Segment);
}

macro_rules! implement_tag_reader {
    ($type:ty) => {
        impl TagReader for $type {
            fn tag_peek(&mut self) -> u8 {
                <$type>::peek(self)
            }
            fn tag_peek_line(&mut self) -> Option<Bytes> {
                ReaderCursor::peek_line(self).0
            }
            fn tag_advance(&mut self, n: isize) {
                ReaderCursor::advance(self, n)
            }
            fn tag_position(&mut self) -> (isize, Segment) {
                ReaderCursor::position(self)
            }
            fn tag_set_position(&mut self, line: isize, pos: Segment) {
                ReaderCursor::set_position(self, line, pos)
            }
        }
    };
}
implement_tag_reader!(Reader);
implement_tag_reader!(BlockReader<'_>);

fn is_alpha(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

fn is_attr_separator(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n')
}

fn is_attr_name_start_byte(c: u8) -> bool {
    is_alpha(c) || c == b'_' || c == b':'
}

fn is_attr_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b':' | b'.' | b'_' | b'-')
}

fn is_unquoted_attr_value_byte(c: u8) -> bool {
    c > 0x20 && c < 0xff && !matches!(c, b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
}

/// html_scan.go scanTagNameBytes.
pub fn scan_tag_name_bytes(line: &[u8], pos: usize) -> (usize, bool) {
    if pos >= line.len() || !is_alpha(line[pos]) {
        return (pos, false);
    }
    let mut end = pos + 1;
    while end < line.len() && (line[end].is_ascii_alphanumeric() || line[end] == b'-') {
        end += 1;
    }
    (end, true)
}

/// html_scan.go scanHTMLAttributesBytes.
pub fn scan_html_attributes_bytes(line: &[u8], mut pos: usize) -> (usize, bool) {
    let mut has_attr = false;
    loop {
        let mut i = pos;
        while i < line.len() && is_attr_separator(line[i]) {
            i += 1;
        }
        if i == pos || i >= line.len() || !is_attr_name_start_byte(line[i]) {
            return (pos, has_attr);
        }
        i += 1;
        while i < line.len() && is_attr_name_byte(line[i]) {
            i += 1;
        }
        let mut j = i;
        while j < line.len() && is_attr_separator(line[j]) {
            j += 1;
        }
        if j >= line.len() || line[j] != b'=' {
            (pos, has_attr) = (i, true);
            continue;
        }
        j += 1;
        while j < line.len() && is_attr_separator(line[j]) {
            j += 1;
        }
        if j >= line.len() {
            // No value follows '=': back off to the attribute name only.
            return (i, true);
        }
        let q = line[j];
        if q == b'\'' || q == b'"' {
            let mut k = j + 1;
            while k < line.len() && line[k] != q {
                k += 1;
            }
            if k >= line.len() {
                return (i, true);
            }
            (pos, has_attr) = (k + 1, true);
        } else if is_unquoted_attr_value_byte(q) {
            let mut k = j + 1;
            while k < line.len() && is_unquoted_attr_value_byte(line[k]) {
                k += 1;
            }
            (pos, has_attr) = (k, true);
        } else {
            return (i, true);
        }
    }
}

fn count_prefix(line: &Option<Bytes>, predicate: impl Fn(u8) -> bool) -> (usize, usize) {
    line.as_ref().map_or((0, 0), |line| {
        let bytes = line.bytes();
        (
            bytes.iter().take_while(|&&b| predicate(b)).count(),
            bytes.len(),
        )
    })
}

fn skip_attr_name_bytes_reader(r: &mut impl TagReader) {
    let line = r.tag_peek_line();
    let (i, _) = count_prefix(&line, is_attr_name_byte);
    if i > 0 {
        r.tag_advance(i as isize);
    }
}

fn skip_unquoted_attr_value_bytes_reader(r: &mut impl TagReader) {
    let line = r.tag_peek_line();
    let (i, _) = count_prefix(&line, is_unquoted_attr_value_byte);
    if i > 0 {
        r.tag_advance(i as isize);
    }
}

fn skip_attr_separator_bytes_reader(r: &mut impl TagReader) -> bool {
    let mut consumed = false;
    loop {
        let line = r.tag_peek_line();
        if line.is_none() {
            return consumed;
        }
        let (i, len) = count_prefix(&line, is_attr_separator);
        if i > 0 {
            r.tag_advance(i as isize);
            consumed = true;
        }
        if i < len {
            return consumed;
        }
    }
}

fn skip_to_closing_quote_bytes_reader(r: &mut impl TagReader, q: u8) -> bool {
    loop {
        let Some(line) = r.tag_peek_line() else {
            return false;
        };
        let bytes = line.bytes();
        if let Some(i) = bytes.iter().position(|&b| b == q) {
            r.tag_advance(i as isize);
            return true;
        }
        r.tag_advance(bytes.len() as isize);
    }
}

fn scan_tag_name_reader(r: &mut impl TagReader) -> bool {
    let line = r.tag_peek_line();
    let (end, ok) = match &line {
        Some(line) => scan_tag_name_bytes(&line.bytes(), 0),
        None => (0, false),
    };
    if !ok {
        return false;
    }
    r.tag_advance(end as isize);
    true
}

fn skip_attr_separators_reader(r: &mut impl TagReader) {
    loop {
        let line = r.tag_peek_line();
        if line.is_none() {
            return;
        }
        let (i, len) = count_prefix(&line, |c| matches!(c, b' ' | b'\t' | b'\n'));
        if i > 0 {
            r.tag_advance(i as isize);
        }
        if i >= len {
            continue;
        }
        if line.as_ref().expect("checked line").bytes()[i] != b'\r' {
            return;
        }
        let (saved_line, saved_pos) = r.tag_position();
        r.tag_advance(1);
        if r.tag_peek() != b'\n' {
            r.tag_set_position(saved_line, saved_pos);
            return;
        }
        r.tag_advance(1);
    }
}

fn scan_html_attributes_reader(r: &mut impl TagReader) {
    loop {
        let has_sep = skip_attr_separator_bytes_reader(r);
        if !has_sep || !is_attr_name_start_byte(r.tag_peek()) {
            return;
        }
        r.tag_advance(1);
        skip_attr_name_bytes_reader(r);
        let (name_end_line, name_end_pos) = r.tag_position();
        skip_attr_separator_bytes_reader(r);
        if r.tag_peek() != b'=' {
            r.tag_set_position(name_end_line, name_end_pos);
            continue;
        }
        r.tag_advance(1);
        skip_attr_separator_bytes_reader(r);
        let q = r.tag_peek();
        if q == b'\'' || q == b'"' {
            r.tag_advance(1);
            if !skip_to_closing_quote_bytes_reader(r, q) {
                r.tag_set_position(name_end_line, name_end_pos);
                continue;
            }
            r.tag_advance(1);
        } else if is_unquoted_attr_value_byte(q) {
            r.tag_advance(1);
            skip_unquoted_attr_value_bytes_reader(r);
        } else {
            r.tag_set_position(name_end_line, name_end_pos);
        }
    }
}

/// raw_html.go scanOpenTag.
pub fn scan_open_tag(r: &mut impl TagReader) -> bool {
    let (line, pos) = r.tag_position();
    if r.tag_peek() != b'<' {
        return false;
    }
    r.tag_advance(1);
    if !scan_tag_name_reader(r) {
        r.tag_set_position(line, pos);
        return false;
    }
    scan_html_attributes_reader(r);
    skip_attr_separators_reader(r);
    if r.tag_peek() == b'/' {
        r.tag_advance(1);
    }
    if r.tag_peek() != b'>' {
        r.tag_set_position(line, pos);
        return false;
    }
    r.tag_advance(1);
    true
}

/// raw_html.go scanCloseTag.
pub fn scan_close_tag(r: &mut impl TagReader) -> bool {
    let (line, pos) = r.tag_position();
    if r.tag_peek() != b'<' {
        return false;
    }
    r.tag_advance(1);
    if r.tag_peek() != b'/' {
        r.tag_set_position(line, pos);
        return false;
    }
    r.tag_advance(1);
    if !scan_tag_name_reader(r) {
        r.tag_set_position(line, pos);
        return false;
    }
    skip_attr_separators_reader(r);
    if r.tag_peek() != b'>' {
        r.tag_set_position(line, pos);
        return false;
    }
    r.tag_advance(1);
    true
}

fn scan_tag(r: &mut impl TagReader, closing: bool) -> bool {
    if closing {
        scan_close_tag(r)
    } else {
        scan_open_tag(r)
    }
}

/// The reader position after scanOpenTag/scanCloseTag over the complete
/// source (`text.NewReader`), or `None` when the scan fails.
pub fn scan_tag_prefix(source: &[u8], closing: bool) -> Option<usize> {
    let mut r = Reader::new(source);
    scan_tag(&mut r, closing).then(|| r.tag_position().1.start as usize)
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
