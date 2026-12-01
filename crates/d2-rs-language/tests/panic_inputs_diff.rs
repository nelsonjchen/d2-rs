// SPDX-License-Identifier: MPL-2.0
//! Throwaway differential for d2compiler panic inputs and whole-key near.
use d2_rs_core::ast::Shared;
use d2_rs_language::{
    compiler::{self, board_targets, compile_ir, lower_graph_with_measurer_and_labels},
    parse,
};

struct Unmeasured;
impl compiler::GraphMeasurer for Unmeasured {
    fn measure(&self, _: &str) -> d2_rs_core::Size {
        d2_rs_core::Size::default()
    }
}

fn local_id(external: &str) -> &str {
    external.rsplit('.').next().unwrap_or(external)
}

fn dump(name: &str, text: &str) -> String {
    let parsed = parse("", text.as_bytes(), None);
    if let Some(error) = parsed.error {
        return format!("ERR {error}");
    }
    let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        compile_ir(Shared::new(parsed.map))
    }));
    let (compiler, root) = match compiled {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => return format!("ERR {error}"),
        Err(_) => return "PANIC compile_ir".into(),
    };
    let mut lines = Vec::new();
    let boards = std::iter::once(("root".to_owned(), root)).chain(board_targets(&compiler, root));
    for (path, board) in boards {
        let lowered = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            lower_graph_with_measurer_and_labels(&compiler, board, &Unmeasured)
        }));
        match lowered {
            Err(_) => lines.push(format!("BOARD {path} PANIC")),
            Ok(Err(error)) => lines.push(format!("BOARD {path} ERR {error}")),
            Ok(Ok((graph, _, styles))) => {
                let ids = graph
                    .nodes
                    .iter()
                    .map(|node| local_id(&node.external_id).to_owned())
                    .collect::<Vec<_>>()
                    .join(" ");
                let edges = if graph.edges.is_empty() {
                    "none".to_owned()
                } else {
                    (0..graph.edges.len())
                        .filter_map(|index| {
                            d2_rs_core::edge_abs_id(&graph, d2_rs_core::EdgeId(index as u32))
                        })
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                lines.push(format!("BOARD {path} OBJECTS {ids} EDGES {edges}"));
                for (id, style) in &styles {
                    if let Some(link) = &style.link {
                        let external = &graph.nodes[id.0 as usize].external_id;
                        lines.push(format!("LINK {external} {link}"));
                    }
                }
                for node in &graph.nodes {
                    if let Some(near) = &node.d2_near_key {
                        lines.push(format!("NEAR {} {}", node.external_id, near.join(".")));
                    }
                }
                for (id, classes) in &graph.target_node_classes {
                    lines.push(format!(
                        "CLASSES {} {}",
                        graph.nodes[id.0 as usize].external_id,
                        classes.join(",")
                    ));
                }
            }
        }
    }
    let _ = name;
    lines.join("\n")
}

#[test]
fn panic_inputs_and_whole_key_match_v0101() {
    let cases = [
        (
            "underscore_from_sql_table_column",
            "t: {\n  shape: sql-table\n  a: int\n}\nt.a: {\n  _._.x\n}\n",
        ),
        (
            "underscore_from_class_field",
            "c: {\n  shape: class\n  f: {\n    _._.y\n  }\n}\n",
        ),
        (
            "edge_from_sql_table_column",
            "t: {\n  shape: sql-table\n  a: {\n    _._.x -> _._.y\n  }\n}\n",
        ),
        ("edge_endpoint_of_underscores", "x: {y: {_._.b -> _}}\n"),
        ("keyword_after_common_prefix", "c.left -> c.t\n"),
        ("keyword_in_edge_chain", "l -> c.left -> c.t\n"),
        ("keyword_common_prefix", "near.a -> near.b\n"),
        ("keyword_after_underscore", "x: {_.a -> left}\n"),
        (
            "keyword_after_two_underscores",
            "x: {y: {_._.a -> b.shape}}\n",
        ),
        ("edges_in_label_map", "label.a -> label.b\n"),
        ("constraint_with_child", "a: {constraint.x}\n"),
        (
            "step_after_step_without_map",
            "steps: {\n  0: x\n  1: {a}\n}\n",
        ),
        (
            "step_after_steps_without_maps",
            "steps: {\n  0: {a}\n  1: x\n  2: {b}\n}\n",
        ),
        ("glob_edge_matching_nothing", "q\na.b.*.x -> a.b.*.y\n"),
        (
            "glob_edge_before_keys_under_it",
            "a.b.*.x -> a.b.*.y\na.b.c.x\na.b.c.y\n",
        ),
        (
            "block_comment_in_array",
            "d: {class: [a; \"\"\" note \"\"\"; b]}\n",
        ),
        ("glob_over_layers", "layers: {\n  w: {b}\n  *: {a}\n}\n"),
        ("near_edge", "a; b.near: a -> missing"),
        (
            "link_semi",
            "layers: {overview: {y}}; b.link: \"layers.overview; other\"",
        ),
        (
            "link_edge",
            "a -> b: {link: \"root.layers.overview; other\"}",
        ),
        ("link_slash", "b.link: \"layers.overview; second/path\""),
        ("link_colon", "b.link: \"layers.overview: wrong\""),
        (
            "link_var",
            "vars: {dest: \"layers.overview; other\"}; b.link: ${dest}",
        ),
        (
            "valid_links",
            "layers: {overview: {y}; \"release;preview\": {z}}\na\nb.near: a\noverview.link: layers.overview\nquoted.link: 'layers.\"release;preview\"'\nmissing.link: layers.absent\nhttps.link: \"https://example.org/a?q=1\"\nmail.link: \"mailto:person@example.org\"\nscheme.link: \"layers.example:open\"\nrooted.link: \"/docs/guide.html#intro\"\nrelative.link: \"layers.html#intro\"",
        ),
    ];
    for (name, text) in cases {
        println!("CASE {name}\n{}", dump(name, text));
    }
}

#[test]
fn inventory_witnesses() {
    let cases = [
        ("stored_data", "a.shape: stored_data\n"),
        ("sql_table_hyphen", "a.shape: sql-table\na.id: int\n"),
        (
            "sql_composite",
            "t: {shape: sql-table {primary-key: [id; name]}; id: int; name: text}\n",
        ),
        (
            "sql_underscore_composite",
            "t: {shape: sql_table {primary-key: [id; name]}; id: int; name: text}\n",
        ),
        (
            "image_composite",
            "shape: image {src: ./a.png; fit: cover}\n",
        ),
        (
            "seq_composite",
            "shape: sequence-diagram {numbered: true}\n",
        ),
        ("theme", "vars: {d2-config: {theme: 200}}\n"),
        ("icon_anim", "a -> b: {icon.style.animated: 2/s}\n"),
        ("icon_0ms", "a -> b: {icon.style.animated: 0ms}\n"),
        ("icon_fast", "a -> b: {icon.style.animated: fast}\n"),
        ("icon_color", "x.icon: ./icon.svg {color: red}\n"),
        (
            "icon_near",
            "a -> b: {icon: ./icon.svg; icon.near: top-left}\n",
        ),
        ("shape_src", "a.shape.src: ./a.png\n"),
    ];
    for (name, text) in cases {
        println!("RS {name} {}", dump(name, text).replace('\n', " | "));
    }
}
