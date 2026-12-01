// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Hierarchy arrow-turn room from v0.10.1 arrow_turn_room.go.
//!
//! A tight triangle approach that runs between two ranked siblings gains
//! whitespace across the empty strip. The shift is monotone in each
//! coordinate, so box sizes, port order, straight lines, and route topology
//! stay put. [Go](arrow_turn_room.go)

use super::super::channel_solver::{maximum, minimum};
use super::{coord, edges, install, is_outside, route, shortcut};
use crate::LayoutError;
use crate::{NodeId, Point, Size};

const MIN_ARROWHEAD_CLEARANCE: f64 = 20.0;
const MIN_ROUTE_NODE_CLEARANCE: f64 = 20.0;
const FAN_CORNER_RADIUS: f64 = 10.0;
const MAX_GRAPH_SIZE: f64 = 30_000.0;
const TRIANGLE: &str = "triangle";

struct StripCut {
    at: f64,
    inclusive: bool,
    extra: f64,
}

/// `OpenHierarchyArrowTurns`. `Ok(true)` means positions and routes were
/// replaced. Cancellation is the only error; every other rejection leaves
/// the incumbent and returns `Ok(false)`.
pub(in crate::internal) fn open(
    graph: &mut crate::internal::ArenaGraph,
) -> Result<bool, LayoutError> {
    crate::internal::check_cancellation()?;
    if shortcut::input_too_large(graph) {
        crate::internal::check_cancellation()?;
        return Ok(false);
    }
    let nodes = graph.graph_node_order();
    let mut ranked = false;
    for &id in &nodes {
        let node = &graph.nodes[id.0 as usize];
        ranked |= node.hierarchy.is_some();
        if node.fixed_top_left.is_some()
            || !node.nears.is_empty()
            || node.label_size.is_some_and(|size| {
                is_outside(node.label_position)
                    || size.width > node.rect.size.width
                    || size.height > node.rect.size.height
            })
        {
            return Ok(false);
        }
    }
    if !ranked {
        return Ok(false);
    }
    let edge_ids = edges(graph);
    for &id in &edge_ids {
        let edge = &graph.edge_records[id.0 as usize];
        if edge.is_curve
            || !shortcut::orthogonal(&edge.route)
            || edge.label.is_some()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return Ok(false);
        }
    }

    let mut cuts = [Vec::new(), Vec::new()];
    for &id in &edge_ids {
        crate::internal::check_cancellation()?;
        let edge = &graph.edge_records[id.0 as usize];
        if edge.invisible || edge.route.len() < 3 {
            continue;
        }
        let points = route(graph, id);
        for &node in &[edge.from, edge.to] {
            let ranked_node = &graph.nodes[node.0 as usize];
            if ranked_node.hierarchy.is_none()
                || ranked_node.is_invisible
                || arrowhead_to(edge, node) != Some(TRIANGLE)
            {
                continue;
            }
            let (index, step) = if node == edge.to {
                (points.len() - 1, -1isize)
            } else {
                (0, 1isize)
            };
            let at = |offset: isize| points[(index as isize + offset) as usize];
            let tip = at(0);
            let bend = at(step);
            let other = at(2 * step);
            let x_axis = tip.y == bend.y;
            let face = coord(tip, x_axis);
            let lane = coord(bend, x_axis);
            if (face - lane).abs() >= MIN_ARROWHEAD_CLEARANCE || coord(other, x_axis) != lane {
                continue;
            }
            let axis = usize::from(!x_axis);
            reserve_arrow_strip(
                graph,
                &nodes,
                node,
                face,
                lane,
                coord(bend, !x_axis),
                coord(other, !x_axis),
                x_axis,
                &mut cuts[axis],
            );
        }
    }
    if cuts[0].is_empty() && cuts[1].is_empty() {
        return Ok(false);
    }
    let Some((tl, br)) = graph.stage_graph_bounds() else {
        return Ok(false);
    };
    for axis in 0..2 {
        let mut extent = coord(br, axis == 0) - coord(tl, axis == 0);
        for cut in &cuts[axis] {
            extent += cut.extra;
        }
        if extent > MAX_GRAPH_SIZE {
            return Ok(false);
        }
    }
    crate::internal::check_cancellation()?;

    let positions: Vec<(NodeId, Point)> = nodes
        .iter()
        .filter_map(|&id| graph.position(id).map(|origin| (id, origin)))
        .collect();
    let routes: Vec<_> = edge_ids.iter().map(|&id| (id, route(graph, id))).collect();
    let shift = |value: f64, axis: usize| -> f64 {
        let mut delta = 0.0;
        for cut in &cuts[axis] {
            if value > cut.at || value == cut.at && cut.inclusive {
                delta += cut.extra;
            }
        }
        value + delta
    };
    let move_point = |point: Point| Point {
        x: shift(point.x, 0),
        y: shift(point.y, 1),
    };
    for (id, origin) in positions {
        graph.set_position(id, move_point(origin));
    }
    for (id, points) in &routes {
        let moved: Vec<Point> = points.iter().copied().map(move_point).collect();
        install(graph, *id, &moved);
    }
    Ok(true)
}

