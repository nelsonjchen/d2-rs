// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Flat hierarchy visibility from D2 v0.10.1 hierarchy/visibility.go.
//!
//! A bar-visibility drawing places every box and wire on one shared
//! transverse axis. The trial is kept only when that drawing is at least as
//! short and no larger than the incumbent.

use std::collections::BTreeMap;

use super::limits::{Context, Error, WorkGuard};
use crate::{Direction, Graph, LabelPosition, Node, NodeId, Point, ShapeKind, Size};

const NODE_GAP: f64 = 20.0;
const CONNECTED_NODE_GAP: f64 = 60.0;
const MIN_ARROWHEAD_CLEARANCE: f64 = 20.0;
const MIN_PORT_CLEARANCE: f64 = 20.0;
const FAN_CORNER_INSET: f64 = 16.0;
const LABEL_PADDING: f64 = 5.0;
const MAX_GRAPH_SIZE: f64 = 30_000.0;
const MAX_VISIBILITY_WORK: i64 = 2_000_000;

struct Bound {
    from: usize,
    to: usize,
    gap: f64,
}

#[derive(Clone, Copy)]
struct Item {
    variable: usize,
    center: f64,
}

struct VNode {
    cross: f64,
    depth: f64,
    inset: f64,
    measured_width: f64,
    measured_height: f64,
    measured_font: Option<u32>,
    measured_label: Option<Size>,
    flexible: bool,
    level: usize,
    order: usize,
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
}

/// `considerHierarchyVisibility`'s D2-object gate. `None` keeps the incumbent.
pub(super) fn visibility_corners(graph: &Graph) -> Option<BTreeMap<NodeId, f64>> {
    let mut corners = BTreeMap::new();
    for (id, node) in graph.nodes() {
        if node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || node.d2_near_key.is_some()
            || node
                .d2_tala_attributes
                .is_some_and(|attrs| attrs.link || attrs.tooltip)
            || double_border_blocks(graph, id, node)
        {
            return None;
        }
        if let Some(value) = node_style_text(graph, id, node, "stroke-width", "strokeWidth") {
            if go_atoi(&value).is_none_or(|width| width > 2) {
                return None;
            }
        }
        if node
            .d2_tala_attributes
            .is_some_and(|attrs| attrs.border_radius)
            || node_style_text(graph, id, node, "border-radius", "borderRadius").is_some()
        {
            let value = node_style_text(graph, id, node, "border-radius", "borderRadius")?;
            corners.insert(id, crate::parse_d2_float(&value)?);
        }
    }
    for (id, _) in graph.edges() {
        if graph.edge_arrowhead_declarations(id).source.is_some()
            || graph.edge_arrowhead_declarations(id).target.is_some()
            || graph.connection_icon(id).has_icon()
            || graph.edge_tooltip(id).is_some()
            || graph.edge_link(id).is_some()
        {
            return None;
        }
        if let Some(value) = edge_style_text(graph, id, "shadow", "shadow") {
            if crate::parse_d2_bool(&value) != Some(false) {
                return None;
            }
        }
        if let Some(value) = edge_style_text(graph, id, "stroke-width", "strokeWidth") {
            if crate::parse_d2_float(&value) != Some(2.0) {
                return None;
            }
        }
    }
    Some(corners)
}

