// SPDX-License-Identifier: MPL-2.0
use d2_rs_text::markdown::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    context::{Context, NodeKind},
    dispatcher::InlineOptions,
    inline::Text,
    link::LinkValue,
    reference::Reference,
    text::{Index, Segment, SourceRanges},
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
        bytes.extend_from_slice(&segment.value(source));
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
        NodeKind::TableBody => "TableBody",
        NodeKind::TableRow { .. } => "TableRow",
        NodeKind::TableCell { .. } => "TableCell",
        // oracleRootTree over v2 OracleTree's Paragraph fields.
        NodeKind::Paragraph(p) => {
            data["lines"] = json!(p.lines);
            data["blank"] = json!(p.blank_previous_lines);
            "root"
        }
        NodeKind::CodeSpan { value } => {
            let bytes = source.bytes();
            let owned = matches!(value, d2_rs_text::markdown::inline::CodeSpanValue::Owned(_));
            data["value"] = json!({"indices":(!owned).then(|| value.indices()),"raw_hex":hex(&value.bytes(&bytes)),"decoded_hex":hex(&value.normalized(&bytes)),"owned":owned});
            "CodeSpan"
        }
        NodeKind::Text(t) => {
            data["value"] = text_value(t, &source.bytes());
            data["soft"] = json!(t.soft_line_break);
            data["hard"] = json!(t.hard_line_break);
            "Text"
        }
        NodeKind::Delimiter(delimiter) => {
            data["value"] = json!(super::observed_ranges(
                &SourceRanges::from_index(delimiter.value.index),
                &source.bytes()
            ));
            data["length"] = json!(delimiter.value.length);
            data["char"] = json!(delimiter.value.char);
            "Delimiter"
        }
        NodeKind::LinkLabel(label) => {
            data["value"] = json!(super::observed_ranges(
                &SourceRanges::from_index(label.segment.index()),
                &source.bytes()
            ));
            data["image"] = json!(label.is_image);
            data["has_link_descendant"] = json!(label.has_link_descendant);
            "LinkLabelState"
        }
        NodeKind::Emphasis { level: 2, .. } => "Strong",
        NodeKind::Emphasis { .. } => "Emphasis",
        NodeKind::Strikethrough { .. } => "Strikethrough",
        NodeKind::Link(v) | NodeKind::Image(v) => {
            let bytes = source.bytes();
            let project = |value: Option<&Bytes>, indices: &[Index], single| {
                if !indices.is_empty() {
                    super::observed_ranges(
                        &if let [index] = indices {
                            SourceRanges::from_index(*index)
                        } else {
                            SourceRanges::Multiple(indices.to_vec())
                        },
                        &bytes,
                    )
                } else {
                    value.filter(|v| !v.is_empty()).and_then(|value| {
                        super::observed_link_value(&LinkValue::Owned(value.clone()), &bytes, single)
                    })
                }
            };
            let destination =
                (v.destination_index != Index::default()).then_some(v.destination_index);
            data["destination"] = json!(project(
                v.destination.as_ref(),
                destination.as_slice(),
                true
            ));
            data["title"] = json!(project(v.title.as_ref(), &v.title_indices, false));
            data["reference"] = json!(v.reference.as_ref().map(|v| {
                let v = v.borrow();
                json!({"type":v.typ,"value":super::observed_ranges(&v.value,&bytes)})
            }));
            if matches!(n.data, NodeKind::Link(_)) {
                "Link"
            } else {
                "Image"
            }
        }
        NodeKind::AutoLink(v) => {
            let NodeKind::Text(label) = &c.arena.node(v.value).data else {
                unreachable!()
            };
            let index = label.index().unwrap();
            let bytes = source.bytes();
            let project = |index: Index| {
                let value = hex(index.bytes(&bytes));
                json!({"indices":[index],"raw_hex":value,"decoded_hex":value,"owned":false})
            };
            data["label"] = project(index);
            data["text"] = project(Index::new(index.start - 1, index.stop + 1));
            data["url"] = if v.typ == 1 {
                let value = hex(&[b"mailto:", index.bytes(&bytes)].concat());
                json!({"indices":[Index::default()],"raw_hex":value,"decoded_hex":value,"owned":true})
            } else {
                project(index)
            };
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
