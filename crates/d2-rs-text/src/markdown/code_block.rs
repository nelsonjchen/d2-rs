// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/code_block.go and util.IndentPositionPadding.
use super::{
    arena::NodeId,
    context::{Context, NodeKind},
    paragraph::BlockState,
    reader_api::BlockCursor,
    text::{Segment, is_space},
};
pub(super) fn indent_position(
    line: &[u8],
    offset: isize,
    padding: isize,
    required: isize,
) -> Option<(isize, isize)> {
    if required == 0 {
        return Some((0, padding));
    }
    let mut width = 0;
    let mut position = 0;
    for (index, &byte) in line.iter().enumerate() {
        if (index as isize) < padding {
            width += 1;
        } else if width >= required {
            break;
        } else {
            match byte {
                b'\t' => width += 4 - (offset + width) % 4,
                b' ' => width += 1,
                _ => break,
            }
        }
        position += 1;
    }
    (width >= required).then_some((position - padding, width - required))
}

pub(super) fn code_segment(
    reader: &mut impl BlockCursor,
    segment: Segment,
    position: isize,
    padding: isize,
    indent: isize,
) -> Segment {
    let mut segment = Segment::with_padding(segment.start + position, segment.stop, padding);
    if padding != 0 {
        let offset = reader.line_offset() + indent;
        let (line, saved) = reader.position();
        reader.set_position(line, Segment::new(saved.start - 1, saved.stop));
        if offset == reader.line_offset() {
            segment.padding = 0;
            segment.start -= 1;
        }
        reader.set_position(line, saved);
    }
    segment.force_newline = true;
    segment
}
impl Context {
    pub fn open_code_block(
        &mut self,
        reader: &mut impl BlockCursor,
    ) -> (Option<NodeId>, BlockState) {
        let (line, segment) = reader.peek_line();
        let Some(line) = line else {
            return (None, BlockState::NO_CHILDREN);
        };
        let bytes = line.bytes();
        let position = indent_position(&bytes, reader.line_offset(), segment.padding, 4);
        let Some((pos, padding)) = position.filter(|_| !bytes.iter().all(|&b| is_space(b))) else {
            return (None, BlockState::NO_CHILDREN);
        };
        let segment = code_segment(reader, segment, pos, padding, 0);
        reader.advance_to_eol();
        (
            Some(self.arena.insert(NodeKind::CodeBlock {
                lines: vec![segment],
            })),
            BlockState::NO_CHILDREN,
        )
    }
    pub fn continue_code_block(
        &mut self,
        node: NodeId,
        reader: &mut impl BlockCursor,
    ) -> BlockState {
        let (line, segment) = reader.peek_line();
        // parser.parseBlocks closes every opened block when PeekLine returns
        // nil, without calling Continue. Appending `stop - 1..stop` here
        // would repeat the last source byte as an extra code line whenever
        // the source does not end with a newline.
        let Some(line) = line else {
            return BlockState::CLOSE;
        };
        let line = line.bytes();
        let bytes: &[u8] = &line;
        let segment = match indent_position(bytes, reader.line_offset(), segment.padding, 4) {
            Some((position, padding)) => code_segment(reader, segment, position, padding, 0),
            None if bytes.iter().all(|&byte| is_space(byte)) => {
                Segment::new(segment.stop - 1, segment.stop)
            }
            None => return BlockState::CLOSE,
        };
        reader.advance_to_eol();
        let NodeKind::CodeBlock { lines } = &mut self.arena.node_mut(node).data else {
            panic!("not a code block")
        };
        lines.push(segment);
        BlockState::CONTINUE_NO_CHILDREN
    }
    pub fn close_code_block(&mut self, node: NodeId, reader: &impl BlockCursor) {
        let source = reader.source();
        let NodeKind::CodeBlock { lines } = &mut self.arena.node_mut(node).data else {
            panic!("not a code block")
        };
        while lines.last().is_some_and(|line| {
            line.value_shared(&source)
                .bytes()
                .iter()
                .all(|&b| is_space(b))
        }) {
            lines.pop();
        }
    }
}
