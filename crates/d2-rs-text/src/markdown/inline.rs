// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/code_span.go and ast/inline.go. MIT terms in notices.
use super::{
    reader_api::ReaderCursor,
    text::{Index, Segment, SourceRanges, is_space},
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    // AST text holds only source offsets. Keep the segment field for callers
    // that slice the source of fenced code info strings.
    pub segment: Segment,
    #[serde(default, skip_serializing_if = "<[u8]>::is_empty")]
    owned: Box<[u8]>,
    pub raw: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub soft_line_break: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hard_line_break: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Text {
    pub fn new(segment: Segment) -> Self {
        Self {
            segment: Segment::new(segment.start, segment.stop),
            ..Self::default()
        }
    }

    pub fn from_owned(bytes: Box<[u8]>) -> Self {
        Self {
            owned: bytes,
            ..Self::default()
        }
    }

    pub fn index(&self) -> Option<Index> {
        let index = self.segment.index();
        (index != Index::default()).then_some(index)
    }

    pub fn bytes<'a>(&'a self, source: &'a [u8]) -> &'a [u8] {
        match self.index() {
            Some(index) => index.bytes(source),
            None => &self.owned,
        }
    }

    pub fn decoded<'a>(&'a self, source: &'a [u8]) -> Cow<'a, [u8]> {
        super::html::decode_inline_value(self.bytes(source))
    }

    pub(super) fn append_contiguous(&mut self, segment: Segment) -> bool {
        if !self.soft_line_break
            && self
                .index()
                .is_some_and(|index| index.stop == segment.start)
        {
            self.segment = Segment::new(self.segment.start, segment.stop);
            return true;
        }
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum InlineNode {
    Text(Text),
    CodeSpan { value: CodeSpanValue },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeSpanValue {
    Source(SourceRanges),
    Owned(Vec<u8>),
}

impl CodeSpanValue {
    pub fn indices(&self) -> &[Index] {
        match self {
            Self::Source(ranges) => ranges.indices(),
            Self::Owned(_) => &[],
        }
    }

    pub fn bytes<'a>(&'a self, source: &'a [u8]) -> Cow<'a, [u8]> {
        match self {
            Self::Source(ranges) => ranges.bytes(source),
            Self::Owned(bytes) => Cow::Borrowed(bytes),
        }
    }

    pub fn normalized<'a>(&'a self, source: &'a [u8]) -> Cow<'a, [u8]> {
        if let Self::Owned(bytes) = self {
            return Cow::Borrowed(bytes);
        }
        let mut value = self.bytes(source);
        let bytes = value.as_ref();
        if bytes.len() >= 2
            && matches!(bytes[0], b' ' | b'\n')
            && matches!(bytes[bytes.len() - 1], b' ' | b'\n')
            && bytes.iter().any(|&byte| !is_space(byte))
        {
            match &mut value {
                Cow::Borrowed(bytes) => *bytes = &bytes[1..bytes.len() - 1],
                Cow::Owned(bytes) => {
                    bytes.pop();
                    bytes.remove(0);
                }
            }
        }
        if value.contains(&b'\n') {
            for byte in value.to_mut() {
                if *byte == b'\n' {
                    *byte = b' ';
                }
            }
        }
        value
    }
}

/// Parse at the code-span trigger. An unclosed opener becomes ordinary text.
pub fn parse_code_span(block: &mut impl ReaderCursor) -> InlineNode {
    let (line, start) = block.peek_line();
    let opener = line.map_or(0, |line| {
        line.bytes().iter().take_while(|&&b| b == b'`').count()
    });
    block.advance(opener as isize);
    let saved = block.position();
    let mut first_line = true;
    let mut ranges = SourceRanges::default();
    loop {
        let (line, segment) = block.peek_line();
        let Some(line) = line else {
            block.set_position(saved.0, saved.1);
            return InlineNode::Text(Text::new(Segment::new(
                start.start,
                start.start + opener as isize,
            )));
        };
        let line = line.bytes();
        let mut i = 0;
        while i < line.len() {
            if line[i] == b'`' {
                let run_start = i;
                while i < line.len() && line[i] == b'`' {
                    i += 1;
                }
                if i - run_start == opener {
                    block.advance(i as isize);
                    let index = Index::new(segment.start, segment.start + run_start as isize);
                    if first_line {
                        ranges = SourceRanges::Single(index);
                    } else if !index.is_empty() {
                        ranges.push(index);
                    }
                    return InlineNode::CodeSpan {
                        value: CodeSpanValue::Source(ranges),
                    };
                }
            }
            i += 1;
        }
        ranges.push(segment.index());
        block.advance_line();
        first_line = false;
    }
}

impl super::context::Context {
    pub fn parse_code_span(&mut self, block: &mut impl ReaderCursor) -> super::arena::NodeId {
        use super::context::NodeKind;
        let node = match parse_code_span(block) {
            InlineNode::Text(text) => NodeKind::Text(text),
            InlineNode::CodeSpan { value } => NodeKind::CodeSpan { value },
        };
        self.arena.insert(node)
    }
}
