// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use d2_rs_core::{Size, ast::Shared};
use d2_rs_language::{ParseOptions, compiler, parse};

struct ProbeMeasurer;

#[test]
fn document_ast_sort_starts_from_object_creation_order() {
    // d2compiler.Compile calls SortObjectsByAST on newObject's global slice.
    // Imported aliases share source offsets. Go's unstable sort must start
    // after nested edges have allocated their endpoints, before later fields.
    const MODEL: &str = "shape: sequence_diagram\n\
        group 1: {\n}\ngroup 2: {\n}\ngroup 3: {\n}\n\
        group 4: {\n}\ngroup 5: {\n}\ngroup 6: {\n}\n\
        a -> a\ngroup 10: {\n}\nb -> c\ngroup 11: {\nc -> c\n}\n";
    let parsed = parse(
        "input.d2",
        b"a: @lib/model\nb: @lib/model\na: {probe -> next}\n",
        None,
    );
    assert!(parsed.error.is_none());
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions {
            import_opener: Some(Box::new(|_| {
                Ok(Box::new(std::io::Cursor::new(MODEL.as_bytes().to_vec())))
            })),
            ..Default::default()
        },
    )
    .unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let order = graph
        .node_order_override
        .iter()
        .map(|id| graph.nodes[id.0 as usize].external_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            "a",
            "b",
            "a.group 1",
            "b.group 1",
            "a.probe",
            "a.group 2",
            "b.group 2",
            "a.next",
            "a.group 3",
            "b.group 3",
            "b.group 4",
            "a.group 4",
            "a.group 5",
            "b.group 5",
            "b.group 6",
            "a.group 6",
            "a.a",
            "b.a",
            "a.group 10",
            "b.group 10",
            "a.b",
            "b.b",
            "a.c",
            "b.c",
            "a.group 11",
            "b.group 11",
        ]
    );
}

#[test]
fn sequence_actor_class_styles_apply_per_lexical_map() {
    // compileMap compiles a map's class maps before its own fields. When
    // EnsureChild redirects a later declaration to the actor, that map's
    // classes overwrite earlier explicit values, while earlier classes keep
    // the values that nothing later sets.
    for (declarations, fill, font_size) in [
        (
            "a: {style.fill: green}\ngroup: {a.class: blue}",
            "blue",
            None,
        ),
        (
            "a: {class: red; style.fill: green}\ngroup: {a.class: blue}",
            "blue",
            None,
        ),
        ("a.class: big\ngroup: {a: {class: blue}}", "blue", Some(30)),
        (
            "a: {class: red}\ngroup: {a.style.fill: green}",
            "green",
            None,
        ),
        (
            "a: {class: red; style.fill: yellow}\ngroup: {a: {style.fill: green; class: blue}}",
            "green",
            None,
        ),
        ("a.class: blue\ngroup: {a.style.stroke: red}", "blue", None),
    ] {
        let source = format!(
            "classes: {{red: {{style.fill: red}}; blue: {{style.fill: blue}}; \
             big: {{style.font-size: 30}}}}\nshape: sequence_diagram\n{declarations}\n"
        );
        let parsed = parse("actor-class-styles.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let (graph, _, styles) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer)
                .unwrap();
        let (id, node) = graph.nodes().find(|(_, n)| n.external_id == "a").unwrap();
        assert_eq!(styles[&id].fill.as_deref(), Some(fill), "{source}");
        if font_size.is_some() {
            assert_eq!(node.font_size, font_size, "{source}");
        }
    }
}

#[test]
fn sequence_actor_later_primary_replaces_earlier_labels() {
    // compileField calls compileLabel for each declaration's primary before
    // that declaration's compileMap, so a redirected `a: bar` replaces an
    // earlier explicit or class label; the later map's own label still wins.
    for (declarations, expected) in [
        ("a: {label: foo}\ngroup: {a: bar}", "bar"),
        ("a.class: lb\ngroup: {a: bar}", "bar"),
        ("a: foo\ngroup: {a.class: lb}", "fromclass"),
        ("a: {label: foo}\ngroup: {a: bar {label: baz}}", "baz"),
        ("a: {label: foo}\ngroup: {a: bar {class: lb}}", "fromclass"),
    ] {
        let source = format!(
            "classes: {{lb: {{label: fromclass}}}}\nshape: sequence_diagram\n{declarations}\n"
        );
        let parsed = parse("actor-labels.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let (graph, labels, _) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer)
                .unwrap();
        let (id, _) = graph.nodes().find(|(_, n)| n.external_id == "a").unwrap();
        assert_eq!(labels[&id], expected, "{source}");
    }
}

#[test]
fn document_ast_sort_input_follows_nested_edge_allocation() {
    // `b: {t -> _.w}` is merged into b's IR field, but `w` was allocated by
    // the first line's edge before any import. Compile's unstable AST sort
    // over these equal imported ranges depends on newObject order, which
    // differs from lexical field order here.
    let parsed = parse(
        "input.d2",
        b"w -> d\na: @lib/model\nd: @lib/model\nb: {t -> _.w}\nb: @lib/model\na: {probe -> next}\n",
        None,
    );
    assert!(parsed.error.is_none());
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions {
            import_opener: Some(Box::new(|_| {
                Ok(Box::new(std::io::Cursor::new(
                    b"x -> y\ny: {k}\nz\n".to_vec(),
                )))
            })),
            ..Default::default()
        },
    )
    .unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let order = graph
        .node_order_override
        .iter()
        .map(|id| graph.nodes[id.0 as usize].external_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            "w", "b.x", "a.x", "d.x", "d.y", "b.y", "d", "a.y", "a", "b.y.k", "a.y.k", "d.y.k",
            "a.z", "d.z", "b.z", "b", "b.t", "a.probe", "a.next",
        ]
    );
}

#[test]
fn imported_actor_references_keep_each_lexical_parent_scope() {
    // import.go nilScopeMap clears reference ScopeMap. compileField then
    // uses its call-local parent as ScopeObj, even when EnsureChild redirects
    // the actor. The note is subsequently compiled under that actor itself.
    const MODEL: &str = "shape: sequence_diagram\nd\nchoo: {d.note}\n";
    for imported in [false, true] {
        let source = if imported { "...@model\n" } else { MODEL };
        let parsed = parse("input.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions {
                import_opener: Some(Box::new(|_| {
                    Ok(Box::new(std::io::Cursor::new(MODEL.as_bytes().to_vec())))
                })),
                ..Default::default()
            },
        )
        .unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let id = |path: &str| {
            graph
                .nodes()
                .find(|(_, n)| n.external_id == path)
                .unwrap()
                .0
        };
        assert_eq!(graph.sequence_object_scopes[&id("d")], [id("choo")]);
        assert_eq!(
            graph.sequence_note_scopes[&id("d.note")],
            [id(if imported { "d" } else { "choo" })]
        );
    }
}

