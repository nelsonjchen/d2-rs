// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Dedicated route generation for self-loop edges.
//!
//! Loop index and shape ports select progressively offset orthogonal paths
//! around a node that is both source and target.

use super::*;
use crate::internal::ArenaEdge;
use crate::internal::nodeshape::ports::nth_port_on_side;
use crate::internal::routing::{Port, PortSide, ports_with_table_column_count};
use d2_rs_core::stable_sort::StableSort;

const SHARED_PORT_LOOP_GAP: f64 = 30.0;

/// A table row loop keeps each row attachment and reserves a lane separate
/// from the ordinary corner slots. In a partial reroute, retained loops
/// reserve the depths of their actual routes, including routes from other
/// engines. See Go loops.tableRowRoutes.
struct TableRowLanes {
    columns: usize,
    depth: f64,
    next_free: f64,
    occupied: VecDeque<(f64, f64)>,
}

impl TableRowLanes {
    fn new(node: &ArenaNode) -> Option<Self> {
        let columns = node.table_column_count?;
        (node.shape == ShapeKind::SqlTable && columns > 0).then_some(Self {
            columns,
            depth: SHARED_PORT_LOOP_GAP,
            next_free: SHARED_PORT_LOOP_GAP,
            occupied: VecDeque::new(),
        })
    }

    fn reserve(&mut self, rect: Rect, edge: &ArenaEdge, points: &[Point]) {
        let mut near = f64::INFINITY;
        let mut far = f64::NEG_INFINITY;
        for pair in points.windows(2) {
            let [p, q] = [pair[0], pair[1]];
            let depth = if p.x == q.x {
                (rect.origin.x - p.x).max(p.x - rect.origin.x - rect.size.width)
            } else if p.y == q.y {
                (rect.origin.y - p.y).max(p.y - rect.origin.y - rect.size.height)
            } else {
                continue;
            };
            if depth > 0.0 {
                near = near.min(depth);
                far = far.max(depth);
            }
        }
        if near <= far {
            self.occupied.push_back((near, far + Self::width(edge)));
        }
    }

    fn width(edge: &ArenaEdge) -> f64 {
        SHARED_PORT_LOOP_GAP + edge.label.as_ref().map_or(0.0, |label| label.size.width)
    }

    fn take_lane(&mut self, edge: &ArenaEdge) -> f64 {
        let width = Self::width(edge);
        let mut lane = self.depth.max(self.next_free);
        while let Some(&(near, far)) = self.occupied.front() {
            if lane + width <= near {
                break;
            }
            lane = lane.max(far);
            self.occupied.pop_front();
        }
        self.next_free = lane + width;
        lane
    }

    /// Both callers visit loops in their routing order, including retained
    /// loops. Every row loop advances the nominal depth.
    fn route(
        &mut self,
        rect: Rect,
        edge: &ArenaEdge,
        selected: bool,
    ) -> Option<(Vec<Point>, Vec<Port>)> {
        if !edge.has_table_column() {
            return None;
        }
        let gap = if selected { self.take_lane(edge) } else { 0.0 };
        self.depth += Self::width(edge);
        if !selected {
            return None;
        }
        let port = |side, index| {
            nth_port_on_side(rect, ShapeKind::SqlTable, Some(self.columns), side, index)
        };
        let left = rect.origin.x - gap;
        match (edge.source_table_column, edge.target_table_column) {
            (Some(source), Some(target)) => {
                let from = port(PortSide::Left, source)?;
                let mut to = port(PortSide::Left, target)?;
                let left_from = Point {
                    x: left,
                    y: from.point.y,
                };
                let points = if from.point.y != to.point.y {
                    vec![
                        from.point,
                        left_from,
                        Point {
                            x: left,
                            y: to.point.y,
                        },
                        to.point,
                    ]
                } else {
                    to = port(PortSide::Right, target)?;
                    let across = if from.point.y > rect.origin.y + rect.size.height / 2.0 {
                        rect.bottom() + gap
                    } else {
                        rect.origin.y - gap
                    };
                    let right = to.point.x + gap;
                    vec![
                        from.point,
                        left_from,
                        Point { x: left, y: across },
                        Point {
                            x: right,
                            y: across,
                        },
                        Point {
                            x: right,
                            y: to.point.y,
                        },
                        to.point,
                    ]
                };
                Some((points, vec![from, to]))
            }
            (Some(row), None) | (None, Some(row)) => {
                let row = port(PortSide::Left, row)?;
                let top = port(PortSide::Top, 0)?;
                let above = top.point.y - gap;
                let mut points = vec![
                    row.point,
                    Point {
                        x: left,
                        y: row.point.y,
                    },
                    Point { x: left, y: above },
                    Point {
                        x: top.point.x,
                        y: above,
                    },
                    top.point,
                ];
                if edge.source_table_column.is_none() {
                    points.reverse();
                    Some((points, vec![top, row]))
                } else {
                    Some((points, vec![row, top]))
                }
            }
            (None, None) => None,
        }
    }
}

