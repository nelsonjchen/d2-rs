// SPDX-License-Identifier: MPL-2.0
//! Source-graph labels before measurement text transforms. The nine pinned
//! d2compiler TestCompile goldens this file used to replay are covered at the
//! pin by the language scoreboard (docs/fixture-retirements/langlibelk.md).
use d2_rs_core::{Size, ast::Shared, ir::Node};
use d2_rs_language::{compiler, parse};

#[test]
fn source_labels_precede_measurement_text_transforms() {
    let parsed = parse(
        "labels.d2",
        b"x: {style.text-transform: uppercase}\nx -> y: hi {style.text-transform: capitalize}\n",
        None,
    );
    let ast = Shared::new(parsed.map);
    let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
    let source = compiler::source_graph_json(&compiled, root, ast).unwrap();
    assert_eq!(source["objects"][0]["attributes"]["label"]["value"], "x");
    assert_eq!(source["edges"][0]["attributes"]["label"]["value"], "hi");
    let (graph, labels, _) =
        compiler::lower_graph_with_measurer_and_labels(&compiled, root, &|_: &str| Size::default())
            .unwrap();
    let object = graph.nodes().next().unwrap().0;
    let edge = graph.edges().next().unwrap().0;
    assert_eq!(labels[&object], "X");
    assert_eq!(graph.edge_label(edge).unwrap().text, "Hi");
}

#[test]
fn null_edge_property_selectors_preserve_connections_and_other_style() {
    let edges =
        "a -> b: {style.stroke: red; style.stroke-width: 3}\na -> b: {style.stroke: blue}\n";
    for (selector, expected) in [
        ("(a -> b)[0]", [None, Some("blue")]),
        ("(a -> b)", [None, None]),
        ("(a -> b)[*]", [None, None]),
        ("(a -> b)[3]", [Some("red"), Some("blue")]),
    ] {
        let input = format!("{edges}{selector}.style.stroke: null\n");
        let parsed = parse("index.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{selector}: {:?}", parsed.error);
        let ast = Shared::new(parsed.map);
        let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
        let graph = compiler::source_graph_json(&compiled, root, ast).unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2, "{selector}");
        for (edge, stroke) in edges.iter().zip(expected) {
            assert_eq!(
                edge["attributes"]["style"]["stroke"]["value"].as_str(),
                stroke,
                "{selector}"
            );
        }
        assert_eq!(edges[0]["attributes"]["style"]["strokeWidth"]["value"], "3");
    }
}

#[test]
fn pending_map_spreads_keep_edge_property_clears_local_to_their_occurrence() {
    let template = "a -> b: first {style.stroke: red; style.stroke-width: 3}; a -> b: second {style.stroke: blue}";
    let prefix = format!("vars: {{ links: {{ {template} }} }}\n");
    let scoped = format!("{prefix}scope: {{...${{links}}}}; other: {{...${{links}}}}");
    for (body, expected) in [
        (
            format!("{scoped}; (scope.a -> scope.b)[0].style.stroke: null"),
            vec![None, Some("red"), Some("blue"), Some("blue")],
        ),
        (
            format!("{scoped}; scope.(a -> b)[*].style.stroke: null"),
            vec![None, Some("red"), None, Some("blue")],
        ),
        (
            format!("{scoped}; scope.child: {{ (_.a -> _.b)[0].style.stroke: null }}"),
            vec![None, Some("red"), Some("blue"), Some("blue")],
        ),
        (
            format!("{prefix}...${{links}}; (a -> b)[0].style.stroke: null; ...${{links}}"),
            vec![Some("red"), Some("blue")],
        ),
    ] {
        let parsed = parse("spread.d2", body.as_bytes(), None);
        assert!(parsed.error.is_none(), "{body}: {:?}", parsed.error);
        let ast = Shared::new(parsed.map);
        let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
        let graph = compiler::source_graph_json(&compiled, root, ast).unwrap();
        let edges = graph["edges"].as_array().unwrap();
        let strokes: Vec<_> = edges
            .iter()
            .map(|edge| edge["attributes"]["style"]["stroke"]["value"].as_str())
            .collect();
        assert_eq!(strokes, expected, "{body}");
        assert_eq!(edges[0]["attributes"]["style"]["strokeWidth"]["value"], "3");
    }
}

