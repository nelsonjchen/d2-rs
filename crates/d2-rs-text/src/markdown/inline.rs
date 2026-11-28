// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/code_span.go and v1.8.5 ast/inline.go. MIT terms in notices.
use super::{
    bytes::Bytes,
    reader_api::ReaderCursor,
    text::{Index, Segment, SourceRanges, is_space},
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    pub segment: Segment,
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
            segment,
            ..Self::default()
        }
    }

    /// Goldmark Text.Merge; unlike the parent append helper this checks rawness,
    /// source newlines and right-hand padding, and copies right-hand break flags.
    pub fn merge(&mut self, node: &InlineNode, source: &Bytes) -> bool {
        let InlineNode::Text(other) = node else {
            return false;
        };
        if self.segment.stop != other.segment.start
            || other.segment.padding != 0
            || source.bytes()[usize::try_from(self.segment.stop - 1).unwrap()] == b'\n'
            || self.raw != other.raw
        {
            return false;
        }
        self.segment.stop = other.segment.stop;
        self.soft_line_break = other.soft_line_break;
        self.hard_line_break = other.hard_line_break;
        true
    }
}

pub fn merge_or_append_text_segment(children: &mut Vec<InlineNode>, segment: Segment) {
    if let Some(InlineNode::Text(last)) = children.last_mut()
        && last.segment.stop == segment.start
        && !last.soft_line_break
    {
        last.segment = last.segment.with_stop(segment.stop);
        return;
    }
    children.push(InlineNode::Text(Text::new(segment)));
}

pub fn merge_or_replace_text_segment(
    children: &mut Vec<InlineNode>,
    index: usize,
    segment: Segment,
) {
    assert!(index < children.len());
    if index > 0
        && let InlineNode::Text(previous) = &mut children[index - 1]
        && previous.segment.stop == segment.start
        && !previous.soft_line_break
    {
        previous.segment = previous.segment.with_stop(segment.stop);
        children.remove(index);
        return;
    }
    children[index] = InlineNode::Text(Text::new(segment));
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