fn arrowhead_to(edge: &crate::internal::ArenaEdge, node: NodeId) -> Option<&str> {
    if node == edge.from {
        edge.source_arrowhead.as_deref()
    } else {
        edge.target_arrowhead.as_deref()
    }
}

fn side_range(origin: Point, size: Size, x_axis: bool) -> (f64, f64) {
    if x_axis {
        (origin.x, origin.x + size.width)
    } else {
        (origin.y, origin.y + size.height)
    }
}

fn remember(cuts: &mut Vec<StripCut>, at: f64, inclusive: bool, need: f64) {
    if need <= 0.0 {
        return;
    }
    let extra = need.ceil();
    if let Some(existing) = cuts
        .iter_mut()
        .find(|cut| cut.at == at && cut.inclusive == inclusive)
    {
        existing.extra = maximum(existing.extra, extra);
        return;
    }
    cuts.push(StripCut {
        at,
        inclusive,
        extra,
    });
}

/// `reserveArrowStrip`. An occupied strip, or walls that are not exactly the
/// target face and one opposing sibling, adds no cut.
fn reserve_arrow_strip(
    graph: &crate::internal::ArenaGraph,
    nodes: &[NodeId],
    target: NodeId,
    face: f64,
    lane: f64,
    start: f64,
    end: f64,
    x_axis: bool,
    cuts: &mut Vec<StripCut>,
) {
    let mut lo = f64::NEG_INFINITY;
    let mut hi = f64::INFINITY;
    let mut opposite = if lane < face {
        f64::NEG_INFINITY
    } else {
        f64::INFINITY
    };
    let target_node = &graph.nodes[target.0 as usize];
    for &id in nodes {
        let Some(origin) = graph.position(id) else {
            return;
        };
        let node = &graph.nodes[id.0 as usize];
        let (near, far) = side_range(origin, node.rect.size, x_axis);
        if far <= lane {
            lo = maximum(lo, far);
        } else if near >= lane {
            hi = minimum(hi, near);
        } else {
            return;
        }
        let same_rank = node.hierarchy.as_ref().is_some_and(|membership| {
            target_node
                .hierarchy
                .as_ref()
                .is_some_and(|target_membership| {
                    membership == target_membership
                        && membership.level() == target_membership.level()
                })
        });
        if id == target
            || node.is_invisible
            || !same_rank
            || node.container != target_node.container
        {
            continue;
        }
        let (low, high) = side_range(origin, node.rect.size, !x_axis);
        if minimum(high, maximum(start, end)) <= maximum(low, minimum(start, end)) {
            continue;
        }
        if lane > face && near >= lane {
            opposite = minimum(opposite, near);
        }
        if lane < face && far <= lane {
            opposite = maximum(opposite, far);
        }
    }
    if opposite.is_infinite() || lo != minimum(face, opposite) || hi != maximum(face, opposite) {
        return;
    }
    let (mut face_clearance, mut opposite_clearance) =
        (MIN_ROUTE_NODE_CLEARANCE, MIN_ROUTE_NODE_CLEARANCE);
    if lo == face {
        face_clearance = MIN_ARROWHEAD_CLEARANCE + FAN_CORNER_RADIUS;
    } else {
        opposite_clearance = MIN_ARROWHEAD_CLEARANCE + FAN_CORNER_RADIUS;
    }
    remember(cuts, lo, false, face_clearance - (lane - lo));
    remember(cuts, hi, true, opposite_clearance - (hi - lane));
}

#[cfg(test)]
mod tests {
    use super::super::super::ArenaGraph;
    use super::super::{install, route};
    use super::*;
    use crate::{Edge, Node, Size};

    fn point(x: f64, y: f64) -> Point {
        Point { x, y }
    }

    fn fixture(boxes: &[(f64, f64, f64, f64)]) -> (crate::Graph, ArenaGraph) {
        let mut input = crate::Graph::default();
        for (i, &(_, _, width, height)) in boxes.iter().enumerate() {
            input.add_node(Node::new(i.to_string(), Size { width, height }));
        }
        let edge = input.add_edge(Edge {
            source: NodeId(2),
            target: NodeId(0),
        });
        let mut graph = ArenaGraph::from_input(&input);
        graph.initialize_shared_topology();
        for (i, &(x, y, _, _)) in boxes.iter().enumerate() {
            let id = NodeId(i as u32);
            graph.set_position(id, point(x, y));
            graph.assign_hierarchy_member(id, 0, None, 0, 1);
        }
        graph.edge_records[edge.0 as usize].target_arrowhead = Some(TRIANGLE.to_string());
        (input, graph)
    }

