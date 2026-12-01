// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::*;
use crate::{Edge, EdgeArrows, Node, Size};

fn point(x: f64, y: f64) -> Point {
    Point { x, y }
}

fn add_edge(input: &mut Graph, from: u32, to: u32, reverse: bool) -> EdgeId {
    let id = input.add_edge(Edge {
        source: NodeId(from),
        target: NodeId(to),
    });
    input.set_edge_arrows(
        id,
        EdgeArrows {
            source: reverse,
            target: !reverse,
        },
    );
    id
}

fn add_nodes(input: &mut Graph, boxes: &[(f64, f64, f64, f64)]) {
    for (i, &(_, _, width, height)) in boxes.iter().enumerate() {
        input.add_node(Node::new(i.to_string(), Size { width, height }));
    }
}

fn route_graph(input: &Graph, boxes: &[(f64, f64, f64, f64)]) -> ArenaGraph {
    let mut graph = ArenaGraph::from_input(input);
    graph.root_hierarchy = true;
    graph.initialize_shared_topology();
    for (i, &(x, y, _, _)) in boxes.iter().enumerate() {
        graph.set_position(NodeId(i as u32), point(x, y));
    }
    graph
}

#[test]
fn both_grown_strips_must_earn_a_clear_straight_branch() {
    // Go v0.10.1 sibling_face_growth_test.go: TestSiblingFanGrowthEarnsItsTwoNewStrips.
    for (authored, blocked) in [(false, false), (true, false), (false, true)] {
        let mut boxes = vec![
            (-26.0, 0.0, 52.0, 66.0),
            (-62.0, 140.0, 54.0, 66.0),
            (8.0, 140.0, 54.0, 66.0),
        ];
        if blocked {
            boxes.push((41.0, 8.0, 14.0, 10.0));
        }
        let mut input = Graph::default();
        add_nodes(&mut input, &boxes);
        let hub = NodeId(0);
        input.node_mut(hub).unwrap().fixed_width = authored;
        let a = add_edge(&mut input, 0, 1, false);
        let b = add_edge(&mut input, 0, 2, false);
        let mut graph = route_graph(&input, &boxes);
        let left = [point(-26.0, 33.0), point(-46.0, 33.0), point(-46.0, 140.0)];
        let right = [point(26.0, 33.0), point(46.0, 33.0), point(46.0, 140.0)];
        install(&graph, a, &left);
        install(&graph, b, &right);
        let before = node_box(&graph, hub);
        refine(&mut graph, &input, 1).unwrap();
        if authored || blocked {
            assert_eq!(node_box(&graph, hub), before);
            continue;
        }
        let bounds = node_box(&graph, hub);
        assert_eq!(bounds.origin, point(-51.0, 0.0));
        assert_eq!(
            bounds.size,
            Size {
                width: 102.0,
                height: 66.0
            }
        );
        assert_eq!(route(&graph, a), [point(-35.0, 66.0), point(-35.0, 140.0)]);
        assert_eq!(route(&graph, b), [point(35.0, 66.0), point(35.0, 140.0)]);
    }
}

#[test]
fn through_lanes_move_both_attachments_when_both_corridors_are_clear() {
    // Go v0.10.1 sibling_through_test.go: TestSiblingThroughLanes.
    for mode in ["clear", "blocked", "already roomy"] {
        let mut boxes = vec![
            (10.0, 0.0, 100.0, 64.0),
            (5.0, 280.0, 120.0, 64.0),
            (0.0, 120.0, 46.0, 96.0),
            (66.0, 120.0, 68.0, 96.0),
        ];
        if mode == "blocked" {
            boxes.push((26.0, 242.0, 4.0, 6.0));
        }
        let mut input = Graph::default();
        add_nodes(&mut input, &boxes);
        let branches = [2, 3].map(|peer| {
            (
                add_edge(&mut input, 0, peer, false),
                add_edge(&mut input, 1, peer, true),
            )
        });
        let mut graph = route_graph(&input, &boxes);
        let (arrivals, departures) = if mode == "already roomy" {
            ([27.0, 91.0], [29.0, 100.0])
        } else {
            ([23.0, 100.0], [23.0, 100.0])
        };
        for (i, &(a, b)) in branches.iter().enumerate() {
            let (x_in, x_out) = (arrivals[i], departures[i]);
            install(&graph, a, &[point(x_in, 64.0), point(x_in, 120.0)]);
            install(&graph, b, &[point(x_out, 280.0), point(x_out, 216.0)]);
        }
        refine(&mut graph, &input, 1).unwrap();
        for (i, &(a, b)) in branches.iter().enumerate() {
            let expected = match (mode, i) {
                ("already roomy", i) => (arrivals[i], departures[i]),
                ("blocked", 0) => (28.0, 23.0),
                (_, 0) => (26.0, 26.0),
                _ => (94.0, 94.0),
            };
            assert_eq!(
                (route(&graph, a)[1].x, route(&graph, b)[1].x),
                expected,
                "{mode} branch {i}"
            );
        }
    }
}