/// `hierarchy.StraightVisibility`. `Ok(None)` is the unchanged incumbent.
pub(super) fn straight_visibility(
    graph: &super::ArenaGraph,
    measured: &Graph,
    corners: &BTreeMap<NodeId, f64>,
    context: &dyn Context,
) -> Result<Option<super::ArenaGraph>, Error> {
    let mut guard = WorkGuard::new(Some(context), "HierarchyVisibility", MAX_VISIBILITY_WORK)?;
    if graph.nodes.is_empty() || graph.edge_records.is_empty() {
        return Ok(None);
    }
    let Some(hierarchy) = graph.nodes[0].hierarchy.clone() else {
        return Ok(None);
    };
    let Ok(level_count) = usize::try_from(hierarchy.level_count()) else {
        return Ok(None);
    };
    if level_count == 0 || level_count > graph.nodes.len() {
        return Ok(None);
    }
    let horizontal = is_horizontal(graph);
    let reverse = root_direction_reverse(graph);
    let mut nodes = Vec::with_capacity(graph.nodes.len());
    let mut rows = vec![Vec::new(); level_count];
    let mut through_order = vec![None; level_count];
    let mut row_center = vec![0.0f64; level_count];
    let mut depths = vec![0.0f64; level_count];
    let mut gaps = vec![0.0f64; level_count];
    let mut can_improve = false;
    let mut can_straighten = false;
    for (index, node) in graph.nodes.iter().enumerate() {
        guard.step()?;
        if node.hierarchy.as_ref() != Some(&hierarchy)
            || node.container.is_some()
            || node.is_container
            || node.fixed_top_left.is_some()
            || !node.nears.is_empty()
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || !matches!(
                node.shape,
                ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
            )
            || node_label_outside(node)
            || (node.has_icon && node.icon_position.is_some_and(LabelPosition::is_outside))
        {
            return Ok(None);
        }
        let Some(source) = measured.nodes.get(node.input_id.0 as usize) else {
            return Ok(None);
        };
        let measured_width = source.size.width;
        let measured_height = source.size.height;
        if measured_width < 2.0
            || measured_height < 2.0
            || (node.shape.has_unit_aspect_ratio() && measured_width != measured_height)
        {
            return Ok(None);
        }
        can_improve = can_improve
            || measured_width < node.rect.size.width
            || measured_height < node.rect.size.height;
        let (mut cross, mut depth) = (measured_width, measured_height);
        if horizontal {
            std::mem::swap(&mut cross, &mut depth);
        }
        let Some(level) = node.hierarchy.as_ref().map(|membership| membership.level()) else {
            return Ok(None);
        };
        let Ok(level) = usize::try_from(level) else {
            return Ok(None);
        };
        if level >= level_count {
            return Ok(None);
        }
        let (desired_width, desired_height) = measured_desired(measured, node.input_id, source);
        let flexible = !node.shape.has_unit_aspect_ratio()
            && if horizontal {
                desired_height.is_none()
            } else {
                desired_width.is_none()
            };
        let center = node.rect.center();
        let (transverse, along) = if horizontal {
            (center.y, center.x)
        } else {
            (center.x, center.y)
        };
        row_center[level] = along;
        gaps[level] = CONNECTED_NODE_GAP;
        rows[level].push(Item {
            variable: index,
            center: transverse,
        });
        depths[level] = depths[level].max(depth);
        nodes.push(VNode {
            cross,
            depth,
            inset: corners.get(&node.input_id).copied().unwrap_or(0.0),
            measured_width,
            measured_height,
            measured_font: source.font_size,
            measured_label: source.label_size,
            flexible,
            level,
            order: 0,
            incoming: Vec::new(),
            outgoing: Vec::new(),
        });
    }
    for (index, edge) in graph.edge_records.iter().enumerate() {
        guard.step()?;
        let (mut low, mut high) = (edge.from.0 as usize, edge.to.0 as usize);
        if low >= nodes.len() || high >= nodes.len() {
            return Ok(None);
        }
        if nodes[low].level > nodes[high].level {
            std::mem::swap(&mut low, &mut high);
        }
        let route = edge.route.read();
        if nodes[high].level == nodes[low].level
            || edge.is_curve
            || edge.invisible
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return Ok(None);
        }
        for level in (nodes[low].level + 1)..nodes[high].level {
            let Some(cross) =
                visibility_crossing(&mut guard, &route, row_center[level], horizontal)?
            else {
                return Ok(None);
            };
            rows[level].push(Item {
                variable: nodes.len() + index,
                center: cross,
            });
            through_order[level].get_or_insert_with(BTreeMap::new);
        }
        nodes[low].outgoing.push(index);
        nodes[high].incoming.push(index);
        can_straighten = can_straighten || route.len() > 2;
        let mut space = CONNECTED_NODE_GAP;
        if let Some(label) = &edge.label {
            let depth = if horizontal {
                label.size.width
            } else {
                label.size.height
            };
            space = space.max(depth.ceil() + 2.0 * MIN_PORT_CLEARANCE);
        }
        let level = nodes[low].level;
        gaps[level] = gaps[level].max(space);
    }
    if !can_improve && !can_straighten {
        return Ok(None);
    }
    let count = nodes.len() + graph.edge_records.len() + 2;
    let left = count - 2;
    let right = count - 1;
    for pass in 0..3 {
        let stretch = pass == 2;
        if stretch && !can_straighten {
            break;
        }
        let mut enlarged = false;
        let mut bounds = Vec::new();
        for (level, row) in rows.iter_mut().enumerate() {
            if pass >= 1 || through_order[level].is_some() {
                row.sort_by(|left, right| left.center.total_cmp(&right.center));
            }
            for (order, item) in row.iter().enumerate() {
                if item.variable < nodes.len() {
                    nodes[item.variable].order = order;
                } else if let Some(order_map) = through_order[level].as_mut() {
                    order_map.insert(item.variable, order);
                }
            }
        }
        let row_centers = stretch.then(|| compact_centers(&rows, &nodes, horizontal));
        for index in 0..nodes.len() {
            let placed_cross = if horizontal {
                nodes[index].measured_height
            } else {
                nodes[index].measured_width
            };
            nodes[index].cross = placed_cross;
            let max_stretched = placed_cross + placed_cross.min(nodes[index].depth);
            guard.add((nodes[index].incoming.len() + nodes[index].outgoing.len() + 1) as i64)?;
            for face_incoming in [true, false] {
                let face = if face_incoming {
                    nodes[index].incoming.clone()
                } else {
                    nodes[index].outgoing.clone()
                };
                let mut ordered = face.clone();
                ordered.sort_by(|&left, &right| {
                    neighbor(left, index, graph, &nodes, &through_order)
                        .cmp(&neighbor(right, index, graph, &nodes, &through_order))
                        .then(left.cmp(&right))
                });
                if face_incoming {
                    nodes[index].incoming = ordered.clone();
                } else {
                    nodes[index].outgoing = ordered.clone();
                }
                if ordered.len() > 1 && nodes[index].flexible {
                    let ends = 2.0 * (MIN_ARROWHEAD_CLEARANCE / 2.0).max(nodes[index].inset.ceil());
                    let mut needed = ends;
                    for position in 1..ordered.len() {
                        needed += visibility_pitch(&ordered, position, graph, horizontal);
                    }
                    nodes[index].cross = nodes[index].cross.max(needed);
                    if stretch {
                        let span = single_port_span(
                            nodes[index].level,
                            &ordered,
                            graph,
                            &nodes,
                            row_centers.as_deref().unwrap_or(&[]),
                        );
                        let width = max_stretched
                            .min(span + 2.0 * FAN_CORNER_INSET.max(nodes[index].inset.ceil()));
                        if span + ends <= max_stretched && width > nodes[index].cross {
                            nodes[index].cross = width;
                            enlarged = true;
                        }
                    }
                }
            }
            for face in [nodes[index].incoming.clone(), nodes[index].outgoing.clone()] {
                let center = (nodes[index].cross / 2.0).floor();
                let inset =
                    center.min((MIN_ARROWHEAD_CLEARANCE / 2.0).max(nodes[index].inset.ceil()));
                let (lo, hi) = if face.len() == 1 {
                    (center, center)
                } else {
                    (inset, nodes[index].cross.floor() - inset)
                };
                for (position, edge_index) in face.iter().copied().enumerate() {
                    let variable = nodes.len() + edge_index;
                    bounds.push(Bound {
                        from: index,
                        to: variable,
                        gap: lo,
                    });
                    bounds.push(Bound {
                        from: variable,
                        to: index,
                        gap: -hi,
                    });
                    if position > 0 {
                        bounds.push(Bound {
                            from: nodes.len() + face[position - 1],
                            to: variable,
                            gap: visibility_pitch(&face, position, graph, horizontal),
                        });
                    }
                }
            }
        }
        for row in &rows {
            let mut previous_width = 0.0;
            for (order, item) in row.iter().enumerate() {
                let width = if item.variable < nodes.len() {
                    nodes[item.variable].cross.ceil()
                } else {
                    0.0
                };
                bounds.push(Bound {
                    from: left,
                    to: item.variable,
                    gap: 0.0,
                });
                bounds.push(Bound {
                    from: item.variable,
                    to: right,
                    gap: width,
                });
                if order > 0 {
                    bounds.push(Bound {
                        from: row[order - 1].variable,
                        to: item.variable,
                        gap: previous_width + NODE_GAP,
                    });
                }
                previous_width = width;
            }
        }
        if stretch && !enlarged {
            break;
        }
        let Some(position) = visibility_coordinates(&mut guard, count, &bounds)? else {
            continue;
        };
        let mut along = vec![0.0; rows.len()];
        for level in 1..rows.len() {
            along[level] = along[level - 1] + depths[level - 1] + gaps[level - 1];
        }
        let end = along.len() - 1;
        let extent = along[end] + depths[end];
        if extent > MAX_GRAPH_SIZE {
            return Ok(None);
        }
        let point = |cross: f64, mut depth: f64| {
            if reverse {
                depth = extent - depth;
            }
            if horizontal {
                Point { x: depth, y: cross }
            } else {
                Point { x: cross, y: depth }
            }
        };
        let mut trial = graph.clone();
        let mut origins = Vec::with_capacity(trial.nodes.len());
        for (index, node) in trial.nodes.iter_mut().enumerate() {
            let placed = &nodes[index];
            let (width, height) = if horizontal {
                (placed.depth, placed.cross)
            } else {
                (placed.cross, placed.depth)
            };
            node.rect.size = Size { width, height };
            if node.font_size.is_some() && placed.measured_font.is_some() {
                node.font_size = placed.measured_font;
            }
            if node.label_size.is_some() && placed.measured_label.is_some() {
                node.label_size = placed.measured_label;
            }
            let mut depth =
                along[placed.level] + ((depths[placed.level] - placed.depth) / 2.0).floor();
            if reverse {
                depth += placed.depth;
            }
            origins.push(point(position[index], depth));
        }
        for (index, origin) in origins.into_iter().enumerate() {
            trial.set_position(NodeId(index as u32), origin);
        }
        for (index, edge) in trial.edge_records.iter().enumerate() {
            let tip = |node_index: usize, neighbor_index: usize| {
                let placed = &nodes[node_index];
                let mut depth =
                    along[placed.level] + ((depths[placed.level] - placed.depth) / 2.0).floor();
                if nodes[neighbor_index].level > placed.level {
                    depth += placed.depth;
                }
                point(position[nodes.len() + index], depth)
            };
            let from = edge.from.0 as usize;
            let to = edge.to.0 as usize;
            edge.route
                .replace(super::RoutePoints::literal(&[tip(from, to), tip(to, from)]));
        }
        return context_result(context, Some(trial));
    }
    context_result(context, None)
}

