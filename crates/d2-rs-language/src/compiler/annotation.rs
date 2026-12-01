// SPDX-License-Identifier: MPL-2.0
//! Annotation compilation from pinned d2compiler/annotation.go.
//!
//! A class or glob applies its mark onto every shape it reaches. The group's
//! name is what later joins those lassos into one loop. The object's own
//! fields overlay the inherited mark and clear the group when they set a
//! different shape.

use super::{
    Compiler,
    graph::{ClassApplication, class_applications_at_root},
};
use d2_rs_core::{
    GraphAnnotation,
    ast::{self, keywords::ANNOTATION_POSITIONS, keywords::ANNOTATION_SHAPES},
    ir::{self, NodeId as IrNodeId, go_lowercase},
};

pub(super) struct CompiledAnnotation {
    pub annotation: GraphAnnotation,
    pub shape_field: Option<IrNodeId>,
    pub position_field: Option<IrNodeId>,
}

/// Compiles the annotation on `map`, overlaying classes in application order
/// and then the map's own fields. `edge` selects the connection class namespace.
pub(super) fn compile_annotation(
    compiler: &Compiler,
    map: IrNodeId,
    edge: bool,
) -> Option<CompiledAnnotation> {
    let holder = map;
    let Some(map) = compiler.arena.map(holder) else {
        return None;
    };
    let root = compiler
        .graph_class_root
        .unwrap_or_else(|| compiler.arena.root_map(map));
    let mut compiled = CompiledAnnotation {
        annotation: GraphAnnotation::default(),
        shape_field: None,
        position_field: None,
    };
    let mut saw = false;
    for event in class_applications_at_root(compiler, holder, root, edge, &mut |_| true) {
        let ClassApplication::Map {
            map: class, name, ..
        } = event
        else {
            continue;
        };
        if compiler.graph_field(class, &["annotation"]).is_none() {
            continue;
        }
        saw = true;
        let group = format!("class {}", String::from_utf8_lossy(&name));
        overlay(compiler, class, &group, &mut compiled);
    }
    if compiler.graph_field(map, &["annotation"]).is_some() {
        saw = true;
        let group = glob_group(compiler, map);
        overlay(compiler, map, &group, &mut compiled);
    }
    saw.then_some(compiled)
}

fn overlay(
    compiler: &Compiler,
    map: IrNodeId,
    lasso_group: &str,
    compiled: &mut CompiledAnnotation,
) {
    let Some(field) = compiler.graph_field(map, &["annotation"]) else {
        return;
    };
    if let Some(primary) = compiler.arena.primary(field) {
        match compiler.arena.node(primary) {
            ir::Node::Scalar(scalar) if scalar.value.null.is_some() => {
                compiled.annotation.label = None;
            }
            ir::Node::Scalar(scalar) => {
                let text = scalar.value.scalar_string();
                if text.is_empty() {
                    compiled.annotation.label = None;
                } else {
                    compiled.annotation.label = Some(text);
                }
            }
            _ => {}
        }
    }
    if let Some(shape) = compiler.graph_field(map, &["annotation", "shape"]) {
        match annotation_scalar(compiler, shape) {
            ScalarUpdate::Clear => {
                compiled.annotation.shape = None;
                compiled.annotation.group.clear();
                compiled.shape_field = None;
            }
            ScalarUpdate::Set(value) => {
                compiled.shape_field = Some(shape);
                if ANNOTATION_SHAPES.contains(&value.as_str()) {
                    compiled.annotation.group = if value == "lasso" {
                        lasso_group.to_owned()
                    } else {
                        String::new()
                    };
                    compiled.annotation.shape = Some(value);
                }
            }
            ScalarUpdate::Absent => {}
        }
    }
    if let Some(near) = compiler.graph_field(map, &["annotation", "near"]) {
        match annotation_scalar(compiler, near) {
            ScalarUpdate::Clear => {
                compiled.annotation.position = None;
                compiled.position_field = None;
            }
            ScalarUpdate::Set(value) => {
                compiled.position_field = Some(near);
                if ANNOTATION_POSITIONS.contains(&value.as_str()) {
                    compiled.annotation.position = Some(value);
                }
            }
            ScalarUpdate::Absent => {}
        }
    }
    for (key, slot) in [
        ("stroke", &mut compiled.annotation.stroke),
        ("font-color", &mut compiled.annotation.font_color),
    ] {
        let Some(style) = compiler.graph_field(map, &["annotation", "style", key]) else {
            continue;
        };
        let Some(primary) = compiler.arena.primary(style) else {
            continue;
        };
        let ir::Node::Scalar(scalar) = compiler.arena.node(primary) else {
            continue;
        };
        if scalar.value.null.is_some() {
            *slot = None;
        } else {
            let value = scalar.value.scalar_string();
            *slot = (!value.is_empty()).then_some(value);
        }
    }
}

