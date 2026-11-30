// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/link.go and ast/inline.go.
use super::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    closure::find_closure,
    context::{Context, NodeKind},
    link::{
        LinkValue, normalize_reference_label, parse_link_destination_range, parse_link_title_ranges,
    },
    text::{Index, Segment, SourceRanges, is_space},
};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, rc::Rc};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReferenceLink {
    pub typ: u8,
    pub value: SourceRanges,
    /// Goldmark v2 ReferenceLink.Value's first start to last stop.
    #[serde(skip)]
    pub value_span: Index,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Link {
    pub destination: Option<Bytes>,
    pub title: Option<Bytes>,
    pub reference: Option<Rc<RefCell<ReferenceLink>>>,
    pub position: isize,
    /// Goldmark v2 Destination.Index(); a reference link shares its
    /// definition's. Zero when the value is empty or owned.
    #[serde(skip)]
    pub destination_index: Index,
    /// Goldmark v2 Title.Indices().
    #[serde(skip)]
    pub title_indices: Vec<Index>,
}
impl Default for Link {
    fn default() -> Self {
        Self {
            destination: None,
            title: None,
            reference: None,
            position: -1,
            destination_index: Index::default(),
            title_indices: Vec::new(),
        }
    }
}
/// substitutions.go markdownValueSpan: the first start to the last stop.
fn ranges_span(indices: &[Index]) -> Index {
    match (indices.first(), indices.last()) {
        (Some(first), Some(last)) => Index::new(first.start, last.stop),
        _ => Index::default(),
    }
}
impl Context {
    fn process_link_label(&mut self, parent: NodeId, link: NodeId, last: NodeId) {
        self.process_delimiters(self.link_label(last).bottom);
        let mut child = self.arena.node(last).next;
        while let Some(id) = child {
            let next = self.arena.node(id).next;
            self.arena.remove_child(parent, id);
            self.arena.append_child(link, id);
            child = next;
        }
        if !self.link_label(last).is_image {
            self.mark_open_labels_with_link();
        }
    }
    fn inline_link_tail(block: &mut BlockReader<'_>) -> Option<Link> {
        block.advance(1);
        block.skip_spaces();
        let mut data = Link::default();
        if block.peek() == b')' {
            block.advance(1);
        } else {
            let Some(destination) = parse_link_destination_range(block) else {
                return None;
            };
            data.destination = Some(
                block
                    .source()
                    .slice(destination.start as usize, destination.stop as usize),
            );
            data.destination_index = destination;
            block.skip_spaces();
            if block.peek() == b')' {
                block.advance(1);
            } else {
                let Some(title) = parse_link_title_ranges(block) else {
                    return None;
                };
                data.title = Some(Bytes::new(&title.bytes(&block.source().bytes())));
                data.title_indices = title.indices().to_vec();
                block.skip_spaces();
                if block.peek() != b')' {
                    return None;
                }
                block.advance(1);
            }
        }
        Some(data)
    }

    fn reference_from_value(
        &self,
        key: &[u8],
        typ: u8,
        value: SourceRanges,
        source: &Bytes,
    ) -> Option<Link> {
        let (reference, node) = self.references.definition(key)?;
        let mut link = if let Some(node) = node {
            let NodeKind::ReferenceDefinition(definition) = &self.arena.node(node).data else {
                unreachable!("definition registry points to a definition node");
            };
            let destination_index = match &definition.destination {
                LinkValue::Source(ranges) => ranges_span(ranges.indices()),
                LinkValue::Owned(_) => Index::default(),
            };
            let title_indices = match &definition.title {
                Some(LinkValue::Source(ranges)) => ranges.indices().to_vec(),
                _ => Vec::new(),
            };
            Link {
                destination: Some(definition.destination.byte_slice(source)),
                title: definition
                    .title
                    .as_ref()
                    .map(|value| value.byte_slice(source)),
                destination_index,
                title_indices,
                ..Link::default()
            }
        } else {
            let reference = reference.borrow();
            Link {
                destination: reference.destination.clone(),
                title: reference.title.clone(),
                ..Link::default()
            }
        };
        link.reference = Some(Rc::new(RefCell::new(ReferenceLink {
            typ,
            value_span: ranges_span(value.indices()),
            value,
        })));
        Some(link)
    }

    fn reference_link_tail(
        &self,
        block: &mut BlockReader<'_>,
        label: Index,
    ) -> (Option<Link>, bool) {
        block.advance(1);
        let Some(value) = find_closure(block, b'[', b']') else {
            return (None, false);
        };
        let source = block.source();
        let bytes = source.bytes();
        let full = value.bytes(&bytes);
        let (typ, collapsed) = if full.iter().all(|&b| is_space(b)) {
            (2, Some(block.value_between(label)))
        } else {
            (1, None)
        };
        let lookup = collapsed.as_ref().map(|v| v.bytes(&bytes)).unwrap_or(full);
        if lookup.len() > 999 {
            return (None, true);
        }
        // Both full and collapsed links retain the second bracketed value.
        let key = normalize_reference_label(&lookup);
        let link = self.reference_from_value(&key, typ, value, &source);
        (link, true)
    }

    fn shortcut_link_tail(&self, block: &BlockReader<'_>, label: Index) -> Option<Link> {
        let source = block.source();
        let value = block.value_between(label);
        let bytes = source.bytes();
        let lookup = value.bytes(&bytes);
        if lookup.is_empty() || lookup.len() > 999 {
            return None;
        }
        let key = normalize_reference_label(&lookup);
        self.reference_from_value(&key, 3, value, &source)
    }

    /// Single-run labels can be parsed without allocating an opener and replaying
    /// their bytes through the full inline dispatcher (Goldmark parseSimpleLink).
    pub(super) fn parse_simple_link(
        &mut self,
        block: &mut BlockReader<'_>,
        strikethrough: bool,
    ) -> Option<NodeId> {
        let (line, segment) = block.peek_line();
        let line = line?;
        let bytes = line.bytes();
        let content_start = match &*bytes {
            [b'!', b'[', ..] => 2,
            [b'[', ..] => 1,
            _ => return None,
        };
        if content_start >= bytes.len() || bytes.len() > 512 {
            return None;
        }
        let mut i = content_start;
        let label = loop {
            let &byte = bytes.get(i)?;
            match byte {
                b'\\' if i + 1 < bytes.len() => i += 1,
                b']' => {
                    break Index::new(
                        segment.start + content_start as isize,
                        segment.start + i as isize,
                    );
                }
                b'\n' | b'[' | b'!' | b'<' | b'`' | b'*' | b'_' => return None,
                b'~' if strikethrough => return None,
                b'$' if self.reference_inline.is_some() => return None,
                _ => {}
            }
            i += 1;
        };
        let saved = block.position();
        block.advance(i as isize + 1);
        let link = match block.peek() {
            b'(' => Self::inline_link_tail(block),
            b'[' => self.reference_link_tail(block, label).0,
            _ => self.shortcut_link_tail(block, label),
        };
        let Some(mut link) = link else {
            block.set_position(saved.0, saved.1);
            return None;
        };
        link.position = segment.start;
        let output = if content_start == 2 {
            NodeKind::Image(link)
        } else {
            self.mark_open_labels_with_link();
            NodeKind::Link(link)
        };
        let node = self.arena.insert(output);
        let label = self
            .arena
            .insert(NodeKind::Text(super::inline::Text::new(Segment::new(
                label.start,
                label.stop,
            ))));
        self.arena.append_child(node, label);
        Some(node)
    }

    /// Goldmark linkParser.Parse. The inline dispatcher must restore the saved
    /// reader position on None and attach returned nodes to parent.
    pub fn parse_link(&mut self, parent: NodeId, block: &mut BlockReader<'_>) -> Option<NodeId> {
        let (line, segment) = block.peek_line();
        let byte = line.expect("link parser reached EOF").bytes()[0];
        if byte == b'!' || byte == b'[' {
            return self.parse_link_open(block);
        }
        let last = self.link_labels.pop()?;
        block.advance(1);
        let label = self.link_label(last);
        if self.link_label_span() > 998 || (!label.is_image && label.has_link_descendant) {
            self.link_label_to_text(last);
            return None;
        }
        let label_start = label.segment.stop;
        let saved = block.position();
        let inline = match block.peek() {
            b'(' => Self::inline_link_tail(block),
            b'[' => {
                let label = Index::new(label_start, saved.1.start - 1);
                let (value, has_value) = self.reference_link_tail(block, label);
                if value.is_none() && has_value {
                    self.link_label_to_text(last);
                    return None;
                }
                value
            }
            _ => None,
        };
        let data = inline.or_else(|| {
            block.set_position(saved.0, saved.1);
            self.shortcut_link_tail(block, Index::new(label_start, segment.start))
        });
        let Some(mut data) = data else {
            self.link_label_to_text(last);
            return None;
        };
        let label = self.link_label(last);
        let is_image = label.is_image;
        data.position = label.segment.start;
        let node = self.arena.insert(if is_image {
            NodeKind::Image(data)
        } else {
            NodeKind::Link(data)
        });
        self.process_link_label(parent, node, last);
        let label_parent = self.arena.node(last).parent.expect("unattached link label");
        self.arena.remove_child(label_parent, last);
        Some(node)
    }
}
