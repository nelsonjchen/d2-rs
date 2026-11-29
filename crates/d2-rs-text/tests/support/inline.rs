// SPDX-License-Identifier: MPL-2.0
use d2_rs_text::markdown::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    context::{Context, NodeKind},
    dispatcher::InlineOptions,
    inline::Text,
    reference::Reference,
    text::{Index, Segment},
};
use serde_json::{Value, json};
use std::{cell::RefCell, rc::Rc};
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
/// OracleValue of a v2 ast.Text single-line value: a source index, or an
/// owned string (nil when empty).
pub(super) fn text_value(t: &Text, source: &[u8]) -> Value {
    let bytes = t.bytes(source);
    if t.index().is_none() && bytes.is_empty() {
        return Value::Null;
    }
    let decoded = if t.raw {
        bytes.to_vec()
    } else {
        t.decoded(source).into_owned()
    };
    json!({
        "indices": [t.index().unwrap_or_default()],
        "raw_hex": hex(bytes),
        "decoded_hex": hex(&decoded),
        "owned": t.index().is_none(),
    })
}

/// OracleValue of a v2 RawHTML multiline value over source indices.
pub(super) fn raw_html_value(segments: &[Segment], source: &[u8]) -> Value {
    let indices = segments
        .iter()
        .map(|segment| Index::new(segment.start, segment.stop))
        .collect::<Vec<_>>();
    let raw = indices
        .iter()
        .flat_map(|index| index.bytes(source).to_vec())
        .collect::<Vec<_>>();
    json!({"indices": indices, "raw_hex": hex(&raw), "decoded_hex": hex(&raw), "owned": false})
}

/// The bytes of v2 text.NewLinesFromSegments: each line's padding as
/// spaces, then its source bytes.
pub(super) fn lines_value(segments: &[Segment], source: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for segment in segments {
        bytes.extend(std::iter::repeat_n(b' ', segment.padding.max(0) as usize));
        bytes.extend_from_slice(&source[segment.start as usize..segment.stop as usize]);
    }
    bytes
}

pub(super) fn tree(c: &Context, id: NodeId, source: &Bytes) -> Value {
    let n = c.arena.node(id);
    let mut children = Vec::new();
    let mut child = n.first;
    while let Some(id) = child {
        children.push(tree(c, id, source));
        child = c.arena.node(id).next;
    }
    let mut data = json!({"children":children,"count":n.child_count,"pos":c.node_position(id)});
    let kind = match &n.data {
        NodeKind::Container => "root",
        // oracleRootTree over v2 OracleTree's Paragraph fields.
        NodeKind::Paragraph(p) => {
            data["lines"] = json!(p.lines);
            data["blank"] = json!(p.blank_previous_lines);
            "root"
        }
        NodeKind::CodeSpan { .. } => "CodeSpan",
        NodeKind::Text(t) => {
            data["value"] = text_value(t, &source.bytes());
            data["soft"] = json!(t.soft_line_break);
            data["hard"] = json!(t.hard_line_break);
            "Text"
        }
        NodeKind::Emphasis { .. } => "Emphasis",
        NodeKind::Strikethrough { .. } => "Strikethrough",
        NodeKind::Link(v) | NodeKind::Image(v) => {
            data["destination"] = json!(v.destination.as_ref().map(|v| hex(&v.bytes())));
            data["title"] = json!(v.title.as_ref().map(|v| hex(&v.bytes())));
            data["reference"] = json!(v.reference.as_ref().map(|v| {
                let v = v.borrow();
                json!({"type":v.typ,"value":hex(&v.value)})
            }));
            if matches!(n.data, NodeKind::Link(_)) {
                "Link"
            } else {
                "Image"
            }
        }
        NodeKind::AutoLink(v) => {
            data["type"] = json!(v.typ);
            data["label"] = json!(hex(&c.autolink_label(id, source).bytes()));
            data["url"] = json!(hex(&c.autolink_url(id, source).bytes()));
            "AutoLink"
        }
        NodeKind::RawHtml { segments } => {
            data["value"] = raw_html_value(segments, &source.bytes());
            "RawHTML"
        }
        _ => panic!("uncleaned node"),
    };
    data["kind"] = json!(kind);
    data
}
pub fn evaluate(source: &[u8], segments: &[Segment], kind: &str) -> Value {
    let mut c = Context::default();
    for label in ["x", "a", "strasse"] {
        c.references.add(Rc::new(RefCell::new(Reference {
            label: Some(Bytes::new(label.as_bytes())),
            destination: Some(Bytes::new(b"destination")),
            title: Some(Bytes::new(b"title")),
        })));
    }
    let root = c.arena.insert(if kind == "inlineraw" {
        NodeKind::Container
    } else {
        NodeKind::Paragraph(d2_rs_text::markdown::paragraph::Paragraph {
            lines: segments.to_vec(),
            blank_previous_lines: false,
        })
    });
    let mut r = BlockReader::new(source, None);
    c.parse_inline_block(
        root,
        &mut r,
        segments,
        kind == "inlineraw",
        InlineOptions {
            escaped_space: kind == "inlineescaped",
            strikethrough: kind == "inlinestrike",
        },
    );
    let (line, pos) = r.position();
    let mut root_tree = tree(&c, root, &r.source());
    if kind == "inlineraw" {
        // The hook's raw root is an indented CodeBlock over the segments.
        root_tree["lines"] = json!(segments);
        root_tree["value"] = json!(hex(&lines_value(segments, source)));
    }
    json!({"tree":root_tree,"line":line,"position":pos,"source":hex(&r.source().bytes())})
}