enum ScalarUpdate {
    Absent,
    Clear,
    Set(String),
}

fn annotation_scalar(compiler: &Compiler, field: IrNodeId) -> ScalarUpdate {
    let Some(primary) = compiler.arena.primary(field) else {
        return ScalarUpdate::Absent;
    };
    let ir::Node::Scalar(scalar) = compiler.arena.node(primary) else {
        return ScalarUpdate::Absent;
    };
    if scalar.value.null.is_some() {
        return ScalarUpdate::Clear;
    }
    let original = scalar.value.scalar_string();
    ScalarUpdate::Set(String::from_utf8(go_lowercase(original.as_bytes())).unwrap_or(original))
}

/// `glob {range}` when the annotation or its shape was spread by a glob.
fn glob_group(compiler: &Compiler, map: IrNodeId) -> String {
    let shape = compiler.graph_field(map, &["annotation", "shape"]);
    let annotation = compiler.graph_field(map, &["annotation"]);
    for field in [shape, annotation].into_iter().flatten() {
        let Some(reference) = compiler.arena.last_ref(field) else {
            continue;
        };
        if !reference.due_to_glob() {
            continue;
        }
        if let Some(ast_node) = reference.ast() {
            return format!("glob {}", ast::Node::range(&ast_node));
        }
    }
    String::new()
}

/// Replaces caption links that name a board object with emphasis, in reading
/// order. Unmatched links, code, images and escaped brackets stay as written.
/// Returns `None` when nothing changed, matching `resolveCaptionCues`.
pub(super) fn resolve_caption_cues(
    markdown: &str,
    mut object_id: impl FnMut(&str) -> Option<String>,
) -> Option<(String, Vec<String>)> {
    if !markdown.contains('[') {
        return None;
    }
    let mut out = String::with_capacity(markdown.len());
    let mut cues = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let bytes = markdown.as_bytes();
    let mut index = 0;
    let mut changed = false;
    let mut fence: Option<Vec<u8>> = None;
    while index < bytes.len() {
        if fence.is_none() && bytes[index] == b'\n' {
            out.push('\n');
            index += 1;
            if let Some(marker) = fence_marker(&bytes[index..]) {
                fence = Some(marker);
                let line_end = bytes[index..]
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .map_or(bytes.len(), |offset| index + offset);
                out.push_str(&markdown[index..line_end]);
                index = line_end;
                continue;
            }
            continue;
        }
        if let Some(marker) = &fence {
            if bytes[index..].starts_with(marker) && (index == 0 || bytes[index - 1] == b'\n') {
                fence = None;
            }
            out.push(bytes[index] as char);
            index += 1;
            continue;
        }
        if bytes[index] == b'\\' && index + 1 < bytes.len() && bytes[index + 1] == b'[' {
            out.push('\\');
            out.push('[');
            index += 2;
            continue;
        }
        if bytes[index] == b'`' {
            let tick_end = index
                + bytes[index..]
                    .iter()
                    .position(|byte| *byte != b'`')
                    .unwrap_or(bytes[index..].len());
            let ticks = tick_end - index;
            if let Some(close) = find_closing_ticks(&bytes[tick_end..], ticks) {
                let end = tick_end + close + ticks;
                out.push_str(&markdown[index..end]);
                index = end;
                continue;
            }
        }
        if bytes[index] == b'!' && index + 1 < bytes.len() && bytes[index + 1] == b'[' {
            if let Some(end) = link_end(bytes, index + 1) {
                out.push_str(&markdown[index..end]);
                index = end;
                continue;
            }
        }
        if bytes[index] == b'[' {
            if let Some((label, dest, end)) = split_link(markdown, index) {
                if let Some(id) = object_id(dest) {
                    changed = true;
                    if seen.insert(id.clone()) {
                        cues.push(id);
                    }
                    let prev = prev_char(markdown, index);
                    let next = markdown[end..].chars().next().unwrap_or('\n');
                    out.push_str(&emphasize_label(label, prev, next));
                    index = end;
                    continue;
                }
            }
        }
        out.push(bytes[index] as char);
        index += 1;
    }
    changed.then_some((out, cues))
}