/// The four loop slots are deliberately ordered like TALA's `makeLoopPorts`:
/// left/top, top/right, bottom/left, and right/bottom.  A slot is reused only
/// when its source and target arrowheads match; otherwise the next open slot
/// is selected.  This small bit of state is observable in multi-loop graphs.
#[derive(Clone, Debug)]
struct LoopSlot {
    source: Port,
    target: Port,
    source_side: PortSide,
    target_side: PortSide,
    vertical_offset: f64,
    horizontal_offset: f64,
    used: bool,
    source_enabled: bool,
    target_enabled: bool,
    source_arrowhead: Option<String>,
    target_arrowhead: Option<String>,
}

fn closest_ports(ports: &[Port], first: PortSide, second: PortSide) -> (Port, Port) {
    let mut best = None;
    for left in ports.iter().copied().filter(|port| port.side == first) {
        for right in ports.iter().copied().filter(|port| port.side == second) {
            let dx = left.point.x - right.point.x;
            let dy = left.point.y - right.point.y;
            let distance = (dx * dx + dy * dy).sqrt();
            if best
                .as_ref()
                .is_none_or(|(_, _, current)| distance < *current)
            {
                best = Some((left, right, distance));
            }
        }
    }
    best.map(|(left, right, _)| (left, right))
        .expect("every concrete D2 shape has ports on all four sides")
}

fn make_loop_slots(
    rect: Rect,
    shape: ShapeKind,
    table_column_count: Option<usize>,
) -> Vec<LoopSlot> {
    // TALA's Node.Ports delegates to the concrete table shape and therefore
    // retains its semantic row count.  Passing that count through here is
    // required even when a loop has no table-column edge; otherwise a table
    // with one row is routed using the zero-row center ports.
    let all = ports_with_table_column_count(rect, shape, table_column_count);
    let (lt_left, lt_top) = closest_ports(&all, PortSide::Left, PortSide::Top);
    let (tr_top, tr_right) = closest_ports(&all, PortSide::Top, PortSide::Right);
    let (bl_bottom, bl_left) = closest_ports(&all, PortSide::Bottom, PortSide::Left);
    let (br_right, br_bottom) = closest_ports(&all, PortSide::Right, PortSide::Bottom);
    [
        (lt_left, lt_top, PortSide::Left, PortSide::Top),
        (tr_top, tr_right, PortSide::Top, PortSide::Right),
        (bl_bottom, bl_left, PortSide::Bottom, PortSide::Left),
        (br_right, br_bottom, PortSide::Right, PortSide::Bottom),
    ]
    .into_iter()
    .map(|(source, target, source_side, target_side)| LoopSlot {
        source,
        target,
        source_side,
        target_side,
        vertical_offset: 0.0,
        horizontal_offset: 0.0,
        used: false,
        source_enabled: false,
        target_enabled: false,
        source_arrowhead: None,
        target_arrowhead: None,
    })
    .collect()
}

fn has_source_arrow(edge: &ArenaEdge) -> bool {
    edge.source_arrow
}