fn context_result(
    context: &dyn Context,
    trial: Option<super::ArenaGraph>,
) -> Result<Option<super::ArenaGraph>, Error> {
    if let Some(cause) = context.error() {
        return Err(Error::Context {
            location: "HierarchyVisibility".into(),
            cause,
        });
    }
    Ok(trial)
}
fn is_horizontal(graph: &super::ArenaGraph) -> bool {
    // hierarchy/orientation.go IsHorizontal: the first node's container
    // direction, or any SQL table.
    let container_horizontal = if let Some(owner) = graph.topology_node_owner(NodeId(0)) {
        graph
            .owner_graph_direction_entry(owner, graph.active_node_container(NodeId(0)))
            .ok()
            .flatten()
            .is_some_and(|direction| direction.is_horizontal())
    } else {
        matches!(
            graph.directions.get(&None).copied(),
            Some(Direction::Left | Direction::Right)
        )
    };
    container_horizontal
        || graph
            .nodes
            .iter()
            .any(|node| node.shape == ShapeKind::SqlTable)
}

fn root_direction_reverse(graph: &super::ArenaGraph) -> bool {
    // StraightVisibility reverses on Graph.Direction(nil), not the container.
    if let Some(owner) = graph.topology_node_owner(NodeId(0)) {
        return matches!(
            graph
                .owner_graph_direction_entry(owner, None)
                .ok()
                .flatten(),
            Some(super::model::Orientation::Top | super::model::Orientation::Left)
        );
    }
    matches!(
        graph.directions.get(&None).copied(),
        Some(Direction::Up | Direction::Left)
    )
}