fn fence_marker(line: &[u8]) -> Option<Vec<u8>> {
    let rest = trim_start_spaces(line, 3);
    let marker = if rest.starts_with(b"```") {
        b'`'
    } else if rest.starts_with(b"~~~") {
        b'~'
    } else {
        return None;
    };
    let count = rest.iter().take_while(|byte| **byte == marker).count();
    (count >= 3).then(|| vec![marker; count])
}

fn trim_start_spaces(line: &[u8], max: usize) -> &[u8] {
    let skip = line
        .iter()
        .take(max)
        .take_while(|byte| **byte == b' ')
        .count();
    &line[skip..]
}

fn find_closing_ticks(source: &[u8], ticks: usize) -> Option<usize> {
    let mut index = 0;
    while index < source.len() {
        if source[index] == b'`' {
            let run = source[index..]
                .iter()
                .take_while(|byte| **byte == b'`')
                .count();
            if run == ticks {
                return Some(index);
            }
            index += run;
            continue;
        }
        index += 1;
    }
    None
}

fn link_end(bytes: &[u8], start: usize) -> Option<usize> {
    split_link(std::str::from_utf8(&bytes[start..]).ok()?, 0).map(|(_, _, end)| start + end)
}

fn split_link(markdown: &str, start: usize) -> Option<(&str, &str, usize)> {
    let rest = &markdown[start..];
    if !rest.starts_with('[') {
        return None;
    }
    let label_end = rest.find("](")?;
    let label = &rest[1..label_end];
    if label.contains('\n') {
        return None;
    }
    let dest_start = label_end + 2;
    let (dest, dest_end) = if rest[dest_start..].starts_with('<') {
        let close = rest[dest_start + 1..].find('>')?;
        (
            &rest[dest_start + 1..dest_start + 1 + close],
            dest_start + 1 + close + 1,
        )
    } else {
        let close = rest[dest_start..].find(')')?;
        (&rest[dest_start..dest_start + close], dest_start + close)
    };
    if !rest[dest_end..].starts_with(')') {
        return None;
    }
    Some((label, dest, start + dest_end + 1))
}

fn prev_char(markdown: &str, index: usize) -> char {
    markdown[..index].chars().next_back().unwrap_or('\n')
}

fn emphasize_label(label: &str, prev: char, next: char) -> String {
    let core = label.trim();
    let lead_len = label.len() - label.trim_start().len();
    let trail_len = label.len() - label.trim_end().len();
    let lead = &label[..lead_len];
    let trail = &label[label.len() - trail_len..];
    if is_single_strong(core) && can_unwrap(core, prev, next) {
        return format!("{lead}{core}{trail}");
    }
    if !core.contains('*') && prev != '*' && prev != '\\' && next != '*' {
        return format!("{lead}**{core}**{trail}");
    }
    format!("{lead}<strong>{core}</strong>{trail}")
}