fn has_target_arrow(edge: &ArenaEdge) -> bool {
    edge.target_arrow
}

fn arrow_score(edge: &ArenaEdge) -> usize {
    if has_source_arrow(edge) != has_target_arrow(edge) {
        0
    } else if has_source_arrow(edge) {
        1
    } else {
        2
    }
}

/// Stable edge order used by the Go loop router: arrow direction first, then
/// label area, with the original incident-edge order as the final tie-break.
pub(crate) fn ordered_self_loop_edges(graph: &ArenaGraph, node: NodeId) -> Vec<usize> {
    let mut edges = graph.nodes[node.0 as usize]
        .edges
        .read()
        .iter()
        .map(|edge| edge.0 as usize)
        .filter(|&edge| {
            graph.edge_records[edge].from == node && graph.edge_records[edge].to == node
        })
        .collect::<Vec<_>>();
    edges.stable_sort_by(|left, right| {
        arrow_score(&graph.edge_records[*left])
            .cmp(&arrow_score(&graph.edge_records[*right]))
            .then_with(|| {
                let left_area = graph.edge_records[*left]
                    .label
                    .as_ref()
                    .map_or(0.0, |label| label.size.width * label.size.height);
                let right_area = graph.edge_records[*right]
                    .label
                    .as_ref()
                    .map_or(0.0, |label| label.size.width * label.size.height);
                left_area.total_cmp(&right_area)
            })
    });
    edges
}

fn edge_kind(edge: &ArenaEdge, source: bool) -> Option<String> {
    let enabled = if source {
        has_source_arrow(edge)
    } else {
        has_target_arrow(edge)
    };
    if !enabled {
        None
    } else if source {
        edge.source_arrowhead.clone()
    } else {
        edge.target_arrowhead.clone()
    }
}

fn choose_slot<'a>(
    slots: &'a mut [LoopSlot],
    edge: &ArenaEdge,
    separate_corners: bool,
    loop_index: usize,
) -> &'a mut LoopSlot {
    if separate_corners {
        // Use opposite corners first, then nest further loops at each corner.
        let order = [0, 3, 1, 2];
        return &mut slots[order[loop_index % order.len()]];
    }
    let source_enabled = has_source_arrow(edge);
    let target_enabled = has_target_arrow(edge);
    let source_arrowhead = edge_kind(edge, true);
    let target_arrowhead = edge_kind(edge, false);
    let matching = slots.iter().position(|slot| {
        slot.used
            && slot.source_enabled == source_enabled
            && slot.target_enabled == target_enabled
            && slot.source_arrowhead == source_arrowhead
            && slot.target_arrowhead == target_arrowhead
    });
    if let Some(index) = matching {
        return &mut slots[index];
    }
    if let Some(index) = slots.iter().position(|slot| !slot.used) {
        return &mut slots[index];
    }
    let index = slots
        .iter()
        .position(|slot| {
            slot.used
                && slot.source_enabled == source_enabled
                && slot.target_enabled == target_enabled
        })
        .unwrap_or(0);
    &mut slots[index]
}

fn can_separate_corners(graph: &ArenaGraph, node: NodeId, ordered: &[usize]) -> bool {
    if !graph.nodes[node.0 as usize].separate_loop_corners || ordered.len() < 2 {
        return false;
    }
    let first = &graph.edge_records[ordered[0]];
    ordered[1..].iter().all(|&index| {
        let edge = &graph.edge_records[index];
        edge.source_arrowhead == first.source_arrowhead
            && edge.target_arrowhead == first.target_arrowhead
    })
}

fn bend_point(port: Point, side: PortSide, vertical_offset: f64, horizontal_offset: f64) -> Point {
    match side {
        PortSide::Top => Point {
            x: port.x,
            y: port.y - vertical_offset - 30.0,
        },
        PortSide::Bottom => Point {
            x: port.x,
            y: port.y + vertical_offset + 30.0,
        },
        PortSide::Left => Point {
            x: port.x - horizontal_offset - 30.0,
            y: port.y,
        },
        PortSide::Right => Point {
            x: port.x + horizontal_offset + 30.0,
            y: port.y,
        },
    }
}