fn neighbor(
    edge_index: usize,
    node_index: usize,
    graph: &super::ArenaGraph,
    nodes: &[VNode],
    through_order: &[Option<BTreeMap<usize, usize>>],
) -> usize {
    let edge = &graph.edge_records[edge_index];
    let mut other = edge.from.0 as usize;
    if other == node_index {
        other = edge.to.0 as usize;
    }
    let level = nodes[other].level;
    let node_level = nodes[node_index].level;
    if level + 1 == node_level || node_level + 1 == level {
        return nodes[other].order;
    }
    let (rank, key) = if level > node_level {
        (node_level + 1, nodes.len() + edge_index)
    } else {
        (node_level - 1, nodes.len() + edge_index)
    };
    through_order
        .get(rank)
        .and_then(|order| order.as_ref())
        .and_then(|order| order.get(&key))
        .copied()
        .unwrap_or(0)
}

fn visibility_crossing(
    guard: &mut WorkGuard<'_>,
    route: &[Point],
    along: f64,
    horizontal: bool,
) -> Result<Option<f64>, Error> {
    for segment in route.windows(2) {
        guard.step()?;
        let (start, end) = (segment[0], segment[1]);
        if horizontal {
            if start.y == end.y
                && start.x != end.x
                && start.x.min(end.x) <= along
                && along <= start.x.max(end.x)
            {
                return Ok(Some(start.y));
            }
        } else if start.x == end.x
            && start.y != end.y
            && start.y.min(end.y) <= along
            && along <= start.y.max(end.y)
        {
            return Ok(Some(start.x));
        }
    }
    Ok(None)
}