#[test]
fn class_and_sql_table_sequence_fields_compile_onto_the_actor() {
    // d2graph.EnsureChild returns the object once compileClass or
    // compileSQLTable has set Children to nil. A nested sequence edge or
    // note that resolves through that actor must not become a child object.
    // The note's reference stays on the actor so the nested sequence is a
    // group, matching Go's infinity error rather than an actor rejection.
    let cases = [
        (
            "shape: sequence_diagram\na: {shape: class}\nk9seq: {\n  shape: sequence_diagram\n  a.t -> a.t: loop\n}\n",
            true,
        ),
        (
            "shape: sequence_diagram\na: {shape: sql_table}\nk9seq: {\n  shape: sequence_diagram\n  a.t -> a.t: loop\n}\n",
            true,
        ),
        (
            "shape: sequence_diagram\na: {shape: class}\nk9seq: {\n  shape: sequence_diagram\n  a.\"after\"\n}\n",
            false,
        ),
    ];
    for (source, expect_edge) in cases {
        let parsed = parse("class-span.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let ids: Vec<_> = graph
            .nodes()
            .map(|(_, node)| node.external_id.clone())
            .collect();
        assert!(
            !ids.iter()
                .any(|id| id.contains(".t") || id.contains("after")),
            "{ids:?} from {source}"
        );
        assert!(ids.iter().any(|id| id == "a"), "{ids:?}");
        assert!(ids.iter().any(|id| id == "k9seq"), "{ids:?}");
        if expect_edge {
            let edges: Vec<_> = graph
                .edges()
                .map(|(_, edge)| {
                    (
                        graph.node(edge.source).unwrap().external_id.clone(),
                        graph.node(edge.target).unwrap().external_id.clone(),
                    )
                })
                .collect();
            assert_eq!(edges, [("a".to_owned(), "a".to_owned())], "{source}");
        } else {
            let actor = graph
                .nodes()
                .find(|(_, node)| node.external_id == "a")
                .unwrap()
                .0;
            let seq = graph
                .nodes()
                .find(|(_, node)| node.external_id == "k9seq")
                .unwrap()
                .0;
            assert!(
                graph
                    .sequence_object_scopes
                    .get(&actor)
                    .is_some_and(|scopes| scopes.contains(&seq)),
                "note reference must scope the actor to the nested sequence: {:?}",
                graph.sequence_object_scopes
            );
        }
    }
}

#[test]
fn child_board_objects_retain_nested_edge_creation_order() {
    // compileMap visits a's edges before b's fields. EnsureChild creates z
    // at that point; compileBoard never runs Compile's document AST sort.
    for collection in ["layers", "scenarios", "steps"] {
        let source = format!(
            "a: {{x -> _.z}}\nb: {{c}}\nz: {{child}}\n\
             {collection}: {{review: {{a: {{x -> _.z}}; b: {{c}}; z: {{child}}; extra}}}}"
        );
        let parsed = parse("creation-order.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let board =
            compiler::resolve_board_target(&compiler, root, &format!("{collection}.review"))
                .unwrap();
        let graph = compiler::lower_graph(&compiler, board).unwrap();
        let order = graph
            .node_order_override
            .iter()
            .map(|id| graph.nodes[id.0 as usize].external_id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            order,
            ["a", "a.x", "z", "z.child", "b", "b.c", "extra"],
            "{collection}"
        );
    }
}

#[test]
fn sequence_actor_classes_append_across_lexical_maps() {
    // d2graph.EnsureChild redirects the nested `a` to the existing actor.
    // d2compiler.compileReserved appends Classes on each compileMap visit,
    // while scalar style properties keep the last declaration's value.
    for (declarations, expected) in [
        ("a.class: red\ngroup: {a.class: blue}", vec!["red", "blue"]),
        (
            "a.class: [red; blue]\ngroup: {a.class: [blue; red]}",
            vec!["red", "blue", "blue", "red"],
        ),
        ("a.class: red\ngroup: {a: changed}", vec!["red"]),
        (
            "a\ngroup: {a.class: red; inner: {a.class: blue}}",
            vec!["red", "blue"],
        ),
        // The redirected `a` inside the actor's own map is compiled while
        // visiting `g`, before that map reaches its later `class` field.
        ("a: {g: {a.class: blue}; class: red}", vec!["blue", "red"]),
        ("a: {class: red; g: {a.class: blue}}", vec!["red", "blue"]),
    ] {
        for prefix in ["", "seq: {\n"] {
            let source = format!(
                "classes: {{red: {{style.fill: red}}; blue: {{style.fill: blue}}}}\n\
                 {prefix}shape: sequence_diagram\n{declarations}\n{}",
                if prefix.is_empty() { "" } else { "}" },
            );
            let parsed = parse("actor-classes.d2", source.as_bytes(), None);
            assert!(parsed.error.is_none(), "{:?}", parsed.error);
            let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
            let graph = compiler::lower_graph(&compiler, root).unwrap();
            let path = if prefix.is_empty() { "a" } else { "seq.a" };
            let (id, _) = graph.nodes().find(|(_, n)| n.external_id == path).unwrap();
            assert_eq!(graph.target_node_classes[&id], expected, "{source}");
        }
    }
}

#[test]
fn recreated_suspended_endpoints_receive_object_text_defaults() {
    struct StyleMeasurer;
    impl compiler::GraphMeasurer for StyleMeasurer {
        fn measure(&self, _: &str) -> Size {
            Size::default()
        }
        fn measure_styled_label_at_size(&self, _: &str, _: u32, bold: bool, _: bool) -> Size {
            Size {
                width: if bold { 12.0 } else { 10.0 },
                height: 16.0,
            }
        }
    }
    // d2graph.Connect/EnsureChild recreate suspended fields as newObject;
    // Object.Text selects bold leaves, regular sequence actors.
    // D2 v0.10.0 d2parser/parse.go:886 requires grouped edges to close.
    for (source, bold) in [
        ("r\nm{}\n*:suspend\n(*->*)", true),
        ("shape: sequence_diagram\nr\nm\n*:suspend\n(*->*)", false),
    ] {
        let parsed = parse("-", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, labels, styles) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &StyleMeasurer)
                .unwrap();
        assert_eq!(graph.nodes.len(), 2, "{source}");
        for (id, node) in graph.nodes() {
            assert_eq!(styles[&id].bold, bold, "{source}: {}", node.external_id);
            assert_eq!(node.font_size, Some(16));
            assert_eq!(
                node.label_size.unwrap().width,
                if bold { 12.0 } else { 10.0 }
            );
            assert_eq!(labels[&id], node.external_id);
            assert_eq!(graph.node_labels[&id], node.external_id);
        }
    }
}

#[test]
fn structured_grid_headers_use_container_level_before_header_adjustment() {
    struct FontMeasurer;
    impl compiler::GraphMeasurer for FontMeasurer {
        fn measure(&self, _: &str) -> Size {
            Size::default()
        }
        fn measure_styled_label_at_size(&self, _: &str, font: u32, _: bool, _: bool) -> Size {
            Size {
                width: f64::from(font),
                height: f64::from(font),
            }
        }
        fn measure_mono_label_at_size(&self, _: &str, font: u32) -> Size {
            Size {
                width: f64::from(font),
                height: f64::from(font),
            }
        }
    }
    // d2graph.Object.Text: class/table default, grid/container level, explicit
    // style, then HeaderFontAdd. d2exporter.toShape subtracts HeaderFontAdd.
    for (source, header, target) in [
        ("a: {shape: class; grid-columns: 5}", 32, 28),
        ("outer.a: {shape: class; grid-rows: 1}", 28, 24),
        ("a: {shape: sql_table; grid-columns: 5}", 32, 28),
        ("a: {shape: class}", 24, 20),
        (
            "a: {shape: class; grid-columns: 5; style.font-size: 22}",
            26,
            22,
        ),
    ] {
        let parsed = parse("-", source.as_bytes(), Some(ParseOptions::default()));
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, _, styles) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &FontMeasurer).unwrap();
        let (id, node) = graph
            .nodes()
            .find(|(_, node)| node.external_id.ends_with('a'))
            .unwrap();
        assert_eq!(
            node.label_size.unwrap().height,
            f64::from(header),
            "{source}"
        );
        assert_eq!(styles[&id].target_font_size, Some(target), "{source}");
    }
}

