// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/link.go linkLabelState and opener stack.
use super::{
    arena::NodeId,
    context::{Context, NodeKind},
    inline::Text,
    text::Segment,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LinkLabelState {
    pub segment: Segment,
    pub is_image: bool,
    pub bottom: Option<NodeId>,
    pub has_link_descendant: bool,
}

impl Context {
    pub fn link_label(&self, id: NodeId) -> &LinkLabelState {
        let NodeKind::LinkLabel(state) = &self.arena.node(id).data else {
            panic!("not a link label")
        };
        state
    }

    pub fn link_label_span(&self) -> isize {
        self.link_labels.last().map_or(0, |&id| {
            let segment = self.link_label(id).segment;
            segment.stop - segment.start
        })
    }

    pub(super) fn mark_open_labels_with_link(&mut self) {
        for &id in &self.link_labels {
            let NodeKind::LinkLabel(state) = &mut self.arena.node_mut(id).data else {
                unreachable!("opener stack only contains link labels");
            };
            state.has_link_descendant = true;
        }
    }

    /// Opening branches of Goldmark linkParser.Parse. The caller attaches the node.
    pub fn parse_link_open(
        &mut self,
        reader: &mut impl super::reader_api::ReaderCursor,
    ) -> Option<NodeId> {
        let (line, segment) = reader.peek_line();
        let line = line?;
        let bytes = line.bytes();
        let (length, is_image) = match &*bytes {
            [b'!', b'[', ..] => (2, true),
            [b'[', ..] => (1, false),
            _ => return None,
        };
        let id = self.arena.insert(NodeKind::LinkLabel(LinkLabelState {
            segment: Segment::new(segment.start, segment.start + length),
            is_image,
            bottom: self.last_delimiter,
            has_link_descendant: false,
        }));
        self.link_labels.push(id);
        reader.advance(length);
        Some(id)
    }

    pub(super) fn link_label_to_text(&mut self, id: NodeId) {
        let segment = self.link_label(id).segment;
        let parent = self.arena.node(id).parent.expect("unattached link label");
        let text = self.arena.insert(NodeKind::Text(Text::new(segment)));
        self.arena.replace_child_in_place(parent, id, text);
    }

    /// Goldmark converts unmatched openers to their embedded text in place.
    pub fn close_link_block(&mut self) {
        for i in 0..self.link_labels.len() {
            self.link_label_to_text(self.link_labels[i]);
        }
        self.link_labels.clear();
    }
}