fn visibility_pitch(
    face: &[usize],
    position: usize,
    graph: &super::ArenaGraph,
    horizontal: bool,
) -> f64 {
    if position <= 1 {
        return MIN_ARROWHEAD_CLEARANCE;
    }
    let Some(label) = &graph.edge_records[face[position - 1]].label else {
        return MIN_ARROWHEAD_CLEARANCE;
    };
    let width = if horizontal {
        label.size.height
    } else {
        label.size.width
    };
    MIN_ARROWHEAD_CLEARANCE.max(width.ceil() + 2.0 * LABEL_PADDING + 2.0)
}

fn visibility_coordinates(
    guard: &mut WorkGuard<'_>,
    count: usize,
    bounds: &[Bound],
) -> Result<Option<Vec<f64>>, Error> {
    let extremum = |guard: &mut WorkGuard<'_>, reverse: bool| -> Result<Option<Vec<f64>>, Error> {
        let mut distance = vec![0.0; count];
        for _ in 0..count {
            guard.add(bounds.len() as i64)?;
            let mut changed = false;
            for bound in bounds {
                let (from, to) = if reverse {
                    (bound.to, bound.from)
                } else {
                    (bound.from, bound.to)
                };
                let next = distance[from] + bound.gap;
                if next > distance[to] {
                    distance[to] = next;
                    changed = true;
                }
            }
            if !changed {
                return Ok(Some(distance));
            }
        }
        Ok(None)
    };
    let Some(mut low) = extremum(guard, false)? else {
        return Ok(None);
    };
    if low[count - 1] > MAX_GRAPH_SIZE {
        return Ok(None);
    }
    let Some(high) = extremum(guard, true)? else {
        return Ok(None);
    };
    let span = low[count - 1];
    for (low, high) in low.iter_mut().zip(high) {
        *low = ((*low + span - high) / 2.0).floor();
    }
    Ok(Some(low))
}

fn compact_centers(rows: &[Vec<Item>], nodes: &[VNode], horizontal: bool) -> Vec<f64> {
    let mut centers = vec![0.0; nodes.len()];
    for row in rows {
        let mut position = 0.0;
        for item in row {
            if item.variable < nodes.len() {
                let width = if horizontal {
                    nodes[item.variable].measured_height
                } else {
                    nodes[item.variable].measured_width
                };
                centers[item.variable] = position + (width / 2.0).floor();
                position += width.ceil();
            }
            position += NODE_GAP;
        }
    }
    centers
}