impl compiler::GraphMeasurer for ProbeMeasurer {
    fn measure(&self, _label: &str) -> Size {
        Size {
            width: 10.0,
            height: 10.0,
        }
    }

    fn measure_latex_at_size(&self, _label: &str, _font_size: u32) -> Size {
        Size {
            width: 77.0,
            height: 31.0,
        }
    }

    fn measure_latex_label_at_size(&self, _label: &str, _font_size: u32) -> Size {
        Size {
            width: 17.0,
            height: 11.0,
        }
    }
}

struct SqlTableProbeMeasurer;

impl compiler::GraphMeasurer for SqlTableProbeMeasurer {
    fn measure(&self, _label: &str) -> Size {
        Size {
            width: 10.0,
            height: 10.0,
        }
    }

    fn measure_styled_label_at_size(
        &self,
        label: &str,
        _font_size: u32,
        _bold: bool,
        _italic: bool,
    ) -> Size {
        Size {
            width: (label.chars().count() * 11) as f64,
            height: 10.0,
        }
    }
}

#[test]
fn inherited_label_and_icon_near_use_language_border_center_positions() {
    let parsed = parse(
        "border-positions.d2",
        br#"classes: {
  left: {
    label.near: border-left-center
    icon.near: border-right-center
  }
  right: {
    label.near: border-right-center
    icon.near: border-left-center
  }
}
a: {class: left; icon: https://example.com/icon.svg}
b: {class: right; icon: https://example.com/icon.svg}
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let a = graph
        .nodes()
        .find(|(_, node)| node.external_id == "a")
        .unwrap()
        .1;
    let b = graph
        .nodes()
        .find(|(_, node)| node.external_id == "b")
        .unwrap()
        .1;
    assert_eq!(
        a.label_position,
        d2_rs_core::LabelPosition::BorderLeftMiddle
    );
    assert_eq!(
        a.icon_position,
        Some(d2_rs_core::LabelPosition::BorderRightMiddle)
    );
    assert_eq!(
        b.label_position,
        d2_rs_core::LabelPosition::BorderRightMiddle
    );
    assert_eq!(
        b.icon_position,
        Some(d2_rs_core::LabelPosition::BorderLeftMiddle)
    );
}

#[test]
fn lowering_preserves_latex_language_and_uses_math_measurement_hooks() {
    // compile.go compileLabel sets language from the block-string tag only.
    // A field named language is an ordinary child (d2-v0.10.0 SVG: parent
    // label "E=mc^2", child shape "language" labeled "tex").
    let parsed = parse(
        "-",
        b"x: |tex\n  E=mc^2\n|\n",
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, labels, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer).unwrap();
    let node_id = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "x").then_some(id))
        .expect("x node");
    assert_eq!(styles[&node_id].language.as_deref(), Some("latex"));
    assert_eq!(labels[&node_id], "E=mc^2");
    assert_eq!(
        graph.node(node_id).unwrap().size,
        Size {
            width: 77.0,
            height: 31.0
        }
    );
    assert_eq!(
        graph.node(node_id).unwrap().label_size,
        Some(Size {
            width: 17.0,
            height: 11.0
        })
    );
}

#[test]
fn lowering_drops_unresolved_plain_object_links_but_keeps_remote_links() {
    let parsed = parse(
        "object-links.d2",
        br#"plain: { link: example.com; tooltip: hint }
remote: { link: https://example.com/path }
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, _, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer).unwrap();
    let style_for = |name: &str| {
        let id = graph
            .nodes()
            .find_map(|(id, node)| (node.external_id == name).then_some(id))
            .expect("fixture node");
        &styles[&id]
    };
    assert_eq!(style_for("plain").link.as_deref(), Some("example.com"));
    assert_eq!(style_for("plain").tooltip.as_deref(), Some("hint"));
    assert_eq!(
        style_for("remote").link.as_deref(),
        Some("https://example.com/path")
    );
}

#[test]
fn paired_board_link_and_tooltip_reserve_hover_width_after_link_validation() {
    struct FittedProbe;
    impl compiler::GraphMeasurer for FittedProbe {
        fn measure(&self, _: &str) -> Size {
            Size {
                width: 10.0,
                height: 10.0,
            }
        }
        fn supports_shape_fitting(&self) -> bool {
            true
        }
    }
    // run59's pdf/pptx-paged-{file,stdout} Architecture failures: Go gives
    // the Detail node 64 extra pixels before layout, even for internal links.
    let parsed = parse(
        "paired-board-link.d2",
        br#"a: {link: layers.detail; tooltip: Open detail}
fixed: {link: layers.detail; tooltip: Open detail; width: 123}
unresolved: {link: missing; tooltip: Open detail}
single: {link: layers.detail}
classes.paired: {link: layers.detail; tooltip: Open detail}
inherited: {class: paired}
layers: {detail: {b}}
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let (graph, _, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &FittedProbe).unwrap();
    let node = |name: &str| {
        graph
            .nodes()
            .find(|(_, node)| node.external_id == name)
            .unwrap()
    };
    assert_eq!(node("a").1.size.width, 119.0);
    assert_eq!(node("inherited").1.size.width, 119.0);
    assert_eq!(node("fixed").1.size.width, 123.0);
    assert_eq!(node("unresolved").1.size.width, 119.0);
    assert_eq!(node("single").1.size.width, 55.0);
    assert!(styles[&node("a").0].link.is_some());
    assert_eq!(
        styles[&node("unresolved").0].link.as_deref(),
        Some("missing")
    );
}

#[test]
fn lowering_attaches_edges_to_sql_table_columns() {
    let parsed = parse(
        "-",
        br#"users: {
  shape: sql_table
  id: int
  name: string
}

orders: {
  shape: sql_table
  id: int
  user_id: int
}
orders.user_id -> users.id
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, _, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &SqlTableProbeMeasurer)
            .unwrap();
    let users = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "users").then_some(id))
        .expect("users table");
    let orders = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "orders").then_some(id))
        .expect("orders table");
    assert_eq!(styles[&users].table_max_name_width, 44);
    assert_eq!(styles[&orders].table_max_name_width, 77);
    let (edge_id, edge) = graph.edges().next().expect("foreign-key edge");
    assert_eq!(edge.source, orders);
    assert_eq!(edge.target, users);
    assert_eq!(
        graph.edge_table_columns(edge_id),
        d2_rs_core::EdgeTableColumns {
            source: Some(1),
            target: Some(0),
        }
    );
}