#[test]
fn step_copies_inherit_pending_spread_clears_from_their_own_base() {
    let parsed = parse(
        "spread.d2",
        br#"vars: { links: { a -> b: first {style.stroke: red}; a -> b: second {style.stroke: blue} } }
...${links}
steps: {one: {sentinel}; two: {(a -> b)[0].style.stroke: null}; three: {last}}
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let ast = Shared::new(parsed.map);
    let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
    let one = compiler::resolve_board_target(&compiled, root, "steps.one").unwrap();
    let two = compiler::resolve_board_target(&compiled, root, "steps.two").unwrap();
    let three = compiler::resolve_board_target(&compiled, root, "steps.three").unwrap();
    for (board, first) in [
        (root, Some("red")),
        (one, Some("red")),
        (two, None),
        (three, None),
    ] {
        let graph = compiler::source_graph_json(&compiled, board, ast.clone()).unwrap();
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 2);
        assert_eq!(
            edges[0]["attributes"]["style"]["stroke"]["value"].as_str(),
            first
        );
        assert_eq!(edges[1]["attributes"]["style"]["stroke"]["value"], "blue");
    }
}

#[test]
fn map_substitutions_keep_inline_and_glob_properties() {
    for body in [
        "b: ${v} {style.opacity: 0.5; c}",
        "b: ${v} {c}\n*.style.opacity: 0.5",
    ] {
        let input = format!("vars: {{v: {{a}}}}\n{body}");
        let parsed = parse("alias.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let ast = Shared::new(parsed.map);
        let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
        let graph = compiler::source_graph_json(&compiled, root, ast).unwrap();
        let objects = graph["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 3);
        assert_eq!(objects[0]["attributes"]["style"]["opacity"]["value"], "0.5");
        assert_eq!(objects[1]["attributes"]["label"]["value"], "a");
        assert_eq!(objects[2]["attributes"]["label"]["value"], "c");
    }
}

#[test]
fn forward_map_substitutions_merge_at_their_assignment_on_inherited_boards() {
    let parsed = parse(
        "alias.d2",
        br#"b.child.before: early
b: ${template} {child.after: late}
vars: {
  template: {child: {before: template; after: template; shared: ${environment}}}
  environment: global
}
original: ${template}
steps: {next: {b.child.added}}
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiled, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let next = compiler::resolve_board_target(&compiled, root, "steps.next").unwrap();
    for board in [root, next] {
        for (scope, child, expected) in [
            ("b", "before", "template"),
            ("b", "after", "late"),
            ("b", "shared", "global"),
            ("original", "after", "template"),
        ] {
            let field = compiled
                .arena
                .get_field_unquoted(board, &[scope, "child", child])
                .unwrap();
            let primary = compiled.arena.primary(field).unwrap();
            let Node::Scalar(scalar) = compiled.arena.node(primary) else {
                unreachable!()
            };
            assert_eq!(
                scalar.value.scalar_string(),
                expected,
                "{scope}.child.{child}"
            );
        }
    }
    assert!(
        compiled
            .arena
            .get_field_unquoted(next, &["b", "child", "added"])
            .is_some()
    );
}

#[test]
fn nested_map_substitutions_override_earlier_template_values() {
    let parsed = parse(
        "alias.d2",
        br#"box: ${outer} {child: ${inner}}
vars: {
  outer: {child: {label: outer; inherited: yes}}
  inner: {label: inner; added: yes}
}
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let ast = Shared::new(parsed.map);
    let (compiled, root) = compiler::compile_ir(ast.clone()).unwrap();
    let graph = compiler::source_graph_json(&compiled, root, ast).unwrap();
    let objects = graph["objects"].as_array().unwrap();
    assert_eq!(objects.len(), 4);
    assert_eq!(objects[1]["attributes"]["label"]["value"], "inner");
    for name in ["inherited", "added"] {
        assert!(
            compiled
                .arena
                .get_field_unquoted(root, &["box", "child", name])
                .is_some()
        );
    }
}
