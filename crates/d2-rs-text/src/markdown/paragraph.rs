// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/paragraph.go, parser/link_ref.go and ast/block.go.
use super::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    context::{Context, NodeKind},
    link::{LinkValue, parse_link_reference_ranges},
    reader_api::ReaderCursor,
    reference::Reference,
    text::{Segment, SourceRanges, is_space},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, rc::Rc};
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Paragraph {
    pub lines: Vec<Segment>,
    pub blank_previous_lines: bool,
}
/// The upstream BlockParser state bits returned by this parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockState(pub u8);
impl BlockState {
    pub const NO_CHILDREN: Self = Self(16);
    pub const CONTINUE_NO_CHILDREN: Self = Self(18);
    pub const CLOSE: Self = Self(4);
}
impl Context {
    pub fn open_paragraph(
        &mut self,
        reader: &mut impl ReaderCursor,
    ) -> (Option<NodeId>, BlockState) {
        let (line, segment) = reader.peek_line();
        if line.is_none_or(|v| v.bytes().iter().all(|&b| is_space(b))) {
            return (None, BlockState::NO_CHILDREN);
        }
        let node = self.arena.insert(NodeKind::Paragraph(Paragraph {
            lines: vec![segment.trim_left_space(&reader.source().bytes())],
            blank_previous_lines: false,
        }));
        // Goldmark's one-segment AppendSource storage has no slice for Pos.
        self.set_node_position(node, -1);
        reader.advance_to_eol();
        (Some(node), BlockState::NO_CHILDREN)
    }
    pub fn continue_paragraph(
        &mut self,
        node: NodeId,
        reader: &mut impl ReaderCursor,
    ) -> BlockState {
        let (line, segment) = reader.peek_line();
        if line.is_none_or(|v| v.bytes().iter().all(|&b| is_space(b))) {
            return BlockState::CLOSE;
        }
        let entry = self.arena.node_mut(node);
        let NodeKind::Paragraph(paragraph) = &mut entry.data else {
            panic!("not a paragraph")
        };
        paragraph
            .lines
            .push(segment.trim_left_space(&reader.source().bytes()));
        entry.position = None;
        reader.advance_to_eol();
        BlockState::CONTINUE_NO_CHILDREN
    }
    pub fn close_paragraph(&mut self, node: NodeId, reader: &impl ReaderCursor) {
        let source = reader.source();
        let NodeKind::Paragraph(paragraph) = &mut self.arena.node_mut(node).data else {
            panic!("not a paragraph")
        };
        if let Some(last) = paragraph.lines.last_mut() {
            *last = last.trim_right_space(&source.bytes());
        }
        if paragraph.lines.is_empty() {
            let parent = self
                .arena
                .node(node)
                .parent
                .expect("unattached empty paragraph");
            self.arena.remove_child(parent, node);
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReferenceDefinition {
    pub label: LinkValue,
    pub destination: LinkValue,
    pub title: Option<LinkValue>,
    pub blank_previous_lines: bool,
}

impl Context {
    /// Extract leading definitions and register their original lookup values.
    pub fn transform_paragraph_references(&mut self, node: NodeId, source: &Bytes) {
        let NodeKind::Paragraph(paragraph) = &mut self.arena.node_mut(node).data else {
            panic!("not a paragraph");
        };
        let mut lines = std::mem::take(&mut paragraph.lines);
        let blank = paragraph.blank_previous_lines;
        let mut block = BlockReader::with_source(source.clone(), Some(&lines));
        let mut removes = Vec::new();
        loop {
            let (definition, start, end) = parse_link_reference_ranges(&mut block);
            let Some(definition) = definition else {
                break;
            };
            let start = start as usize;
            let label = LinkValue::Source(definition.label);
            let destination = LinkValue::Source(SourceRanges::from_index(definition.destination));
            let title = definition.title.map(LinkValue::Source);
            let reference = Rc::new(RefCell::new(Reference {
                label: Some(label.byte_slice(source)),
                destination: Some(destination.byte_slice(source)),
                title: title.as_ref().map(|value| value.byte_slice(source)),
            }));
            let ref_node = self.arena.insert(NodeKind::ReferenceDefinition(Box::new(
                ReferenceDefinition {
                    label,
                    destination,
                    title,
                    blank_previous_lines: start == 0 && blank,
                },
            )));
            self.references.add_definition(reference, Some(ref_node));
            self.set_node_position(ref_node, lines[start].start);
            let parent = self.arena.node(node).parent.expect("unattached paragraph");
            self.arena.insert_before(parent, Some(node), ref_node);
            removes.push((start, (end as usize).max(start + 1)));
        }
        // Goldmark compacts the backing slice in place. When the paragraph is
        // removed, its source still has its original length.
        let mut remaining = lines.len();
        let mut offset = 0;
        for (start, end) in removes {
            if remaining == 0 {
                break;
            }
            lines.copy_within(end - offset..remaining, start - offset);
            remaining -= end - start;
            offset = end;
        }
        if remaining == 0 {
            let parent = self.arena.node(node).parent.expect("unattached paragraph");
            self.arena.remove_child(parent, node);
        } else {
            lines.truncate(remaining);
        }
        let entry = self.arena.node_mut(node);
        let NodeKind::Paragraph(paragraph) = &mut entry.data else {
            unreachable!()
        };
        paragraph.lines = lines;
        if remaining > 0 {
            entry.position = None;
        }
    }
}