#[test]
fn lowering_sql_table_self_loops_assign_column_ports() {
    // Pinned d2graph/d2graph.go addSQLTableColumnIndices returns immediately
    // for src == dst, including edges between different columns of one table.
    let parsed = parse(
        "sql-self-loops.d2",
        br#"users: {shape: sql_table; id: int; parent_id: int}
users.id -> users.parent_id
users.parent_id -> users.id
users -> users.id
users.id -> users
users -> users
other: {shape: sql_table; id: int}
users.parent_id -> other.id
"#,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    assert_eq!(graph.edges().count(), 6);
    // v0.10.0 d2graph.addSQLTableColumnIndices assigns each endpoint's port
    // independently, including on self-loops.
    let ports = |source, target| d2_rs_core::EdgeTableColumns { source, target };
    let expected = [
        ports(Some(0), Some(1)),
        ports(Some(1), Some(0)),
        ports(None, Some(0)),
        ports(Some(0), None),
        ports(None, None),
        ports(Some(1), Some(0)),
    ];
    let actual = graph
        .edges()
        .map(|(id, _)| graph.edge_table_columns(id))
        .collect::<Vec<_>>();
    assert_eq!(actual, expected);
}

#[test]
fn lowering_promotes_bare_edge_links_to_visible_labels() {
    let parsed = parse(
        "link-only.d2",
        br#"a -> b: {
  link: https://example.com/route
}
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let (edge_id, _) = graph.edges().next().expect("link-only edge");
    assert_eq!(graph.edge_link(edge_id), Some("https://example.com/route"));
    assert_eq!(
        graph.edge_label(edge_id).map(|label| label.text.as_str()),
        Some("https://example.com/route")
    );
}

#[test]
fn lowering_preserves_edge_icon_target_metadata() {
    let parsed = parse(
        "edge-icon.d2",
        br#"a -> b: {
  icon: https://example.com/route.svg
}
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let (edge_id, _) = graph.edges().next().expect("edge with icon");
    assert_eq!(
        graph.edge_icon(edge_id),
        Some("https://example.com/route.svg")
    );
    assert_eq!(graph.edge_icon_position(edge_id), None);
    // Pinned Source rejects explicit icon-position as an edge-map key; the
    // original input remains in the complete pristine diagnostic fixture.
}

#[test]
fn explicit_empty_edge_label_is_not_replaced_by_link() {
    let parsed = parse(
        "empty-link-label.d2",
        br##"a -> b: {
  label: ""
  link: https://example.com/route
}
"##,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let (edge_id, _) = graph.edges().next().expect("empty-label edge");
    assert_eq!(graph.edge_link(edge_id), Some("https://example.com/route"));
    assert!(graph.edge_label(edge_id).is_none());
}

#[test]
fn markdown_substitution_exposes_dotted_and_nested_aliases() {
    let parsed = parse(
        "fixture.d2",
        br#"vars: {
  nested: {
    x: nested
  }
}
a: |md hello ${nested.x} |
b: |md flat ${x} |
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, labels, _) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer).unwrap();
    let node_id = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "a").then_some(id))
        .expect("markdown node");
    assert_eq!(labels[&node_id], "hello nested");
    let flat_id = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "b").then_some(id))
        .expect("flat markdown node");
    // v0.10.0 collectMarkdownNames collects full path spellings only: a leaf
    // inside nested is named nested.x and does not declare x in its enclosing
    // scope (d2ir/markdown.go:127-128). The v0.10.0 release renders this
    // input with b unresolved.
    assert_eq!(labels[&flat_id], "flat ${x}");
}

#[test]
fn source_config_is_extracted_with_typed_values_and_ordered_overrides() {
    let parsed = parse(
        "config.d2",
        br#"vars: {
  d2-config: {
    sketch: true
    theme-id: 303
    dark-theme-id: 201
    pad: 42
    center: false
    layout-engine: elk
    theme-overrides: {b1: blue; B2: red}
    dark-theme-overrides: {N1: black}
    data: {
      foo: bar
      number: 17
      enabled: true
      nested: {x: y}
      values: [one; two; {ignored: value}; [three]]
    }
  }
}
a
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let config = compiler::extract_config_checked(&compiler, root)
        .unwrap()
        .expect("source config");
    assert_eq!(config.sketch, Some(true));
    assert_eq!(config.theme_id, Some(303));
    assert_eq!(config.dark_theme_id, Some(201));
    assert_eq!(config.pad, Some(42));
    assert_eq!(config.center, Some(false));
    assert_eq!(config.layout_engine.as_deref(), Some("elk"));
    assert_eq!(config.theme_overrides["B1"], "blue");
    assert_eq!(config.theme_overrides["B2"], "red");
    assert_eq!(config.dark_theme_overrides["N1"], "black");
    assert_eq!(config.data["foo"], serde_json::json!("bar"));
    assert_eq!(config.data["number"], serde_json::json!("17"));
    assert_eq!(config.data["enabled"], serde_json::json!("true"));
    // v0.9.0's d2compiler.compileConfig records non-array composites as an
    // nil []interface{} (JSON null) and includes only scalar array entries.
    assert_eq!(config.data["nested"], serde_json::Value::Null);
    assert_eq!(config.data["values"], serde_json::json!(["one", "two"]));
}

#[test]
fn source_config_resolves_catalog_theme_names_after_substitution() {
    // D2 v0.10.0 d2compiler/render_config_test.go TestThemeConfig.
    let parsed = parse(
        "theme.d2",
        b"vars: {night: Dark Flagship Terrastruct; d2-config: {theme-id: terminal-grayscale; dark-theme-id: ${night}}}",
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
    let config = compiler::extract_config_checked(&compiler, root)
        .unwrap()
        .expect("source config");
    assert_eq!(config.theme_id, Some(301));
    assert_eq!(config.dark_theme_id, Some(201));
}

#[test]
fn source_config_theme_override_validation_matches_v090_rules() {
    let source = br#"vars: {
  d2-config: {
    theme-overrides: {
      B1: potato
      potato: B1
    }
    dark-theme-overrides: {b2: aliceblue; AA4: '#aB3'}
  }
}
a
"#;
    let parsed = parse("colors.d2", source, Some(ParseOptions::default()));
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    assert!(
        compiler.errors.is_empty(),
        "IR diagnostics: {:?}",
        compiler.errors
    );
    let errors: Vec<_> = compiler::extract_config_checked(&compiler, root)
        .unwrap_err()
        .into_iter()
        .map(|error| error.to_string())
        .collect();
    assert_eq!(
        errors,
        [
            "colors.d2:4:7: expected \"B1\" to be a valid named color (\"orange\") or a hex code (\"#f0ff3a\")",
            "colors.d2:5:7: \"potato\" is not a valid theme code",
        ]
    );
}

#[test]
fn lowering_retains_implicit_root_grid_properties() {
    let parsed = parse(
        "root-grid.d2",
        br#"grid-rows: 2
grid-columns: 3
grid-gap: 12
vertical-gap: 8
horizontal-gap: 16
a
b
c
d
e
f
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    assert_eq!(graph.root_grid_rows, Some(2));
    assert_eq!(graph.root_grid_columns, Some(3));
    assert_eq!(graph.root_grid_gap, Some(12.0));
    assert_eq!(graph.root_vertical_gap, Some(8.0));
    assert_eq!(graph.root_horizontal_gap, Some(16.0));
}

#[test]
fn lowering_preserves_column_directed_grid_declaration_order() {
    let parsed = parse(
        "column-grid.d2",
        br#"grid-columns: 2
grid-rows: 2
a
b
c
d
container: {
  grid-columns: 2
  grid-rows: 2
  x
  y
}

"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    assert_eq!(graph.root_grid_row_directed, Some(false));
    let container = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "container").then_some(id))
        .expect("container node");
    assert_eq!(graph.grid_row_directed[container.0 as usize], Some(false));
}

