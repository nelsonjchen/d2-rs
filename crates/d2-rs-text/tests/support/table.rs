// SPDX-License-Identifier: MPL-2.0
use d2_rs_text::markdown::{
    arena::NodeId,
    bytes::Bytes,
    context::{Context, NodeKind},
    paragraph::Paragraph,
    text::Segment,
};
use serde_json::{Value, json};
fn snapshot(c: &Context, id: NodeId, source: &Bytes) -> Value {
    let node = c.arena.node(id);
    let kind = match &node.data {
        NodeKind::Document => "Document",
        NodeKind::Table { .. } => "Table",
        NodeKind::TableHeader { .. } => "TableHeader",
        NodeKind::TableRow { .. } => "TableRow",
        NodeKind::TableCell { .. } => "TableCell",
        NodeKind::Paragraph(_) => {
            let mut data = super::inline_support::tree(c, id, source);
            data["kind"] = json!("Paragraph");
            return data;
        }
        _ => return super::inline_support::tree(c, id, source),
    };
    let mut children = Vec::new();
    let mut child = node.first;
    while let Some(id) = child {
        children.push(snapshot(c, id, source));
        child = c.arena.node(id).next;
    }
    let mut result =
        json!({"kind":kind,"pos":c.node_position(id),"count":node.child_count,"children":children});
    if let NodeKind::TableCell { alignment, lines } = &node.data {
        result["alignment"] = json!(alignment);
        result["lines"] = json!(lines);
    }
    result
}
pub fn evaluate(source: &[u8], segments: &[Segment], inline: bool) -> Value {
    let source = Bytes::new(source);
    let mut c = Context::default();
    let root = c.arena.insert(NodeKind::Document);
    let p = c.arena.insert(NodeKind::Paragraph(Paragraph {
        lines: segments.to_vec(),
        blank_previous_lines: false,
    }));
    c.arena.append_child(root, p);
    c.transform_paragraph_table(p, &source);
    if inline {
        fn parse(c: &mut Context, id: NodeId, source: &Bytes) {
            if let NodeKind::TableCell { lines, .. } = &c.arena.node(id).data {
                let lines = lines.clone();
                let mut reader = d2_rs_text::markdown::block_reader::BlockReader::new(
                    &source.bytes(),
                    Some(&lines),
                );
                c.parse_inline_block(id, &mut reader, &lines, false, Default::default());
            }
            let mut child = c.arena.node(id).first;
            while let Some(n) = child {
                parse(c, n, source);
                child = c.arena.node(n).next;
            }
        }
        parse(&mut c, root, &source);
        c.transform_table_escaped_pipes(&source.bytes());
    }
    let escaped=c.escaped_pipe_cells.as_ref().map(|entries|entries.iter().map(|e|json!({"cell":snapshot(&c,e.cell,&source),"positions":e.positions,"transformed":e.transformed})).collect::<Vec<_>>()).unwrap_or_default();
    json!({"tree":snapshot(&c,root,&source),"paragraph":snapshot(&c,p,&source),"attached":c.arena.node(p).parent.is_some(),"escaped":escaped,"source":super::hex(&source.bytes())})
}
