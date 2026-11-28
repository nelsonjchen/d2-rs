// SPDX-License-Identifier: MPL-2.0
use d2_rs_core::{Graph, LayoutOptions, Point, Rect, ast::Shared};
use d2_rs_elk::{
    ElkGraph, ElkOptions, ElkPoint, LayeringError, codec::graph_to_elk_graph, layout,
    layout_elk_graph_with_force_pipeline, layout_elk_graph_with_mrtree_pipeline,
    layout_elk_graph_with_stress_pipeline,
};
use d2_rs_language::{compiler, parse};
use serde_json::json;

fn compile(source: &str) -> Graph {
    let parsed = parse("main.d2", source.as_bytes(), None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    let (compiler, root) = compiler::compile_ir(Shared::new(parsed.map)).unwrap();
    assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
    compiler::lower_graph(&compiler, root).unwrap()
}

fn crosses_interior(rect: Rect, start: Point, end: Point) -> bool {
    let mut lo: f64 = 0.;
    let mut hi: f64 = 1.;
    for (a, b, min, max) in [
        (
            start.x,
            end.x,
            rect.origin.x + 1.,
            rect.origin.x + rect.size.width - 1.,
        ),
        (
            start.y,
            end.y,
            rect.origin.y + 1.,
            rect.origin.y + rect.size.height - 1.,
        ),
    ] {
        let delta = b - a;
        if delta == 0. {
            if a < min || a > max {
                return false;
            }
        } else {
            let first = (min - a) / delta;
            let last = (max - a) / delta;
            lo = lo.max(first.min(last));
            hi = hi.min(first.max(last));
            if lo > hi {
                return false;
            }
        }
    }
    true
}

#[test]
fn non_layered_native_loops_reserve_padding_and_keep_their_port_anchor() {
    // elk-go v0.3.2 LayoutJSON gives the same footprint and sections in
    // all three providers for this graph, with and without the opt-in.
    let input = json!({
        "id": "root",
        "layoutOptions": {
            "elkgo.routeSelfLoops": true,
            "org.eclipse.elk.padding": "[top=10,left=10,bottom=10,right=10]",
            "elk.omitNodeMicroLayout": true,
        },
        "children": [{
            "id": "n", "width": 60, "height": 45,
            "ports": [{
                "id": "p", "width": 4, "height": 4, "x": -2, "y": 13,
                "layoutOptions": {"elk.port.side": "WEST"},
            }],
        }],
        "edges": [
            {"id": "a", "sources": ["p"], "targets": ["p"], "labels": [{"text": "long", "width": 20, "height": 8}]},
            {"id": "b", "sources": ["n"], "targets": ["n"], "labels": [{"text": "second", "width": 24, "height": 10}]},
        ],
    });
    let options = ElkOptions::default();
    type Provider = fn(&mut ElkGraph, ElkOptions) -> Result<(), LayeringError>;
    let providers: [(&str, Provider); 3] = [
        ("force", layout_elk_graph_with_force_pipeline),
        ("stress", layout_elk_graph_with_stress_pipeline),
        ("mrtree", layout_elk_graph_with_mrtree_pipeline),
    ];
    for (algorithm, provider) in providers {
        let mut graph: ElkGraph = serde_json::from_value(input.clone()).unwrap();
        graph.layout_options["elk.algorithm"] = json!(algorithm);
        provider(&mut graph, options).unwrap();
        assert_eq!((graph.width, graph.height), (Some(144.0), Some(65.0)));
        let [a, b] = graph.edges.as_slice() else {
            panic!("expected two self-loops");
        };
        let section = &a.sections[0];
        assert_eq!(section.incoming_shape.as_deref(), Some("p"));
        assert_eq!(section.outgoing_shape.as_deref(), Some("p"));
        assert_eq!((section.start.x, section.start.y), (40.0, 25.0));
        assert_eq!((section.end.x, section.end.y), (40.0, 25.0));
        assert_eq!(
            section.bends.iter().map(|p| (p.x, p.y)).collect::<Vec<_>>(),
            [(20.0, 25.0), (20.0, 35.0), (40.0, 35.0)]
        );
        assert_eq!((a.labels[0].x, a.labels[0].y), (10.0, 31.0));
        assert_eq!((b.labels[0].x, b.labels[0].y), (110.0, 27.5));

        graph.layout_options["org.eclipse.elk.padding"] =
            json!("[top=20,left=20,bottom=20,right=20]");
        graph.edges[0]
            .junction_points
            .push(ElkPoint { x: 20.0, y: 25.0 });
        provider(&mut graph, options).unwrap();
        assert_eq!((graph.width, graph.height), (Some(164.0), Some(85.0)));
        let edge = &graph.edges[0];
        let start = edge.sections[0].start;
        let junction = edge.junction_points[0];
        assert_eq!((start.x, start.y), (50.0, 35.0));
        assert_eq!((junction.x, junction.y), (30.0, 35.0));
        assert_eq!((edge.labels[0].x, edge.labels[0].y), (20.0, 41.0));

        let mut fixed: ElkGraph = serde_json::from_value(input.clone()).unwrap();
        fixed.width = Some(65.0);
        fixed.height = Some(65.0);
        fixed.layout_options["elk.nodeSize.fixedGraphSize"] = json!(true);
        let err = provider(&mut fixed, options).unwrap_err();
        assert_eq!(
            err.to_string(),
            format!(
                "layout algorithm org.eclipse.elk.{algorithm}: self-loop layout with padding requires 144.00 x 65.00, exceeding fixed parent \"root\" (65.00 x 65.00)"
            )
        );

        let mut disabled: ElkGraph = serde_json::from_value(input.clone()).unwrap();
        disabled.layout_options["elkgo.routeSelfLoops"] = json!(false);
        provider(&mut disabled, options).unwrap();
        assert_eq!((disabled.width, disabled.height), (Some(80.0), Some(65.0)));
        assert!(disabled.edges.iter().all(|edge| edge.sections.is_empty()));
    }
}

#[test]
fn compound_sections_restore_original_ports_and_container_coordinates() {
    // elk-go v0.3.2 LayoutJSON: the root provider places the two sibling
    // subtrees. It then routes the boundary edge in root coordinates and
    // the ancestor edge in the container's own frame.
    let input = json!({
        "id": "root",
        "layoutOptions": {
            "elk.algorithm": "mrtree",
            "elkgo.routeCrossContainerEdges": true,
            "elk.omitNodeMicroLayout": true,
            "elk.padding": "[top=10,left=10,bottom=10,right=10]",
        },
        "children": [
            {"id": "outside", "width": 50, "height": 30},
            {
                "id": "container", "width": 80, "height": 60,
                "layoutOptions": {"elk.algorithm": "fixed", "elk.nodeSize.fixedGraphSize": true},
                "children": [{
                    "id": "inside", "x": 20, "y": 20, "width": 40, "height": 20,
                    "ports": [{
                        "id": "port", "x": 2, "y": 4, "width": 4, "height": 4,
                        "layoutOptions": {"elk.port.side": "WEST"},
                    }],
                }],
            },
            {"id": "island", "width": 20, "height": 20},
        ],
        "edges": [
            {
                "id": "boundary", "sources": ["outside"], "targets": ["port"],
                "labels": [{"text": "route", "width": 18, "height": 8}],
            },
            {"id": "ancestor", "sources": ["container"], "targets": ["inside"]},
        ],
    });
    let mut graph: ElkGraph = serde_json::from_value(input.clone()).unwrap();
    layout_elk_graph_with_mrtree_pipeline(&mut graph, ElkOptions::default()).unwrap();
    assert_eq!((graph.width, graph.height), (Some(170.0), Some(115.0)));
    let [boundary, ancestor] = graph.edges.as_slice() else {
        panic!("expected both authored edges");
    };
    let points = |edge: &d2_rs_elk::ElkEdge| {
        let section = &edge.sections[0];
        std::iter::once(&section.start)
            .chain(&section.bends)
            .chain(std::iter::once(&section.end))
            .map(|p| (p.x, p.y))
            .collect::<Vec<_>>()
    };
    assert_eq!(boundary.sources, ["outside"]);
    assert_eq!(boundary.targets, ["port"]);
    assert_eq!(boundary.container, "root");
    assert_eq!(boundary.sections[0].outgoing_shape.as_deref(), Some("port"));
    assert_eq!(
        points(boundary),
        [(50., 40.), (50., 56.), (14., 56.), (14., 86.), (34., 86.)]
    );
    assert_eq!((boundary.labels[0].x, boundary.labels[0].y), (6.0, 52.0));
    assert_eq!(ancestor.container, "container");
    assert_eq!(
        points(ancestor),
        [
            (0., 30.),
            (16., 30.),
            (16., 44.),
            (4., 44.),
            (4., 30.),
            (20., 30.)
        ]
    );

    let mut disabled: ElkGraph = serde_json::from_value(input).unwrap();
    disabled.layout_options["elkgo.routeCrossContainerEdges"] = json!(false);
    layout_elk_graph_with_mrtree_pipeline(&mut disabled, ElkOptions::default()).unwrap();
    assert!(disabled.edges.iter().all(|edge| edge.sections.is_empty()));
}

#[test]
fn layered_hierarchy_root_aligns_nodes_and_edge_sections_to_minimum_size() {
    // The v0.3.2 hierarchical resizer applies alignment in the internal
    // direction. The transferrer then enforces the model's minimum again.
    let mut graph: ElkGraph = serde_json::from_value(json!({
        "id": "root",
        "layoutOptions": {
            "elk.direction": "UP",
            "elk.hierarchyHandling": "INCLUDE_CHILDREN",
            "elk.nodeSize.constraints": "MINIMUM_SIZE",
            "elk.nodeSize.minimum": "(210, 250)",
            "elk.contentAlignment": "H_CENTER V_CENTER",
            "elk.padding": "[top=10,left=11,bottom=13,right=14]",
            "elk.layered.spacing.nodeNodeBetweenLayers": 20,
        },
        "children": [
            {"id": "n", "width": 50, "height": 30},
            {"id": "m", "width": 30, "height": 20},
        ],
        "edges": [{"id": "e", "sources": ["n"], "targets": ["m"]}],
    }))
    .unwrap();
    d2_rs_elk::layout_elk_graph_with_layered_pipeline(&mut graph, ElkOptions::default()).unwrap();
    assert_eq!((graph.width, graph.height), (Some(250.0), Some(250.0)));
    assert_eq!((graph.children[0].x, graph.children[0].y), (98.5, 108.5));
    assert_eq!((graph.children[1].x, graph.children[1].y), (108.5, 68.5));
    let section = &graph.edges[0].sections[0];
    assert_eq!((section.start.x, section.start.y), (123.5, 108.5));
    assert_eq!((section.end.x, section.end.y), (123.5, 88.5));
}

// f3da1baea TestMrTreeRoutesAvoidShapes, using measured D2 input.
#[test]
fn mr_tree_routes_avoid_shapes() {
    for direction in ["right", "left", "down", "up"] {
        for order in ["dfs", "bfs"] {
            let source = format!(
                "direction: {direction}\nvars: {{d2-config: {{data: {{elk-algorithm: mrtree; elk-mrtreeSearchOrder: {order}}}}}}}\nRoot -> API -> Cache -> Store\nRoot -> Store\nRoot -> Web\n"
            );
            let graph = compile(&source);
            assert_eq!(graph.d2_config_data["elk-algorithm"], "mrtree");
            assert_eq!(graph.d2_config_data["elk-mrtreeSearchOrder"], order);
            let result = layout(&graph, &LayoutOptions::default()).unwrap();
            for (id, edge) in graph.edges() {
                let route = &result.routes[&id];
                assert!(route.len() >= 2);
                let contains = |node, p: Point| {
                    let rect = result.boxes[&node];
                    p.x >= rect.origin.x
                        && p.x <= rect.origin.x + rect.size.width
                        && p.y >= rect.origin.y
                        && p.y <= rect.origin.y + rect.size.height
                };
                assert!(
                    !contains(edge.source, route[1]),
                    "{direction}/{order}/{id:?}"
                );
                assert!(
                    !contains(edge.target, route[route.len() - 2]),
                    "{direction}/{order}/{id:?}"
                );
                for pair in route.windows(2) {
                    assert_ne!(pair[0], pair[1]);
                    for (node, obj) in graph.nodes() {
                        assert!(
                            !crosses_interior(result.boxes[&node], pair[0], pair[1]),
                            "{direction}/{order}/{id:?} {pair:?} crosses {} {:?}",
                            obj.external_id,
                            result.boxes[&node]
                        );
                    }
                }
            }
        }
    }
}

// e1922797b: d2elklayout.Layout uppercases the object property on every node.
#[test]
fn authored_layer_constraint_reaches_wire_and_changes_layout() {
    let baseline = compile("direction: right\na -> b -> c\n");
    let ordinary = layout(&baseline, &LayoutOptions::default()).unwrap();
    for constraint in ["fIrSt", "lAsT"] {
        let graph = compile(&format!(
            "direction: right\na -> b -> c\nb.elk-layer-constraint: {constraint}\n"
        ));
        assert_eq!(
            graph
                .nodes
                .iter()
                .find(|n| n.external_id == "b")
                .unwrap()
                .elk_layer_constraint,
            constraint.to_uppercase()
        );
        let wire = graph_to_elk_graph(&graph, &graph.node_labels, ElkOptions::default());
        let b = wire.children.iter().find(|n| n.id == "b").unwrap();
        assert_eq!(
            b.layout_options.as_ref().unwrap()["elk.layered.layering.layerConstraint"],
            constraint.to_uppercase()
        );
        let result = layout(&graph, &LayoutOptions::default()).unwrap();
        let b_id = graph.nodes().find(|(_, n)| n.external_id == "b").unwrap().0;
        let bx = result.boxes[&b_id].origin.x;
        for (id, _) in graph.nodes() {
            if constraint.eq_ignore_ascii_case("first") {
                assert!(bx <= result.boxes[&id].origin.x);
            } else {
                assert!(bx >= result.boxes[&id].origin.x);
            }
        }
        assert_ne!(result.boxes, ordinary.boxes);
    }
}

#[test]
fn authored_container_layer_constraint_reaches_wire() {
    let graph = compile("a: {child}\na.elk-layer-constraint: last\nb -> a\n");
    let wire = graph_to_elk_graph(&graph, &graph.node_labels, ElkOptions::default());
    let a = wire.children.iter().find(|n| n.id == "a").unwrap();
    assert!(!a.children.is_empty());
    assert_eq!(
        a.layout_options.as_ref().unwrap()["elk.layered.layering.layerConstraint"],
        "LAST"
    );
}

// elk-go 8b285820520e p3order/TestModelOrderBarycenterKeepsRealNodeOrder:
// model order wins over the opposing barycenters of crossed edges.
#[test]
fn forced_model_order_preserves_authored_nodes_across_crossings() {
    for direction in ["right", "down", "left", "up"] {
        let graph = compile(&format!(
            "direction: {direction}\nvars: {{d2-config: {{data: {{elk-forceNodeModelOrder: true}}}}}}\na\nb\nc\nd\na -> d\nb -> c\n"
        ));
        let result = layout(&graph, &LayoutOptions::default()).unwrap();
        let cross_position = |name: &str| {
            let id = graph
                .nodes()
                .find(|(_, n)| n.external_id == name)
                .unwrap()
                .0;
            let rect = result.boxes[&id];
            if direction == "right" || direction == "left" {
                rect.origin.y
            } else {
                rect.origin.x
            }
        };
        assert!(
            cross_position("a") < cross_position("b"),
            "{direction}: a before b"
        );
        assert!(
            cross_position("c") < cross_position("d"),
            "{direction}: c before d"
        );
        assert_eq!(result.routes.len(), 2);
    }
}

// elk-go configurator.go + p5edges/orthogonal_edge_router.go: feedback ports
// retain the original flow sides even when P1 reverses an edge in the cycle.
#[test]
fn feedback_edges_keep_forward_endpoint_approaches() {
    for direction in ["right", "down", "left", "up"] {
        for body in ["a -> b -> c -> a", "container: {a -> b -> c -> a}"] {
            let graph = compile(&format!(
                "direction: {direction}\nvars: {{d2-config: {{data: {{elk-feedbackEdges: true}}}}}}\n{body}\n"
            ));
            let result = layout(&graph, &LayoutOptions::default()).unwrap();
            for route in result.routes.values() {
                let along = |p: Point| match direction {
                    "right" => p.x,
                    "left" => -p.x,
                    "down" => p.y,
                    _ => -p.y,
                };
                assert!(along(route[1]) > along(route[0]), "{direction}: {route:?}");
                let end = route.len() - 1;
                assert!(
                    along(route[end]) > along(route[end - 1]),
                    "{direction}: {route:?}"
                );
                for pair in route.windows(2) {
                    assert!(pair[0].x == pair[1].x || pair[0].y == pair[1].y);
                }
            }
            assert_eq!(result.routes.len(), 3);
        }
    }
}

#[test]
fn layered_wrapping_routes_d2_paths_in_all_directions() {
    for strategy in ["single_edge", "multi_edge"] {
        for direction in ["right", "left", "down", "up"] {
            let body = (0..11)
                .map(|i| format!("n{i} -> n{}\n", i + 1))
                .collect::<String>();
            let ordinary = compile(&format!("direction: {direction}\n{body}"));
            let wrapped = compile(&format!(
                "direction: {direction}\nvars: {{d2-config: {{data: {{elk-wrappingStrategy: {strategy}}}}}}}\n{body}"
            ));
            let baseline = layout(&ordinary, &LayoutOptions::default()).unwrap();
            let result = layout(&wrapped, &LayoutOptions::default()).unwrap();
            assert_eq!(result.boxes.len(), 12);
            assert_eq!(result.routes.len(), 11);
            let first = wrapped
                .nodes()
                .find(|(_, n)| n.external_id == "n0")
                .unwrap()
                .0;
            let last = wrapped
                .nodes()
                .find(|(_, n)| n.external_id == "n11")
                .unwrap()
                .0;
            let distance = |boxes: &std::collections::BTreeMap<_, Rect>| {
                let a = boxes[&first].origin;
                let b = boxes[&last].origin;
                if matches!(direction, "right" | "left") {
                    (a.x - b.x).abs()
                } else {
                    (a.y - b.y).abs()
                }
            };
            assert!(
                distance(&result.boxes) < distance(&baseline.boxes),
                "{direction}"
            );
            for route in result.routes.values() {
                assert!(route.len() >= 2);
                assert!(route.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
                for pair in route.windows(2) {
                    assert!(
                        pair[0].x == pair[1].x || pair[0].y == pair[1].y,
                        "{direction}: {pair:?}"
                    );
                }
            }
        }
    }
}

// The public LayoutJSON loop probe documented in ELK-WIRE.md. Dimensions are
// from pinned elk-go 8b285820520e; inventories and every route are also checked.
#[test]
fn wrapping_loop_probe_matches_pinned_go_dimensions() {
    use d2_rs_elk::{ElkGraph, layout_elk_graph_with_layered_pipeline};
    use serde_json::json;
    for (strategy, expected) in [("SINGLE_EDGE", (964., 75.)), ("MULTI_EDGE", (394., 258.))] {
        let mut graph: ElkGraph = serde_json::from_value(json!({
            "id": "root",
            "layoutOptions": {
                "elk.algorithm": "layered", "elk.direction": "RIGHT",
                "elk.layered.wrapping.strategy": strategy,
                "elk.layered.considerModelOrder.strategy": "NODES_AND_EDGES",
                "elk.layered.cycleBreaking.strategy": "GREEDY_MODEL_ORDER",
                "elk.layered.thoroughness": 8
            },
            "children": (0..12).map(|i| json!({"id": format!("n{i}"), "width": 60., "height": 40.})).collect::<Vec<_>>(),
            "edges": (0..12).map(|i| json!({"id": format!("e{i}"), "sources": [format!("n{i}")], "targets": [format!("n{}", (i+1)%12)]})).collect::<Vec<_>>()
        })).unwrap();
        layout_elk_graph_with_layered_pipeline(
            &mut graph,
            ElkOptions {
                node_spacing: 20.,
                edge_node_spacing: 10.,
                ..ElkOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            (graph.width.unwrap(), graph.height.unwrap()),
            expected,
            "{strategy}"
        );
        assert_eq!(graph.children.len(), 12);
        assert_eq!(graph.edges.len(), 12);
        for edge in graph.edges {
            assert!(!edge.sections.is_empty(), "{strategy}/{}", edge.id);
            for section in edge.sections {
                let mut points = vec![section.start];
                points.extend(section.bends);
                points.push(section.end);
                for pair in points.windows(2) {
                    assert!(pair[0].x.is_finite() && pair[0].y.is_finite());
                    assert!(
                        pair[0].x == pair[1].x || pair[0].y == pair[1].y,
                        "{strategy}/{}: {pair:?}",
                        edge.id
                    );
                }
            }
        }
    }
}

#[test]
fn wrapping_nested_scopes_restore_cycle_and_label_routes() {
    use d2_rs_elk::layout_elk_graph_with_layered_pipeline;
    for with_labels in [false, true] {
        for strategy in ["SINGLE_EDGE", "MULTI_EDGE"] {
            for direction in ["right", "left", "down", "up"] {
                let chain = (0..11)
                    .map(|i| format!("n{i} -> n{}: step\n", i + 1))
                    .collect::<String>();
                let source =
                    format!("direction: {direction}\ng: {{\n{chain}\nn11 -> n0: return\n}}\n");
                let source = if with_labels {
                    source
                } else {
                    source.replace(": step", "").replace(": return", "")
                };
                let d2_graph = compile(&source);
                let mut graph =
                    graph_to_elk_graph(&d2_graph, &d2_graph.node_labels, ElkOptions::default());
                let container = graph
                    .children
                    .iter_mut()
                    .find(|n| !n.children.is_empty())
                    .unwrap();
                container
                    .layout_options
                    .get_or_insert_with(|| serde_json::json!({}))["elk.layered.wrapping.strategy"] =
                    strategy.into();
                let result =
                    layout_elk_graph_with_layered_pipeline(&mut graph, ElkOptions::default());
                // Center-label switching retires the node-start segment of the
                // horizontal chains' breaking points; the v0.10.0 release
                // (elk-go v0.3.2) crashes on the nil source at
                // breaking_point_remover.go:91 for these inputs and lays out
                // the vertical ones.
                if strategy == "MULTI_EDGE" && with_labels && matches!(direction, "right" | "left")
                {
                    assert!(
                        result
                            .unwrap_err()
                            .to_string()
                            .contains("breaking point node-start edge")
                    );
                    continue;
                }
                result.unwrap();
                let container = graph
                    .children
                    .iter()
                    .find(|n| !n.children.is_empty())
                    .unwrap();
                assert_eq!(container.children.len(), 12);
                let edges = graph
                    .edges
                    .iter()
                    .chain(container.edges.iter())
                    .collect::<Vec<_>>();
                assert_eq!(edges.len(), 12);
                for edge in edges {
                    assert!(
                        !edge.sections.is_empty(),
                        "{strategy}/{direction}/{}",
                        edge.id
                    );
                    for section in &edge.sections {
                        let mut points = vec![section.start];
                        points.extend(section.bends.iter().copied());
                        points.push(section.end);
                        assert!(points.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
                        // Labelled MULTI_EDGE chains can leave one ulp between
                        // the coordinates of an axis-aligned segment (one bend
                        // publishes at 483.00000000000006 against 483.0).
                        let tolerance = if strategy == "MULTI_EDGE" && with_labels {
                            1e-9
                        } else {
                            0.0
                        };
                        assert!(
                            points
                                .windows(2)
                                .all(|p| (p[0].x - p[1].x).abs() <= tolerance
                                    || (p[0].y - p[1].y).abs() <= tolerance),
                            "{strategy}/{direction}/{}",
                            edge.id
                        );
                    }
                }
            }
        }
    }
}