#[test]
fn lowering_grid_axis_order_follows_compile_order() {
    // v0.10.0 d2compiler sets GridRowsFirst from the axis compiled first.
    // Class maps compile before the object's own fields, so a class declared
    // later in the source still supplies the first axis.
    let parsed = parse(
        "class-grid.d2",
        br#"x: {grid-rows: 2; class: g; a; b; c; d; e}
classes: {g: {grid-columns: 3}}
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let grid = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "x").then_some(id))
        .expect("grid node");
    assert_eq!(graph.grid_row_directed[grid.0 as usize], Some(false));
}

#[test]
fn lowering_retains_quoted_reserved_endpoint_spelling() {
    // Upstream d2compiler.TestQuotedReservedObjectID retains both the ID
    // and its default label for a quoted uppercase reserved name.
    let parsed = parse("quoted.d2", br#"Worker -> "WIDTH""#, None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    assert_eq!(graph.nodes().count(), 2);
    let (_, edge) = graph.edges().next().unwrap();
    assert_eq!(graph.nodes[edge.source.0 as usize].external_id, "Worker");
    assert_eq!(graph.nodes[edge.target.0 as usize].external_id, "WIDTH");
    assert_eq!(graph.node_labels[&edge.target], "WIDTH");
}

#[test]
fn mixed_case_graph_properties_keep_quoted_names_literal() {
    // v0.10.0 d2compiler.TestReservedKeyCaseBeforeAndAfterFormat exercises
    // canonical dispatch across the object, style, class, and edge maps.
    let parsed = parse(
        "keywords.d2",
        br##"ClAsSeS: {Panel: {sHaPe: circle}}
Worker: {ClAsS: Panel; StYlE: {StRoKe: blue}; LaBeL.NeAr: outside-top-center}
"STYLE": Caption
Worker -> "STYLE": {LaBeL: uses; TaRgEt-ArRoWhEaD: {ShApE: diamond}}
Anchor
Marker.NeAr: Anchor
"##,
        None,
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let node = |name| {
        graph
            .nodes()
            .find(|(_, node)| node.external_id == name)
            .unwrap()
    };
    let (worker, worker_node) = node("Worker");
    let (literal, _) = node("STYLE");
    let (anchor, _) = node("Anchor");
    let (_, marker) = node("Marker");
    assert_eq!(graph.nodes().count(), 4);
    assert_eq!(worker_node.shape, d2_rs_core::ShapeKind::Circle);
    assert_eq!(
        worker_node.label_position,
        d2_rs_core::LabelPosition::OutsideTopCenter
    );
    assert_eq!(marker.near, Some(anchor));
    assert_eq!(graph.node_labels[&literal], "Caption");
    let (id, edge) = graph.edges().next().unwrap();
    assert_eq!((edge.source, edge.target), (worker, literal));
    assert_eq!(
        graph.edge_labels[id.0 as usize].as_ref().unwrap().text,
        "uses"
    );
    assert_eq!(
        graph.edge_arrowhead_declarations[id.0 as usize]
            .target
            .as_deref(),
        Some("diamond")
    );
}

#[test]
fn mixed_case_vars_holder_supplies_local_bindings() {
    // d2ir.compileSubstitutionsWalk recognizes an unquoted vars holder by keyword.
    let parsed = parse("vars.d2", b"VaRs: {caption: Greeting}\na: ${caption}", None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let [(id, node)] = graph.nodes().collect::<Vec<_>>()[..] else {
        panic!("expected one graph object");
    };
    assert_eq!(node.external_id, "a");
    assert_eq!(graph.node_labels[&id], "Greeting");
}

#[test]
fn scalar_variable_cycles_report_the_closing_reference_once() {
    // d2ir.resolveVariableField reports the substitution that reads an active scalar.
    for (source, diagnostic) in [
        (
            "vars: {a: ${b}; b: ${a}}",
            "vars.d2:1:20: cyclic variable reference \"a\"",
        ),
        (
            r#"vars: {a: "before ${b}"; b: ${a}}; out: ${a}"#,
            "vars.d2:1:29: cyclic variable reference \"a\"",
        ),
        (
            "out: ${b}\nvars: {a: ${b}; b: ${a}}",
            "vars.d2:2:11: cyclic variable reference \"b\"",
        ),
    ] {
        let parsed = parse("vars.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, _) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let [error] = compiler.errors.as_slice() else {
            panic!(
                "expected one diagnostic for {source}: {:?}",
                compiler.errors
            );
        };
        assert_eq!(error.to_string(), diagnostic, "{source}");
    }
}

#[test]
fn forward_scalar_dependencies_use_declaration_scope() {
    // d2ir.declarationScopes keeps template-local and module bindings when a
    // forward dependency is first used through a shadowing scope.
    let source = br#"
dev: {vars: {region: dev}; out: "Deploy ${endpoint}"}
vars: {
  endpoint: api-${region}
  region: west
  service: ${template.name}
  template: {vars: {region: inner}; name: ${region}}
}
base: ${service}
"#;
    let parsed = parse("vars.d2", source, None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    for (path, label) in [("dev.out", "Deploy api-west"), ("base", "inner")] {
        let (id, _) = graph
            .nodes()
            .find(|(_, node)| node.external_id == path)
            .unwrap();
        assert_eq!(graph.node_labels[&id], label);
    }
}

#[test]
fn forward_map_alias_and_spread_use_the_composite_owners_scope() {
    // Upstream d2ir.TestForwardTemplateInsideVariable uses the template
    // before visiting its declaration, with a conflicting scoped binding.
    for value in ["${alias}", "{...${alias}}"] {
        let source = r#"
vars: {
  env: root
  dev: {box: TEMPLATE_USE; vars: {env: dev; alias: ${template}}}
  template: {note: ${env}; nested: {vars: {env: nested}; note: ${env}}}
}
out: ${dev}
"#
        .replace("TEMPLATE_USE", value);
        let parsed = parse("vars.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        for (path, label) in [("out.box.note", "root"), ("out.box.nested.note", "nested")] {
            let (id, _) = graph
                .nodes()
                .find(|(_, node)| node.external_id == path)
                .unwrap();
            assert_eq!(graph.node_labels[&id], label, "{value}");
        }
    }
}

#[test]
fn forward_qualified_lookup_reads_the_nearest_map_after_its_spread() {
    // This is the spread case of d2ir.TestForwardCompositeVariableDependencies.
    let source = br#"
vars: {proxy: {host: outer}}
group: {
  vars: {result: ${proxy.host}; proxy: {...${source}}; source: {host: inner}}
  out: ${result}
}
"#;
    let parsed = parse("vars.d2", source, None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = compiler::lower_graph(&compiler, root).unwrap();
    let (id, _) = graph
        .nodes()
        .find(|(_, node)| node.external_id == "group.out")
        .unwrap();
    assert_eq!(graph.node_labels[&id], "inner");
}

#[test]
fn variable_array_spreads_preserve_source_bindings_and_trailing_elements() {
    // Pinned d2ir.compileArraySubstitutions walks the source before sharing
    // its elements, then resumes at the destination's original tail.
    let source = br#"
group: {
  vars: {kind: LOCAL}
  table: {
    shape: sql_table
    column: int {constraint: [PK; ...${empty}; ...${template}; CHECK; ...${single}; FOREIGN]}
  }
}
vars: {
  kind: UNQ
  empty: []
  template: [...${parts}; NOT NULL]
  parts: [${kind}; FK]
  single: [EXCLUDE]
}
"#;
    let parsed = parse("array-spread.d2", source, None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
    let (graph, _, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &SqlTableProbeMeasurer)
            .unwrap();
    let (table, _) = graph
        .nodes()
        .find(|(_, node)| node.external_id == "group.table")
        .unwrap();
    let constraints = styles[&table].table_target_columns[0]
        .constraint
        .as_deref()
        .unwrap();
    assert_eq!(
        constraints,
        ["PK", "UNQ", "FK", "NOT NULL", "CHECK", "EXCLUDE", "FOREIGN"]
    );
}

#[test]
fn lowering_prefers_nearest_scope_for_relative_edge_endpoints() {
    let parsed = parse(
        "scoped-edge.d2",
        br#"start
Check: {
  start -> Enter
}
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let node_id = |name: &str| {
        graph
            .nodes()
            .find_map(|(id, node)| (node.external_id == name).then_some(id))
            .expect("graph node")
    };
    let check_start = node_id("Check.start");
    let check_enter = node_id("Check.Enter");
    let (_, edge) = graph
        .edges()
        .find(|(_, edge)| edge.source == check_start && edge.target == check_enter)
        .expect("scoped edge");
    assert_eq!(edge.source, check_start);
    assert_eq!(edge.target, check_enter);
}

#[test]
fn lowering_reproduces_go_sort_slice_order_for_equal_wildcard_ranges() {
    let parsed = parse(
        "wildcard-order.d2",
        br#"l: {
  default -> layout -> here
  default: { dagre -- elk -- tala: or }
  default.* -> layout: runs
}
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let names = graph
        .nodes()
        .map(|(_, node)| node.external_id.as_str())
        .collect::<Vec<_>>();
    let edge_names = graph
        .edges()
        .map(|(_, edge)| (names[edge.source.0 as usize], names[edge.target.0 as usize]))
        .collect::<Vec<_>>();
    assert_eq!(
        edge_names,
        vec![
            ("l.default", "l.layout"),
            ("l.layout", "l.here"),
            ("l.default.dagre", "l.default.elk"),
            ("l.default.elk", "l.default.tala"),
            ("l.default.dagre", "l.layout"),
            ("l.default.elk", "l.layout"),
            ("l.default.tala", "l.layout"),
        ]
    );
}

#[test]
fn dagre_node_order_uses_the_first_ast_reference_position() {
    let parsed = parse(
        "-",
        b"container: {\n  first: { label: first }\n  second: two\n  first.child: child\n}\n",
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let order = graph
        .node_order_override
        .iter()
        .map(|id| graph.node(*id).unwrap().external_id.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            "container",
            "container.first",
            "container.second",
            "container.first.child",
        ]
    );
}

// Upstream e2e input, copied from the pinned tree by recipe
// `lang-upstream-e2e-input` (docs/FIXTURES.md).
#[cfg(feature = "oracle-fixtures")]
#[test]
fn dagre_node_order_matches_go_127_mixed_variable_reference_sort() {
    let parsed = parse(
        "grid_label_positions.d2",
        d2_rs_testdata::oracle_fixture_bytes!("tests/fixtures/upstream/grid_label_positions.d2"),
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    let order = graph
        .node_order_override
        .iter()
        .map(|id| graph.node(*id).unwrap().external_id.as_str())
        .collect::<Vec<_>>();
    let blank_t = order.iter().position(|path| *path == "blank_t").unwrap();
    let blank_ot_blank2 = order
        .iter()
        .position(|path| *path == "blank_ot.blank2")
        .unwrap();
    assert!(
        blank_t < blank_ot_blank2,
        "Go 1.27 SortObjectsByAST puts blank_t first via its earlier edge reference: {order:?}"
    );
}

#[test]
fn empty_labels_keep_default_zero_dimensions_and_skip_aspect_fitting() {
    // d2graph.Graph.SetDimensions' empty-label branch precedes SizeToContent.
    for (source, expected) in [
        ("a: \"\" {width: 0; height: 0}", (100.0, 100.0)),
        ("a: \"\" {width: 20; height: 0}", (20.0, 100.0)),
        ("a: \"\" {width: 0; height: 20}", (100.0, 20.0)),
        ("a: \"\" {shape: circle; width: 20}", (20.0, 20.0)),
        (
            "a: \"\" {shape: square; width: 0; height: 0}",
            (100.0, 100.0),
        ),
        ("a: \"\" {shape: oval; width: 1000}", (1000.0, 100.0)),
        ("a: \"\" {shape: person; height: 1000}", (100.0, 1000.0)),
        ("*{width:0}\n*{width:0}\n*{label:\"\"}\na{}", (100.0, 100.0)),
        (
            "classes: {empty: {label: \"\"; width: 0}}\na.class: empty",
            (100.0, 100.0),
        ),
    ] {
        let parsed = parse("-", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{source}: {:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        assert!(
            compiler.errors.is_empty(),
            "{source}: {:?}",
            compiler.errors
        );
        let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
        let (_, node) = graph.nodes().find(|(_, n)| n.external_id == "a").unwrap();
        assert_eq!((node.size.width, node.size.height), expected, "{source}");
    }
}

#[test]
fn explicit_empty_node_label_survives_graph_lowering() {
    let parsed = parse(
        "empty-node-label.d2",
        br#"a: ""
b: {label: ""}
c
"#,
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let graph = compiler::lower_graph_with_measurer(&compiler, root, &ProbeMeasurer).unwrap();
    for (id, node) in graph.nodes() {
        let expected = if node.external_id == "c" { "c" } else { "" };
        assert_eq!(
            graph.node_labels.get(&id).map(String::as_str),
            Some(expected),
            "{}",
            node.external_id
        );
    }
}

#[test]
fn structured_content_keeps_its_minimum_size_with_declared_dimensions() {
    fn size(source: &str) -> Size {
        let parsed = parse("-", source.as_bytes(), Some(ParseOptions::default()));
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, _, _) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer)
                .unwrap();
        graph.nodes().next().unwrap().1.size
    }
    // Go GetDefaultSize removes INNER_LABEL_PADDING for nonzero authored
    // dimensions, but retains the structured content envelope.
    for (content, minimum) in [
        (
            "shape: sql_table; id: int; name: text",
            Size {
                width: 70.0,
                height: 30.0,
            },
        ),
        (
            "shape: class; field: int",
            Size {
                width: 112.0,
                height: 90.0,
            },
        ),
        (
            "label: |go\nhello\n|",
            Size {
                width: 10.0,
                height: 10.0,
            },
        ),
    ] {
        let baseline = size(&format!("a: {{\n{content}\n}}"));
        assert!(baseline.width > 1.0 && baseline.height > 1.0);
        assert_eq!(
            size(&format!("a: {{\n{content}\nwidth: 1; height: 1\n}}")),
            minimum
        );
        assert_eq!(
            size(&format!("a: {{\n{content}\nwidth: 1000; height: 1000\n}}")),
            Size {
                width: 1000.0,
                height: 1000.0
            }
        );
    }
    assert_eq!(
        size("a: {width: 1; height: 1}"),
        Size {
            width: 1.0,
            height: 1.0
        }
    );
}

#[test]
fn lowering_preserves_edges_between_columns_of_the_same_table() {
    let parsed = parse("-", b"users: {shape: sql_table; id: int; parent_id: int}\nusers.id -> users.parent_id: parent\n", Some(ParseOptions::default()));
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, _, _) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &SqlTableProbeMeasurer)
            .unwrap();
    assert_eq!(graph.nodes().len(), 1);
    assert_eq!(graph.edges().len(), 1);
    let (edge_id, edge) = graph.edges().next().unwrap();
    assert_eq!(edge.source, edge.target);
    // Pinned d2graph.addSQLTableColumnIndices assigns column ports on a
    // self-loop; the edge and its label also survive graph lowering.
    assert_eq!(
        graph.edge_table_columns(edge_id),
        d2_rs_core::EdgeTableColumns {
            source: Some(0),
            target: Some(1),
        }
    );
    assert_eq!(graph.edge_label(edge_id).unwrap().text, "parent");
}

#[test]
fn lowering_truncates_class_member_edges_to_the_class_object() {
    let parsed = parse(
        "-",
        b"record: {shape: class; id: int; parent: Record; id -> parent: relation}\n",
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let (graph, _, _) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer).unwrap();
    assert_eq!(graph.nodes().len(), 1);
    assert_eq!(graph.edges().len(), 1);
    let (edge_id, edge) = graph.edges().next().unwrap();
    assert_eq!(edge.source, edge.target);
    assert_eq!(
        graph.edge_table_columns(edge_id),
        d2_rs_core::EdgeTableColumns {
            source: None,
            target: None
        }
    );
    assert_eq!(graph.edge_label(edge_id).unwrap().text, "relation");
}

#[test]
fn structured_member_resolution_preserves_quoted_path_components() {
    for shape in ["class", "sql_table"] {
        let source = format!(
            "\"rec.ord\": {{shape: {shape}; \"i.d\": int; parent: int}}\n\"rec.ord\".\"i.d\" -> \"rec.ord\".parent\n"
        );
        let parsed = parse("-", source.as_bytes(), Some(ParseOptions::default()));
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, _, _) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer)
                .unwrap();
        assert_eq!(graph.nodes().len(), 1);
        assert_eq!(graph.edges().len(), 1);
        let (id, edge) = graph.edges().next().unwrap();
        assert_eq!(edge.source, edge.target);
        let columns = graph.edge_table_columns(id);
        // Quoting preserves object identity. Only SQL tables receive member
        // ports, including on self-loops (d2graph.addSQLTableColumnIndices).
        let expected = (shape == "sql_table").then_some((0, 1));
        assert_eq!(columns.source, expected.map(|ports| ports.0));
        assert_eq!(columns.target, expected.map(|ports| ports.1));
    }
}

#[test]
fn structured_headers_keep_inner_label_padding_when_they_determine_width() {
    struct HeaderMeasurer;
    impl compiler::GraphMeasurer for HeaderMeasurer {
        fn measure(&self, label: &str) -> Size {
            Size {
                width: label.chars().count() as f64 * 10.0,
                height: 10.0,
            }
        }
    }
    for (shape, compartment_padding) in [("class", 100.0), ("sql_table", 20.0)] {
        let source = format!("a: {{shape: {shape}; label: a_very_long_header; x: int}}\n");
        let parsed = parse("-", source.as_bytes(), Some(ParseOptions::default()));
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, _, _) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &HeaderMeasurer)
                .unwrap();
        let (_, node) = graph.nodes().next().unwrap();
        assert_eq!(
            node.size.width,
            node.label_size.unwrap().width + 5.0 + compartment_padding
        );
    }
}

#[test]
fn structured_members_resolve_in_the_nearest_lexical_scope() {
    for shape in ["sql_table", "class"] {
        let source = format!(
            "table: {{id}}\nouter: {{table: {{shape: {shape}; id: int}}; sink; table.id -> sink: local}}\n"
        );
        let parsed = parse("-", source.as_bytes(), Some(ParseOptions::default()));
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let (graph, _, _) =
            compiler::lower_graph_with_measurer_and_labels(&compiler, root, &ProbeMeasurer)
                .unwrap();
        assert_eq!(graph.edges().len(), 1);
        let (id, edge) = graph.edges().next().unwrap();
        assert_eq!(graph.node(edge.source).unwrap().external_id, "outer.table");
        assert_eq!(graph.node(edge.target).unwrap().external_id, "outer.sink");
        assert_eq!(
            graph.edge_table_columns(id).source,
            (shape == "sql_table").then_some(0)
        );
    }
}

#[test]
fn explicit_false_bold_changes_target_style_but_keeps_source_measurement_default() {
    struct StyledProbe(std::cell::RefCell<Vec<bool>>);
    impl compiler::GraphMeasurer for StyledProbe {
        fn measure(&self, _: &str) -> Size {
            Size {
                width: 10.0,
                height: 10.0,
            }
        }
        fn measure_styled_label_at_size(&self, _: &str, _: u32, bold: bool, _: bool) -> Size {
            self.0.borrow_mut().push(bold);
            self.measure("")
        }
    }
    let parsed = parse(
        "-",
        b"a: label { style.bold: false }",
        Some(ParseOptions::default()),
    );
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(parsed.map),
        compiler::CompileOptions::default(),
    )
    .unwrap();
    let measurer = StyledProbe(std::cell::RefCell::new(Vec::new()));
    let (graph, _, styles) =
        compiler::lower_graph_with_measurer_and_labels(&compiler, root, &measurer).unwrap();
    let id = graph
        .nodes()
        .find_map(|(id, node)| (node.external_id == "a").then_some(id))
        .unwrap();
    assert!(!styles[&id].bold);
    assert!(!measurer.0.borrow().is_empty());
    assert!(measurer.0.borrow().iter().all(|bold| *bold));
}

#[test]
fn boolean_spellings_keep_source_measurement_and_export_stages_independent() {
    use std::cell::RefCell;
    struct StyledProbe(RefCell<Vec<(String, bool, bool)>>);
    impl compiler::GraphMeasurer for StyledProbe {
        fn measure(&self, _label: &str) -> Size {
            Size {
                width: 40.0,
                height: 20.0,
            }
        }
        fn measure_styled_label_at_size(
            &self,
            label: &str,
            _size: u32,
            bold: bool,
            italic: bool,
        ) -> Size {
            self.0.borrow_mut().push((label.to_owned(), bold, italic));
            self.measure(label)
        }
    }
    // Object.Text tests literal true; Edge.Text and exporter.applyStyles use
    // ParseBool. A later export face must not change the measured label box.
    let source = b"n: Node boolean {shape: text; style.bold: 1; style.italic: 1; style.underline: 1}\na -> b: Edge boolean {style.bold: 1; style.italic: 0; style.underline: 1}\nc: {style.3d: 1; style.multiple: 1}\n";
    let parsed = parse("boolean-stages.d2", source, None);
    assert!(parsed.error.is_none());
    let (compiled, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    let probe = StyledProbe(RefCell::new(Vec::new()));
    let lowered = compiler::lower_graph_with_measurer_and_labels(&compiled, root, &probe).unwrap();
    assert!(
        probe
            .0
            .borrow()
            .contains(&("Node boolean".into(), false, false))
    );
    assert!(
        probe
            .0
            .borrow()
            .contains(&("Edge boolean".into(), true, true))
    );
    let n = lowered
        .0
        .nodes()
        .find(|(_, n)| n.external_id == "n")
        .unwrap()
        .0;
    let style = &lowered.2[&n];
    assert!(style.bold && style.italic && style.underline);
    let c = lowered
        .0
        .nodes()
        .find(|(_, n)| n.external_id == "c")
        .unwrap()
        .1;
    assert!(c.is_3d && c.is_multiple);
    let edge = lowered.0.edges().next().unwrap().0;
    assert!(lowered.0.edge_label_bold(edge));
    assert_eq!(lowered.0.edge_style(edge).italic.as_deref(), Some("0"));
    assert_eq!(lowered.0.edge_style(edge).underline.as_deref(), Some("1"));
}

// Original Go v0.9.0 Object.SizeToContent applies authored dimensions before
// LimitAR. Measurements are captured with the pinned bundled fonts.
#[test]
#[cfg(feature = "oracle-fixtures")]
fn authored_shape_dimensions_follow_source_aspect_order_and_shape_case() {
    let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/authored-shape-sizing-v090.json"
    ))
    .unwrap();
    for row in rows.as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        let parsed = parse("fixture.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{input}: {:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let node = graph
            .nodes()
            .find(|(_, node)| node.external_id == "a")
            .unwrap()
            .1;
        assert_eq!(node.size.width, row["width"].as_f64().unwrap(), "{input}");
        assert_eq!(node.size.height, row["height"].as_f64().unwrap(), "{input}");
        if node.fixed_width || node.fixed_height {
            assert_eq!(node.declared_size, Some(node.size), "{input}");
        }
    }
}

#[test]
#[cfg(feature = "oracle-fixtures")]
fn sequence_default_shapes_and_language_measurement_match_source() {
    let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/sequence-default-shapes-v090.json"
    ))
    .unwrap();
    for row in rows.as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        let parsed = parse("fixture.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{input}: {:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let node = graph
            .nodes()
            .find(|(_, node)| node.external_id == row["id"].as_str().unwrap())
            .unwrap()
            .1;
        assert_eq!(node.size.width, row["width"].as_f64().unwrap(), "{input}");
        assert_eq!(node.size.height, row["height"].as_f64().unwrap(), "{input}");
        assert_eq!(
            serde_json::to_value(node.shape).unwrap(),
            row["shape"],
            "{input}"
        );
        let label = node.label_size.unwrap();
        assert_eq!(label.width, row["label_width"].as_f64().unwrap(), "{input}");
        assert_eq!(
            label.height,
            row["label_height"].as_f64().unwrap(),
            "{input}"
        );
    }
}