    fn orient(graph: &mut ArenaGraph, edge: crate::EdgeId, flip: bool, transpose: bool) {
        let nodes = graph.node_order.clone();
        for id in nodes {
            let mut origin = graph.position(id).expect("positioned");
            let mut size = graph.nodes[id.0 as usize].rect.size;
            if flip {
                origin.y = -origin.y - size.height;
            }
            if transpose {
                std::mem::swap(&mut origin.x, &mut origin.y);
                std::mem::swap(&mut size.width, &mut size.height);
            }
            graph.nodes[id.0 as usize].rect.size = size;
            graph.set_position(id, origin);
        }
        let mut points = vec![
            point(30.0, 105.0),
            point(30.0, 70.0),
            point(180.0, 70.0),
            point(180.0, 60.0),
        ];
        for corner in &mut points {
            if flip {
                corner.y = -corner.y;
            }
            if transpose {
                std::mem::swap(&mut corner.x, &mut corner.y);
            }
        }
        if flip {
            let record = &mut graph.edge_records[edge.0 as usize];
            std::mem::swap(&mut record.from, &mut record.to);
            record.source_arrowhead = Some(TRIANGLE.to_string());
            record.target_arrowhead = Some("none".to_string());
            points.reverse();
        }
        install(graph, edge, &points);
    }

    #[test]
    fn arrow_turns_open_a_tight_ranked_approach() {
        // Go v0.10.1 arrow_turn_room_test.go: TestOpenHierarchyArrowTurns.
        for (flip, transpose) in [(false, false), (true, false), (false, true), (true, true)] {
            let boxes = [
                (140.0, 0.0, 80.0, 60.0),
                (150.0, 81.0, 80.0, 60.0),
                (0.0, 105.0, 60.0, 60.0),
            ];
            let (_, mut graph) = fixture(&boxes);
            let edge = crate::EdgeId(0);
            orient(&mut graph, edge, flip, transpose);
            let target = NodeId(0);
            let peer = NodeId(1);
            let before = route(&graph, edge);
            let port_index = if flip { 0 } else { before.len() - 1 };
            let port = before[port_index];
            let target_origin = graph.position(target).expect("target");
            let old_dx = port.x - target_origin.x;
            let old_dy = port.y - target_origin.y;

            assert!(open(&mut graph).unwrap());

            let after = route(&graph, edge);
            let port = after[port_index];
            let turn = after[if flip { 1 } else { 2 }];
            let port_channel = coord(port, transpose);
            let turn_channel = coord(turn, transpose);
            assert_eq!(
                (port_channel - turn_channel).abs(),
                MIN_ARROWHEAD_CLEARANCE + FAN_CORNER_RADIUS
            );
            let target_origin = graph.position(target).expect("target");
            assert_eq!(port.x - target_origin.x, old_dx);
            assert_eq!(port.y - target_origin.y, old_dy);
            let peer_origin = graph.position(peer).expect("peer");
            let peer_size = graph.nodes[peer.0 as usize].rect.size;
            let (lo, hi) = side_range(peer_origin, peer_size, transpose);
            let wall = coord(turn, transpose);
            assert_eq!((lo - wall).max(wall - hi), MIN_ROUTE_NODE_CLEARANCE);

            let first = after[0];
            assert!(!open(&mut graph).unwrap());
            assert_eq!(route(&graph, edge)[0], first);
        }
    }

    #[test]
    fn arrow_turns_keep_an_occupied_strip_and_fixed_coordinates() {
        // Go v0.10.1 arrow_turn_room_test.go:
        // TestArrowTurnRoomPreservesOccupiedStripAndFixedCoordinates.
        for blocked in ["spanning box", "different rank", "fixed", "canceled"] {
            let mut boxes = vec![
                (140.0, 0.0, 80.0, 60.0),
                (150.0, 81.0, 80.0, 60.0),
                (0.0, 105.0, 60.0, 60.0),
            ];
            if blocked == "spanning box" {
                boxes.push((400.0, 50.0, 80.0, 50.0));
            }
            let (_, mut graph) = fixture(&boxes);
            let edge = crate::EdgeId(0);
            let record = &mut graph.edge_records[edge.0 as usize];
            record.source_arrowhead = Some(TRIANGLE.to_string());
            record.target_arrowhead = Some("none".to_string());
            std::mem::swap(&mut record.from, &mut record.to);
            install(
                &graph,
                edge,
                &[
                    point(180.0, 60.0),
                    point(180.0, 70.0),
                    point(30.0, 70.0),
                    point(30.0, 105.0),
                ],
            );
            let peer = NodeId(1);
            let source = NodeId(2);
            match blocked {
                "different rank" => graph.assign_hierarchy_member(peer, 0, None, 1, 2),
                "fixed" => {
                    graph.nodes[source.0 as usize].fixed_top_left = graph.position(source);
                }
                _ => {}
            }
            let original = route(&graph, edge)[0];
            let result = if blocked == "canceled" {
                let token = crate::CancellationToken::new();
                token.cancel();
                crate::internal::with_cancellation(Some(&token), || open(&mut graph))
            } else {
                open(&mut graph)
            };
            match blocked {
                "canceled" => assert!(matches!(result, Err(LayoutError::Cancelled))),
                _ => assert!(!result.unwrap()),
            }
            assert_eq!(route(&graph, edge)[0], original);
            assert_eq!(graph.position(peer).expect("peer").y, 81.0);
        }
    }
}
