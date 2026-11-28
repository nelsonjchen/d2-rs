// SPDX-License-Identifier: MPL-2.0
use d2_rs_elk::{
    ElkGraph, ElkOptions, LayeringError, layout_elk_graph_with_force_pipeline,
    layout_elk_graph_with_mrtree_pipeline, layout_elk_graph_with_stress_pipeline,
};
use serde_json::json;

#[test]
fn nested_supplied_loops_keep_their_json_coordinate_modes() {
    // elk-go v0.3.2 TestNestedSuppliedLoopCoordinateModes. The declared edge
    // parent, actual edge container, and root have distinct origins.
    type Provider = fn(&mut ElkGraph, ElkOptions) -> Result<(), LayeringError>;
    let providers: [(&str, Provider, f64, f64); 3] = [
        ("force", layout_elk_graph_with_force_pipeline, 50.0, 170.0),
        ("stress", layout_elk_graph_with_stress_pipeline, 50.0, 170.0),
        ("mrtree", layout_elk_graph_with_mrtree_pipeline, 20.0, 80.0),
    ];
    for (algorithm, layout, padding, middle_y) in providers {
        for edge_mode in ["ROOT", "PARENT", "CONTAINER"] {
            for shape_mode in ["ROOT", "PARENT"] {
                let case = format!("{algorithm}/{edge_mode}/{shape_mode}");
                let input = json!({
                    "id": "root",
                    "layoutOptions": {
                        "elk.algorithm": algorithm,
                        "elkgo.routeSelfLoops": true,
                        "elk.json.edgeCoords": edge_mode,
                        "elk.json.shapeCoords": shape_mode,
                    },
                    "children": [
                        { "id": "sibling", "width": 50, "height": 40 },
                        {
                            "id": "middle", "width": 0, "height": 0,
                            "layoutOptions": { "elk.algorithm": algorithm },
                            "children": [{
                                "id": "inner", "width": 0, "height": 0,
                                "layoutOptions": { "elk.algorithm": algorithm },
                                "children": [{ "id": "owner", "width": 36, "height": 24 }],
                            }],
                            "edges": [{
                                "id": "loop", "sources": ["owner"], "targets": ["owner"],
                                "labels": [{ "text": "again", "width": 65, "height": 16 }],
                            }],
                        },
                    ],
                });
                let mut graph: ElkGraph = serde_json::from_value(input).unwrap();
                layout(&mut graph, ElkOptions::default()).unwrap();
                let middle = &mut graph.children[1];
                let inner = &middle.children[0];
                let owner = &inner.children[0];
                let owner_pos = if shape_mode == "ROOT" {
                    (3.0 * padding + 75.0, middle_y + 2.0 * padding)
                } else {
                    (padding + 75.0, padding)
                };
                assert_eq!((owner.x, owner.y), owner_pos, "{case}");

                let (dx, dy) = match edge_mode {
                    "ROOT" => (2.0 * padding, middle_y + padding),
                    "PARENT" => (padding, padding),
                    _ => (0.0, 0.0),
                };
                let edge = &mut middle.edges[0];
                let section = &edge.sections[0];
                assert_eq!(
                    (section.start.x, section.start.y),
                    (padding + 75.0 + dx, padding + 8.0 + dy),
                    "{case}",
                );
                assert_eq!(
                    (edge.labels[0].x, edge.labels[0].y),
                    (padding + dx, padding + 4.0 + dy),
                    "{case}",
                );
                assert_eq!(
                    edge.container,
                    if edge_mode == "CONTAINER" {
                        "inner"
                    } else {
                        ""
                    },
                    "{case}"
                );
                edge.junction_points.push(section.bends[0]);
                let serialized = serde_json::to_value(&graph).unwrap();
                let expected = &serialized["children"][1]["edges"][0];
                assert_eq!(
                    expected.get("container").is_some(),
                    edge_mode == "CONTAINER"
                );
                for _ in 0..2 {
                    // Re-import the public representation, as LayoutJSON does.
                    graph = serde_json::from_value(serde_json::to_value(&graph).unwrap()).unwrap();
                    layout(&mut graph, ElkOptions::default()).unwrap();
                    let actual = serde_json::to_value(&graph).unwrap();
                    assert_eq!(&actual["children"][1]["edges"][0], expected, "{case}");
                }
            }
        }
    }
}

#[test]
fn container_mode_keeps_an_explicitly_empty_root_id() {
    // An empty string is a valid ID in elk-go graphjson.
    let mut graph: ElkGraph = serde_json::from_value(json!({
        "id": "",
        "layoutOptions": { "elk.algorithm": "mrtree" },
        "children": [
            { "id": "a", "width": 30, "height": 25 },
            { "id": "b", "width": 30, "height": 25 },
        ],
        "edges": [{ "id": "e", "sources": ["a"], "targets": ["b"] }],
    }))
    .unwrap();
    layout_elk_graph_with_mrtree_pipeline(&mut graph, ElkOptions::default()).unwrap();
    let output = serde_json::to_value(graph).unwrap();
    assert_eq!(output["edges"][0]["container"], "");
}