#[test]
fn sequence_edges_resolve_actors_again_after_fields_are_compiled() {
    // d2compiler.compileMap compiles fields before edges. Connect then calls
    // ensureChildEdge/EnsureChild again for every path component, so a later
    // actor declaration can redirect a message while retaining the old span.
    // Source: pinned d2compiler/compile.go and d2graph/d2graph.go.
    for (source, target, retained) in [
        (
            "shape: sequence_diagram\nr: {}\nr -> m.a\na -> b",
            "a",
            true,
        ),
        (
            "shape: sequence_diagram\na -> b\nr: {}\nr -> m.a",
            "a",
            false,
        ),
        (
            "shape: sequence_diagram\nr: {}\nr -> m.a\nx -> b",
            "m.a",
            true,
        ),
        (
            "shape: sequence_diagram\nr: {}\nr -> a.a\na -> b",
            "a.a",
            true,
        ),
        (
            "shape: sequence_diagram\nr: {}\nr -> m.a.x\na -> b",
            "a.x",
            true,
        ),
        ("r: {}\nr -> m.a\na -> b", "m.a", true),
    ] {
        let parsed = parse("sequence-endpoints.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let message = graph
            .edges()
            .find(|(_, edge)| graph.node(edge.source).unwrap().external_id == "r")
            .unwrap()
            .1;
        assert_eq!(
            graph.node(message.target).unwrap().external_id,
            target,
            "{source}"
        );
        assert_eq!(
            graph
                .nodes()
                .any(|(_, node)| node.external_id == "m.a" || node.external_id == "a.a"),
            retained,
            "{source}"
        );
    }

    // Each EnsureChild call materializes its own missing child. A following
    // actor redirect does not remove the intermediate object, and newObject
    // does not copy references from the original lexical span.
    for (suffix, target, children) in [
        ("", "a.x.y", vec!["a.x", "a.x.y"]),
        ("\ny -> b", "y", vec!["a.x"]),
    ] {
        let source = format!("shape: sequence_diagram\nr: {{}}\nr -> m.a.x.y\na -> b{suffix}");
        let parsed = parse("sequence-endpoints.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let message = graph.edges().next().unwrap().1;
        assert_eq!(graph.node(message.target).unwrap().external_id, target);
        let created = graph
            .nodes()
            .filter(|(_, node)| node.external_id.starts_with("a."))
            .map(|(id, node)| {
                let (parent, _) = node.external_id.rsplit_once('.').unwrap();
                assert_eq!(
                    graph.node(node.parent.unwrap()).unwrap().external_id,
                    parent
                );
                assert!(graph.hierarchy_children_order[&node.parent].contains(&id));
                assert!(!graph.sequence_has_edge_reference(id));
                node.external_id.as_str()
            })
            .collect::<Vec<_>>();
        assert_eq!(created, children, "{source}");
    }
}

#[test]
#[cfg(feature = "oracle-fixtures")]
fn connection_block_tags_override_order_and_measurement_match_original() {
    let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/connection-label-language-v090.json"
    ))
    .unwrap();
    for row in rows.as_array().unwrap() {
        let input = row["input"].as_str().unwrap();
        let parsed = parse("fixture.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{input}: {:?}", parsed.error);
        let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
        let graph = compiler::lower_graph(&compiler, root).unwrap();
        let label = graph.edge_label(d2_rs_core::EdgeId(0)).unwrap();
        assert_eq!(label.text, row["text"].as_str().unwrap(), "{input}");
        assert_eq!(
            label.size.width,
            row["size"]["width"].as_f64().unwrap(),
            "{input}"
        );
        assert_eq!(
            label.size.height,
            row["size"]["height"].as_f64().unwrap(),
            "{input}"
        );
        assert_eq!(
            graph
                .edge_style(d2_rs_core::EdgeId(0))
                .language
                .as_deref()
                .unwrap_or(""),
            row["language"].as_str().unwrap(),
            "{input}"
        );
    }
}

#[test]
#[cfg(feature = "oracle-fixtures")]
fn original_go_config_data_nil_composites_and_formatted_scalars_match() {
    let requests: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/config-data-inputs-v090.json")).unwrap();
    let expected: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/config-data-source-v090.json"
    ))
    .unwrap();
    assert_eq!(requests.len(), 8);
    assert_eq!(expected.len(), 8);
    for (request, source) in requests.iter().zip(&expected) {
        assert_eq!(request["name"], source["name"]);
        let parsed = parse(
            "config.d2",
            request["source"].as_str().unwrap().as_bytes(),
            Some(ParseOptions::default()),
        );
        assert!(
            parsed.error.is_none(),
            "{}: {:?}",
            request["name"],
            parsed.error
        );
        let (compiler, root) = compiler::compile_ir_with_options(
            Shared::new(parsed.map),
            compiler::CompileOptions::default(),
        )
        .unwrap();
        let config = compiler::extract_config_checked(&compiler, root)
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::to_value(&config.data).unwrap(),
            source["data"],
            "{}",
            request["name"]
        );
    }
}