fn route_slot(slot: &LoopSlot) -> Vec<Point> {
    let p1 = bend_point(
        slot.source.point,
        slot.source_side,
        slot.vertical_offset,
        slot.horizontal_offset,
    );
    let p2 = bend_point(
        slot.target.point,
        slot.target_side,
        slot.vertical_offset,
        slot.horizontal_offset,
    );
    let intersection = if matches!(slot.source_side, PortSide::Top | PortSide::Bottom) {
        Point { x: p2.x, y: p1.y }
    } else {
        Point { x: p1.x, y: p2.y }
    };
    vec![slot.source.point, p1, intersection, p2, slot.target.point]
}

fn compute_edge_offset(edge: &ArenaEdge, points: &[Point]) -> (f64, f64) {
    let (mut vertical, mut horizontal) = if (points[0].x - points[1].x).abs() < f64::EPSILON {
        (
            (points[0].y - points[1].y).abs(),
            (points[points.len() - 1].x - points[points.len() - 2].x).abs(),
        )
    } else {
        (
            (points[points.len() - 1].y - points[points.len() - 2].y).abs(),
            (points[0].x - points[1].x).abs(),
        )
    };
    if let Some(label) = &edge.label {
        vertical += label.size.height;
        horizontal += label.size.width;
    }
    (vertical, horizontal)
}

/// Route all self edges exactly as TALA's `routeLoops`, returning the edge
/// index, route, and occupied endpoint ports.  Keeping this shared between
/// preprocessing and final routing ensures loop extents and published routes
/// cannot drift apart.
pub(crate) fn self_loop_routes(
    graph: &ArenaGraph,
    node: NodeId,
    rect: Rect,
) -> Vec<(usize, Vec<Point>, Vec<Port>)> {
    let mut row_lanes = TableRowLanes::new(&graph.nodes[node.0 as usize]);
    let mut slots = make_loop_slots(
        rect,
        graph.nodes[node.0 as usize].shape,
        graph.nodes[node.0 as usize].table_column_count,
    );
    let mut result = Vec::new();
    let ordered = ordered_self_loop_edges(graph, node);
    let separate_corners = can_separate_corners(graph, node, &ordered);
    for (loop_index, edge_index) in ordered.into_iter().enumerate() {
        let edge = &graph.edge_records[edge_index];
        if let Some((route, ports)) = row_lanes
            .as_mut()
            .and_then(|lanes| lanes.route(rect, edge, true))
        {
            result.push((edge_index, route, ports));
            continue;
        }
        let slot = choose_slot(&mut slots, edge, separate_corners, loop_index);
        let route = route_slot(slot);
        let (vertical, horizontal) = compute_edge_offset(edge, &route);
        slot.vertical_offset = vertical;
        slot.horizontal_offset = horizontal;
        slot.used = true;
        slot.source_enabled = has_source_arrow(edge);
        slot.target_enabled = has_target_arrow(edge);
        slot.source_arrowhead = edge_kind(edge, true);
        slot.target_arrowhead = edge_kind(edge, false);
        if crate::internal::trace_env_enabled("TALA_TRACE_LOOP_ROUTES") {
            eprintln!(
                "LOOP_ROUTE_RUST id={} edge={} points={:?} label={:?} arrows={:?},{:?}",
                graph.nodes[node.0 as usize].tala_id,
                edge_index,
                route,
                edge.label.as_ref().map(|label| &label.size),
                edge.source_arrowhead,
                edge.target_arrowhead,
            );
        }
        result.push((edge_index, route, vec![slot.source, slot.target]));
    }
    result
}