fn single_port_span(
    level: usize,
    face: &[usize],
    graph: &super::ArenaGraph,
    nodes: &[VNode],
    centers: &[f64],
) -> f64 {
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &edge_index in face {
        let edge = &graph.edge_records[edge_index];
        let mut other = edge.from.0 as usize;
        if nodes[other].level == level {
            other = edge.to.0 as usize;
        }
        let peer = &nodes[other];
        if !((peer.level == level + 1 && peer.incoming.len() == 1)
            || (level > 0 && peer.level + 1 == level && peer.outgoing.len() == 1))
        {
            continue;
        }
        let center = centers.get(other).copied().unwrap_or(0.0);
        lo = lo.min(center);
        hi = hi.max(center);
    }
    (hi - lo).max(0.0)
}

fn node_label_outside(node: &super::ArenaNode) -> bool {
    (node.label_text_present || node.label_size.is_some()) && node.label_position.is_outside()
}

fn measured_desired(input: &Graph, id: NodeId, node: &Node) -> (Option<f64>, Option<f64>) {
    let authored = |bytes: &Option<Vec<u8>>| {
        bytes.as_deref().map(|bytes| {
            std::str::from_utf8(bytes)
                .expect("validated D2 geometry bytes")
                .parse::<i64>()
                .expect("validated D2 geometry integer") as f64
        })
    };
    match &node.d2_authored_geometry {
        Some(attrs) => (authored(&attrs.width), authored(&attrs.height)),
        None => input.tala_desired_dimensions.get(&id).copied().map_or_else(
            || {
                (
                    node.fixed_width.then_some(node.size.width),
                    node.fixed_height.then_some(node.size.height),
                )
            },
            |[width, height]| (width, height),
        ),
    }
}

fn double_border_blocks(graph: &Graph, id: NodeId, node: &Node) -> bool {
    let Some(value) = node_style_text(graph, id, node, "double-border", "doubleBorder") else {
        return false;
    };
    let special = crate::theme_rules::special_rules(graph).outer_container_double_border
        && graph.nodes().any(|(_, child)| child.parent == Some(id))
        && object_level(graph, node) == 1;
    special || crate::parse_d2_bool(&value) != Some(false)
}

fn object_level(graph: &Graph, node: &Node) -> i64 {
    let mut level = 0;
    let mut parent = node.parent;
    while let Some(id) = parent {
        level += 1;
        if level > graph.nodes.len() as i64 {
            break;
        }
        parent = graph
            .nodes
            .get(id.0 as usize)
            .and_then(|parent| parent.parent);
    }
    level
}

fn node_style_text(
    graph: &Graph,
    id: NodeId,
    node: &Node,
    d2_key: &str,
    json_key: &str,
) -> Option<String> {
    if let Some(bytes) = super::routing::paint::node_style(node, d2_key) {
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    let object = graph.source_metadata.as_ref()?.objects.get(&id)?;
    object.value["attributes"]["style"][json_key]["value"]
        .as_str()
        .map(str::to_owned)
}

fn edge_style_text(
    graph: &Graph,
    id: crate::EdgeId,
    d2_key: &str,
    json_key: &str,
) -> Option<String> {
    if let Some(bytes) = graph
        .d2_edge_validation(id)
        .and_then(|validation| validation.attributes.style.get(d2_key))
    {
        return std::str::from_utf8(bytes).ok().map(str::to_owned);
    }
    if d2_key == "stroke-width" {
        if let Some(value) = graph.edge_style(id).stroke_width {
            return Some(value);
        }
    }
    let edge = graph.source_metadata.as_ref()?.edges.get(&id)?;
    edge["attributes"]["style"][json_key]["value"]
        .as_str()
        .map(str::to_owned)
}

/// `strconv.Atoi`: optional sign and digits, no fraction or spaces.
fn go_atoi(value: &str) -> Option<i64> {
    let bytes = value.as_bytes();
    let (sign, digits) = match bytes {
        [b'+', rest @ ..] | [b'-', rest @ ..] if !rest.is_empty() => {
            (if bytes[0] == b'-' { -1 } else { 1 }, rest)
        }
        [b'0'..=b'9', ..] => (1, bytes),
        _ => return None,
    };
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let magnitude = std::str::from_utf8(digits).ok()?.parse::<i64>().ok()?;
    magnitude.checked_mul(sign)
}
