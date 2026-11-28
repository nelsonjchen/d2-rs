// SPDX-License-Identifier: MPL-2.0
use d2_rs_text::markdown::{
    arena::NodeId,
    block_reader::BlockReader,
    bytes::Bytes,
    context::{Context, NodeKind},
    dispatcher::InlineOptions,
    link::{LinkValue, normalize_reference_label},
    paragraph::Paragraph,
    reader::Reader,
    text::Segment,
};
use serde_json::{Value, json};
fn hex(v: &[u8]) -> String {
    v.iter().map(|b| format!("{b:02x}")).collect()
}
fn tree(c: &Context, id: NodeId, source: &Bytes) -> Value {
    let n = c.arena.node(id);
    if !matches!(
        n.data,
        NodeKind::Document | NodeKind::Paragraph(_) | NodeKind::ReferenceDefinition(_)
    ) {
        return super::inline_support::tree(c, id, source);
    }
    let mut children = Vec::new();
    let mut current = n.first;
    while let Some(id) = current {
        children.push(tree(c, id, source));
        current = c.arena.node(id).next;
    }
    let mut data = json!({"children":children,"count":n.child_count,"pos":c.node_position(id)});
    match &n.data {
        NodeKind::Document => data["kind"] = json!("root"),
        NodeKind::Paragraph(p) => {
            data["kind"] = json!("Paragraph");
            data["lines"] = json!(p.lines);
            data["blank"] = json!(p.blank_previous_lines);
        }
        NodeKind::ReferenceDefinition(p) => {
            let source = source.bytes();
            data["kind"] = json!("LinkReferenceDefinition");
            data["blank"] = json!(p.blank_previous_lines);
            data["label"] = json!(super::observed_link_value(&p.label, &source, false));
            data["destination"] = json!(super::observed_link_value(&p.destination, &source, true));
            data["title"] = json!(
                p.title
                    .as_ref()
                    .and_then(|v| super::observed_link_value(v, &source, false))
            );
            data["reference"] = Value::Null;
        }
        _ => unreachable!(),
    }
    data
}
fn transform(source: &Bytes, segments: &[Segment]) -> (Context, NodeId, NodeId) {
    let mut c = Context::default();
    let root = c.arena.insert(NodeKind::Document);
    let paragraph = c.arena.insert(NodeKind::Paragraph(Paragraph {
        lines: segments.to_vec(),
        blank_previous_lines: true,
    }));
    c.arena.append_child(root, paragraph);
    c.transform_paragraph_references(paragraph, source);
    (c, root, paragraph)
}

pub fn extract(source: &[u8], segments: &[Segment]) -> Value {
    let source = Bytes::new(source);
    let (c, root, paragraph) = transform(&source, segments);
    let source = source.bytes();
    let mut references = Vec::new();
    let mut current = c.arena.node(root).first;
    while let Some(id) = current {
        if let NodeKind::ReferenceDefinition(p) = &c.arena.node(id).data {
            references.push(json!({
                "label": super::observed_link_value(&p.label, &source, false),
                "destination": super::observed_link_value(&p.destination, &source, true),
                "title": p.title.as_ref().and_then(|v| super::observed_link_value(v, &source, false)),
                "pos": c.node_position(id),
                "blank": p.blank_previous_lines,
            }));
        }
        current = c.arena.node(id).next;
    }
    let node = c.arena.node(paragraph);
    let NodeKind::Paragraph(p) = &node.data else {
        unreachable!();
    };
    json!({"references":references,"remaining":p.lines,"removed":node.parent.is_none(),"source":hex(&source)})
}

pub fn evaluate(source: &[u8], segments: &[Segment], mutate: bool) -> Value {
    let source = Bytes::new(source);
    let (mut c, root, paragraph) = transform(&source, segments);
    let mut keys = vec![
        b"x".to_vec(),
        b"a".to_vec(),
        b"renamed".to_vec(),
        b"strasse".to_vec(),
    ];
    let mut current = c.arena.node(root).first;
    while let Some(id) = current {
        if let NodeKind::ReferenceDefinition(p) = &c.arena.node(id).data {
            keys.push(normalize_reference_label(
                &p.label.byte_slice(&source).bytes(),
            ));
        }
        current = c.arena.node(id).next;
    }
    let snap = |c: &Context| {
        let lookups:Vec<_>=keys.iter().map(|key|c.references.get(key).map(|v|{
            let v=v.borrow();json!({"label":v.label.as_ref().map(|v|hex(&v.bytes())),"destination":v.destination.as_ref().map(|v|hex(&v.bytes())),"title":v.title.as_ref().map(|v|hex(&v.bytes())).unwrap_or_default()})
        })).collect();
        json!({"tree":tree(c,root,&source),"lookups":lookups,"source":hex(&source.bytes())})
    };
    let mut stages = vec![snap(&c)];
    if mutate {
        let mut current = c.arena.node(root).first;
        while let Some(id) = current {
            if let NodeKind::ReferenceDefinition(p) = &mut c.arena.node_mut(id).data {
                p.label = LinkValue::Owned(Bytes::new(b"renamed"));
                p.destination = LinkValue::Owned(Bytes::new(b"changed"));
                p.title = None;
                break;
            }
            current = c.arena.node(id).next;
        }
    }
    stages.push(snap(&c));
    if c.arena.node(paragraph).parent.is_some() {
        let reader = Reader::with_source(source.clone());
        c.close_paragraph(paragraph, &reader);
        let NodeKind::Paragraph(p) = &c.arena.node(paragraph).data else {
            unreachable!()
        };
        let lines = p.lines.clone();
        let mut block = BlockReader::with_source(source.clone(), None);
        c.parse_inline_block(
            paragraph,
            &mut block,
            &lines,
            false,
            InlineOptions::default(),
        );
    }
    stages.push(snap(&c));
    json!(stages)
}