/// loops.go RouteSelected (v0.10.0): plan only the `selected` loops on
/// `node` and keep every other loop's route fixed. Frozen routes reserve the
/// corner space they actually occupy (reserveFrozenCorners).
pub(crate) fn self_loop_routes_selected<'a>(
    graph: &ArenaGraph,
    node: NodeId,
    rect: Rect,
    selected: impl Fn(usize) -> bool,
    frozen_route: impl Fn(usize) -> &'a [Point],
) -> Vec<(usize, Vec<Point>, Vec<Port>)> {
    let ordered = ordered_self_loop_edges(graph, node);
    let mut row_lanes = TableRowLanes::new(&graph.nodes[node.0 as usize]);
    let mut slots = make_loop_slots(
        rect,
        graph.nodes[node.0 as usize].shape,
        graph.nodes[node.0 as usize].table_column_count,
    );
    for &edge_index in &ordered {
        if selected(edge_index) {
            continue;
        }
        let points = frozen_route(edge_index);
        if points.len() < 2 {
            continue;
        }
        // Edge.BoundingBoxValues: the route and its positioned labels, with
        // each corner rounded.
        let edge = &graph.edge_records[edge_index];
        if let Some(lanes) = &mut row_lanes {
            lanes.reserve(rect, edge, points);
        }
        let (mut low, mut high) = (points[0], points[0]);
        let mut include = |origin: Point, width: f64, height: f64| {
            low.x = low.x.min(origin.x);
            low.y = low.y.min(origin.y);
            high.x = high.x.max(origin.x + width);
            high.y = high.y.max(origin.y + height);
        };
        for point in points {
            include(*point, 0.0, 0.0);
        }
        if let Some(label) = &edge.label
            && label.position != crate::LabelPosition::Unset
            && let Some(origin) = crate::internal::labels::route_label_top_left(
                points,
                label.position,
                label.percentage,
                label.size.width,
                label.size.height,
                3.0,
            )
        {
            include(origin, label.size.width, label.size.height);
        }
        for target in [false, true] {
            if let Some(rect) =
                crate::internal::labels::arrowhead_label_rect_for_route(edge, points, target)
            {
                include(rect.origin, rect.size.width, rect.size.height);
            }
        }
        let (low, high) = (
            Point {
                x: low.x.round(),
                y: low.y.round(),
            },
            Point {
                x: high.x.round(),
                y: high.y.round(),
            },
        );
        for slot in &mut slots {
            let (mut h_port, mut v_port) = (slot.source.point, slot.target.point);
            let (mut h_side, mut v_side) = (slot.source_side, slot.target_side);
            if matches!(h_side, PortSide::Top | PortSide::Bottom) {
                std::mem::swap(&mut h_port, &mut v_port);
                std::mem::swap(&mut h_side, &mut v_side);
            }
            let h = if h_side == PortSide::Right {
                high.x - h_port.x
            } else {
                h_port.x - low.x
            };
            let v = if v_side == PortSide::Bottom {
                high.y - v_port.y
            } else {
                v_port.y - low.y
            };
            if h > 0.0 && v > 0.0 {
                slot.horizontal_offset = slot.horizontal_offset.max(h);
                slot.vertical_offset = slot.vertical_offset.max(v);
            }
        }
    }
    if let Some(lanes) = &mut row_lanes {
        lanes
            .occupied
            .make_contiguous()
            .sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    let mut result = Vec::new();
    let separate_corners = can_separate_corners(graph, node, &ordered);
    let mut loop_count = 0;
    for edge_index in ordered {
        let moving = selected(edge_index);
        let loop_index = loop_count;
        loop_count += usize::from(moving);
        let edge = &graph.edge_records[edge_index];
        if let Some((route, ports)) = row_lanes
            .as_mut()
            .and_then(|lanes| lanes.route(rect, edge, moving))
        {
            result.push((edge_index, route, ports));
            continue;
        }
        if !moving {
            continue;
        }
        let slot = choose_slot(&mut slots, edge, separate_corners, loop_index);
        let route = route_slot(slot);
        let (vertical, horizontal) = compute_edge_offset(edge, &route);
        slot.vertical_offset = vertical;
        slot.horizontal_offset = horizontal;
        slot.used = true;
        slot.source_enabled = has_source_arrow(edge);
        slot.target_enabled = has_target_arrow(edge);
        slot.source_arrowhead = edge_kind(edge, true);
        slot.target_arrowhead = edge_kind(edge, false);
        result.push((edge_index, route, vec![slot.source, slot.target]));
    }
    result
}

/// Backwards-compatible single-edge helper used by routing tests and callers
/// that already have the loop ordinal.  The ordinal follows TALA's slot order.
pub(super) fn self_loop_route(
    rect: Rect,
    shape: ShapeKind,
    loop_index: usize,
) -> (Vec<Point>, Vec<Port>) {
    let slots = make_loop_slots(rect, shape, None);
    let slot = &slots[loop_index % slots.len()];
    (route_slot(slot), vec![slot.source, slot.target])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ArrowheadLabel, Edge, EdgeArrowheadLabels, EdgeArrows, EdgeTableColumns, Engine, Node,
    };

    #[test]
    fn selected_seed_separates_compatible_loop_arrowhead_labels() {
        // Go's TestSelfLoopArrowheadLabelsUseSeparatePorts sends the two
        // target labels to opposite corners of the same rectangular host.
        let mut graph = Graph::default();
        let api = graph.add_node(Node::new(
            "api",
            Size {
                width: 67.0,
                height: 66.0,
            },
        ));
        let loops = [("request", 65.0), ("reply", 44.0)].map(|(text, width)| {
            let edge = graph.add_edge(Edge {
                source: api,
                target: api,
            });
            graph.set_edge_arrows(
                edge,
                EdgeArrows {
                    source: false,
                    target: true,
                },
            );
            graph.set_edge_arrowhead_labels(
                edge,
                EdgeArrowheadLabels {
                    source: None,
                    target: Some(ArrowheadLabel {
                        text: text.into(),
                        size: Size {
                            width,
                            height: 20.0,
                        },
                        color: None,
                    }),
                },
            );
            edge
        });
        let options = LayoutOptions {
            seeds: vec![1],
            ..LayoutOptions::default()
        };
        let result = Engine.layout(&graph, &options).unwrap();
        let top = result.routes[&loops[0]].last().unwrap();
        let bottom = result.routes[&loops[1]].last().unwrap();
        let host = result.boxes[&api];
        assert_eq!(top.y, host.origin.y);
        assert_eq!(bottom.y, host.bottom());
    }

    #[test]
    fn selected_table_row_loop_leaves_room_for_the_frozen_lane() {
        let mut graph = Graph::default();
        let mut table = Node::new(
            "table",
            Size {
                width: 120.0,
                height: 160.0,
            },
        );
        table.shape = ShapeKind::SqlTable;
        let table = graph.add_node(table);
        graph.set_table_column_count(table, Some(3));
        let point = |x, y| Point { x, y };
        graph.set_initial_position(table, Some(point(100.0, 100.0)));
        let selected = graph.add_edge(Edge {
            source: table,
            target: table,
        });
        graph.set_edge_table_columns(
            selected,
            EdgeTableColumns {
                source: Some(0),
                target: Some(1),
            },
        );
        let frozen = graph.add_edge(Edge {
            source: table,
            target: table,
        });
        for edge in [selected, frozen] {
            graph.set_edge_arrows(
                edge,
                EdgeArrows {
                    source: false,
                    target: true,
                },
            );
        }
        graph.set_edge_table_columns(
            frozen,
            EdgeTableColumns {
                source: Some(2),
                target: Some(0),
            },
        );
        let occupied = vec![
            point(100.0, 240.0),
            point(70.0, 240.0),
            point(70.0, 160.0),
            point(100.0, 160.0),
        ];
        graph.set_edge_route(frozen, occupied.clone());

        let result = Engine
            .route_edges_selected(&graph, &LayoutOptions::default(), &[selected])
            .unwrap();
        assert_eq!(result.routes[&frozen], occupied);
        // Go's tableRowRoutes reserves depths [30, 60] for the frozen path.
        assert_eq!(
            result.routes[&selected],
            [
                point(100.0, 160.0),
                point(40.0, 160.0),
                point(40.0, 200.0),
                point(100.0, 200.0),
            ]
        );
    }
}