fn is_single_strong(core: &str) -> bool {
    (core.starts_with("**")
        && core.ends_with("**")
        && !core.starts_with("***")
        && !core.ends_with("***")
        && core.len() > 4)
        || (core.starts_with("__")
            && core.ends_with("__")
            && !core.starts_with("___")
            && !core.ends_with("___")
            && core.len() > 4)
}

fn can_unwrap(core: &str, prev: char, next: char) -> bool {
    let delim = if core.starts_with("**") { '*' } else { '_' };
    prev != delim && prev != '\\' && next != delim
}

#[cfg(test)]
mod tests {
    use crate::compiler::{compile_ir, lower_graph};
    use d2_rs_core::ast::Shared;

    fn compile(source: &str) -> Result<d2_rs_core::Graph, String> {
        let parsed = crate::parse("case.d2", source.as_bytes(), None);
        if let Some(error) = &parsed.error
            && !error.is_empty()
        {
            return Err(error.to_string());
        }
        let (compiler, root) =
            compile_ir(Shared::new(parsed.map)).map_err(|error| error.to_string())?;
        lower_graph(&compiler, root).map_err(|error| error.to_string())
    }

    #[test]
    fn edge_primary_label_can_carry_highlight() {
        let graph = compile("x -> y: label {annotation.shape: highlight}\n").unwrap();
        let annotation = graph
            .edges()
            .find_map(|(id, _)| graph.edge_annotation(id))
            .unwrap();
        assert_eq!(annotation.shape.as_deref(), Some("highlight"));
    }

    #[test]
    fn highlight_without_label_or_link_is_rejected() {
        let error = compile("a -> b: {annotation.shape: highlight}\n").unwrap_err();
        assert!(error.contains("runs over a label"), "{error}");
    }

    #[test]
    fn highlight_label_follows_resolved_board_links() {
        // d2compiler validateEdgeHighlight runs after resolveBoardLink: a link
        // that resolves to nothing, or an explicit empty label, leaves no label.
        for script in [
            "a -> b: { link: steps.missing; annotation.shape: highlight }\n",
            "layers.self: { a -> b: { link: root.layers.self; annotation.shape: highlight } }\n",
            "a -> b: \"\" { link: https://example.com; annotation.shape: highlight }\n",
        ] {
            let error = compile(script).unwrap_err();
            assert!(error.contains("runs over a label"), "{script}: {error}");
        }
        for script in [
            "a -> b: { link: https://example.com; annotation.shape: highlight }\n",
            "a -> b: { link: layers.x; annotation.shape: highlight }; layers.x: { c }\n",
        ] {
            compile(script).unwrap_or_else(|error| panic!("{script}: {error}"));
        }
    }

    #[test]
    fn class_lasso_groups_applied_shapes() {
        let graph = compile(
            "classes: {\n  c: {\n    annotation: note\n    annotation.shape: lasso\n  }\n}\na.class: c\nb.class: c\n",
        )
        .unwrap();
        let mut groups = graph
            .nodes()
            .filter_map(|(id, node)| {
                graph.node_annotations.get(&id).map(|annotation| {
                    (
                        node.external_id.clone(),
                        annotation.group.clone(),
                        annotation.shape.clone(),
                    )
                })
            })
            .collect::<Vec<_>>();
        groups.sort();
        assert_eq!(
            groups,
            vec![
                ("a".into(), "class c".into(), Some("lasso".into())),
                ("b".into(), "class c".into(), Some("lasso".into())),
            ]
        );
    }

    #[test]
    fn caption_keeps_markdown_and_resolved_cues() {
        let graph = compile("annotation: see [the x](x) and [gone](missing)\nx\n").unwrap();
        let caption = graph.root_annotation.unwrap();
        assert_eq!(
            caption.text.as_deref(),
            Some("see **the x** and [gone](missing)")
        );
        assert_eq!(caption.cues, vec!["x".to_owned()]);
        assert!(caption.shape.is_none());
    }
}
