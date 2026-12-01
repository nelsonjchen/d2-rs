// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Two facing panels composed into parallel rows, from handoffs.go and
//! hierarchy/handoffs.go (v0.10.0).
use super::routing::paint::{node_style, number_or_unset};
use super::{ArenaGraph, Graph, LabelPosition, NodeId, Point, ShapeKind};
use crate::{Direction, EdgeId};
use std::collections::{BTreeMap, BTreeSet};

/// hierarchy.MaxHandoffRows: six rows bound the joint ordering search to
/// 720 arrangements.
pub(super) const MAX_HANDOFF_ROWS: usize = 6;
/// limits.MaxGraphSize.
const MAX_GRAPH_SIZE: f64 = 30_000.0;

/// handoffs.go supportsHandoffs: two facing panels with automatic dimensions
/// and horizontal flow, read from the source objects.
pub(super) fn supports_handoffs(input: &Graph) -> bool {
    let top = input
        .nodes()
        .filter(|(_, node)| node.parent.is_none())
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    let [first, second] = top[..] else {
        return false;
    };
    if !matches!(
        input.explicit_direction,
        Some(Direction::Right | Direction::Left)
    ) || input.root_hierarchy
        || crate::source_root::has_non_rectangular_shape(input)
        || crate::source_root::has_authored_dimensions(input)
        || input.root_object.as_ref().is_some_and(|root| {
            root.shape != ShapeKind::Rectangle || root.fixed_width || root.fixed_height
        })
        || input.root_grid_rows.is_some()
        || input.root_grid_columns.is_some()
    {
        return false;
    }
    let children = |parent: NodeId| {
        input
            .nodes()
            .filter(move |(_, node)| node.parent == Some(parent))
            .count()
    };
    let rows = children(first);
    if !(2..=MAX_HANDOFF_ROWS).contains(&rows)
        || children(second) != rows
        || input.nodes.len() != 2 + 2 * rows
        || input.edges.len() < rows
        || input.edges.len() > rows * (rows + 1) / 2
        || !super::routing::supports_route_refinements(input)
    {
        return false;
    }
    for (id, node) in input.nodes() {
        let authored_label_position = node.d2_authored_geometry.as_ref().map_or(
            node.label_position != LabelPosition::Unset,
            |geometry| {
                geometry
                    .attributes
                    .as_deref()
                    .is_some_and(|attributes| attributes.label_position.is_some())
            },
        );
        if node.shape != ShapeKind::Rectangle
            || node.force_hierarchy
            || node.locked_position.is_some()
            || node.constrained_x.is_some()
            || node.constrained_y.is_some()
            || node
                .d2_authored_geometry
                .as_ref()
                .is_some_and(|geometry| geometry.left.is_some() || geometry.top.is_some())
            || node.d2_near_key.is_some()
            || node.near.is_some()
            || node.canvas_position.is_some()
            || authored_label_position
            || node.direction.is_some()
            || node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || input.node_has_language(id)
            || node_style(node, "opacity").map_or_else(
                || node.d2_tala_attributes.is_some_and(|attrs| attrs.opacity),
                |value| {
                    std::str::from_utf8(value)
                        .ok()
                        .and_then(d2_rs_core::parse_d2_float)
                        != Some(1.0)
                },
            )
        {
            return false;
        }
        if children(id) > 0 && (node.fixed_width || node.fixed_height) {
            return false;
        }
    }
    input.edges().all(|(id, _)| {
        let arrows = input.edge_arrows(id);
        let declarations = input.edge_arrowhead_declarations(id);
        arrows.source != arrows.target
            && declarations.source.is_none()
            && declarations.target.is_none()
            && input
                .edge_label(id)
                .is_none_or(|label| label.text.is_empty())
            && input
                .edge_styles
                .get(id.0 as usize)
                .is_none_or(|style| number_or_unset(style.opacity.as_deref(), 1.0))
    })
}

/// handoffs.go supportsGroupedHandoffs. Compound panels may have unequal leaf
/// counts; at least one panel child must itself contain children.
pub(super) fn supports_grouped_handoffs(input: &Graph) -> bool {
    let roots = input
        .nodes()
        .filter(|(_, node)| node.parent.is_none())
        .map(|(id, _)| id)
        .collect::<Vec<_>>();
    if roots.len() != 2
        || input
            .explicit_direction
            .is_some_and(|direction| !matches!(direction, Direction::Right | Direction::Left))
        || input.root_hierarchy && input.explicit_direction.is_none()
        || grouped_root_shape_rejected(input)
        || crate::source_root::has_authored_dimensions(input)
        || input.root_grid_rows.is_some()
        || input.root_grid_columns.is_some()
        || input.nodes.len() > super::grouped_handoffs::MAX_ITEMS
        || input.edges.len() > super::grouped_handoffs::MAX_ITEMS
        || !super::routing::supports_route_refinements(input)
    {
        return false;
    }
    let children = |parent: NodeId| {
        input
            .nodes()
            .filter(move |(_, node)| node.parent == Some(parent))
            .map(|(id, _)| id)
            .collect::<Vec<_>>()
    };
    let mut grouped = false;
    for root in roots {
        let kids = children(root);
        if kids.is_empty() {
            return false;
        }
        for kid in kids {
            grouped |= !children(kid).is_empty();
        }
    }
    let containers = input
        .nodes()
        .filter_map(|(_, node)| node.parent)
        .collect::<BTreeSet<_>>();
    if !grouped || grouped_z_index_set(input) {
        return false;
    }
    input.nodes().all(|(id, node)| {
        let authored_label_position = node.d2_authored_geometry.as_ref().is_some_and(|geometry| {
            geometry
                .attributes
                .as_deref()
                .is_some_and(|attributes| attributes.label_position.is_some())
        });
        let container = containers.contains(&id);
        let rejected = node.shape != ShapeKind::Rectangle
            || node.force_hierarchy
            || node.locked_position.is_some()
            || node.constrained_x.is_some()
            || node.constrained_y.is_some()
            || node
                .d2_authored_geometry
                .as_ref()
                .is_some_and(|geometry| geometry.left.is_some() || geometry.top.is_some())
            || node.d2_near_key.is_some()
            || node.near.is_some()
            || node.canvas_position.is_some()
            || authored_label_position
            || node.direction.is_some()
            || node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || input.node_has_language(id)
            || opacity_rejects(node)
            || container && (node.fixed_width || node.fixed_height)
            || container
                && !matches!(
                    node.label_position,
                    LabelPosition::Unset
                        | LabelPosition::InsideTopCenter
                        | LabelPosition::InsideBottomCenter
                );
        !rejected
    }) && input.edges().all(|(id, _)| {
        let arrows = input.edge_arrows(id);
        let declarations = input.edge_arrowhead_declarations(id);
        arrows.source != arrows.target
            && declarations.source.is_none()
            && declarations.target.is_none()
            && input
                .edge_styles
                .get(id.0 as usize)
                .is_none_or(|style| number_or_unset(style.opacity.as_deref(), 1.0))
    })
}

fn grouped_root_shape_rejected(input: &Graph) -> bool {
    let Some(shape) = input
        .source_root
        .as_ref()
        .and_then(|root| root.get("attributes"))
        .and_then(|attrs| attrs.get("shape"))
        .and_then(|shape| shape.get("value"))
        .and_then(|value| value.as_str())
    else {
        return false;
    };
    !shape.is_empty() && shape != "rectangle" && shape != "hierarchy"
}

fn grouped_z_index_set(input: &Graph) -> bool {
    input.source_metadata.as_deref().is_some_and(|source| {
        source
            .objects
            .values()
            .any(|object| object.value["zIndex"].as_i64().unwrap_or(0) != 0)
            || source
                .edges
                .values()
                .any(|edge| edge["zIndex"].as_i64().unwrap_or(0) != 0)
    })
}

fn opacity_rejects(node: &crate::Node) -> bool {
    node_style(node, "opacity").map_or_else(
        || node.d2_tala_attributes.is_some_and(|attrs| attrs.opacity),
        |value| {
            std::str::from_utf8(value)
                .ok()
                .and_then(d2_rs_core::parse_d2_float)
                != Some(1.0)
        },
    )
}

/// hierarchy/handoffs.go uniqueHandoffRows: a perfect matching found by
/// peeling forced rows.
fn unique_handoff_rows(
    graph: &ArenaGraph,
    from: &[NodeId],
    to: &[NodeId],
) -> Option<Vec<(NodeId, NodeId)>> {
    let mut available = to.iter().copied().collect::<BTreeSet<_>>();
    let mut rows = vec![None::<NodeId>; from.len()];
    for _ in 0..from.len() {
        let mut found = false;
        for (index, &node) in from.iter().enumerate() {
            if rows[index].is_some() {
                continue;
            }
            let mut only = None;
            for edge in graph.nodes[node.0 as usize].edges.read().iter() {
                let target = graph.edge_records[edge.0 as usize].to;
                if !available.contains(&target) {
                    continue;
                }
                if only.is_some() {
                    only = None;
                    break;
                }
                only = Some(target);
            }
            if let Some(target) = only {
                rows[index] = Some(target);
                available.remove(&target);
                found = true;
                break;
            }
        }
        if !found {
            return None;
        }
    }
    Some(
        from.iter()
            .copied()
            .zip(rows.into_iter().map(|row| row.expect("matched row")))
            .collect(),
    )
}

/// hierarchy/handoffs.go orderHandoffRows: crossings, then the distance from
/// each primary row, then displacement from declaration order.
fn order_handoff_rows(
    rows: &[(NodeId, NodeId)],
    connections: &[(usize, usize)],
) -> Vec<(NodeId, NodeId)> {
    struct Search<'a> {
        rows: &'a [(NodeId, NodeId)],
        connections: &'a [(usize, usize)],
        best_cost: [i64; 3],
        min_cost: [i64; 3],
        best: Vec<(NodeId, NodeId)>,
        order: Vec<usize>,
        position: Vec<usize>,
    }
    fn visit(search: &mut Search<'_>, depth: usize, used: usize) {
        if search.best_cost == search.min_cost {
            return;
        }
        let count = search.rows.len();
        if depth < count {
            for index in 0..count {
                if used & (1 << index) == 0 {
                    search.order[depth] = index;
                    search.position[index] = depth;
                    visit(search, depth + 1, used | (1 << index));
                }
            }
            return;
        }
        let mut cost = [0_i64; 3];
        for (index, &(from, to)) in search.connections.iter().enumerate() {
            let a = search.position[from] as i64;
            let b = search.position[to] as i64;
            cost[1] += (a - b).abs();
            for &(other_from, other_to) in &search.connections[..index] {
                if (a - search.position[other_from] as i64) * (b - search.position[other_to] as i64)
                    < 0
                {
                    cost[0] += 1;
                }
            }
        }
        for (index, &at) in search.position.iter().enumerate() {
            cost[2] += (at as i64 - index as i64).abs();
        }
        if cost < search.best_cost {
            search.best_cost = cost;
            search.best = search.order.iter().map(|&at| search.rows[at]).collect();
        }
    }
    let mut search = Search {
        rows,
        connections,
        best_cost: [i64::MAX; 3],
        min_cost: [0, connections.len() as i64 - rows.len() as i64, 0],
        best: Vec::new(),
        order: vec![0; rows.len()],
        position: vec![0; rows.len()],
    };
    visit(&mut search, 0, 0);
    search.best
}

/// hierarchy/handoffs.go PlaceHandoffs. Geometry is committed together after
/// every port fits; returns whether the graph changed.
pub(super) fn place_handoffs(graph: &mut ArenaGraph) -> bool {
    let roots = graph
        .containers
        .get(&None)
        .map(|roots| roots.into_iter().collect::<Vec<_>>())
        .unwrap_or_default();
    let edges = graph.edge_order.read().to_vec();
    let direction = graph.scoring_directions.get(&None).copied();
    if roots.len() != 2
        || edges.is_empty()
        || edges.len() > MAX_HANDOFF_ROWS * (MAX_HANDOFF_ROWS + 1) / 2
        || !matches!(direction, Some(Direction::Right | Direction::Left))
    {
        return false;
    }
    let first = &graph.edge_records[edges[0].0 as usize];
    let (Some(source), Some(target)) = (
        graph.nodes[first.from.0 as usize].container,
        graph.nodes[first.to.0 as usize].container,
    ) else {
        return false;
    };
    if source == target
        || graph.nodes[source.0 as usize].container.is_some()
        || graph.nodes[target.0 as usize].container.is_some()
    {
        return false;
    }
    let members = |container: NodeId| {
        graph
            .containers
            .get(&Some(container))
            .map(|nodes| nodes.into_iter().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let (mut from, to) = (members(source), members(target));
    if from.len() != to.len()
        || from.len() < 2
        || from.len() > MAX_HANDOFF_ROWS
        || graph.node_order.len() != from.len() * 2 + 2
    {
        return false;
    }
    let mut seen = BTreeSet::new();
    for &edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        let (from_node, to_node) = (
            &graph.nodes[edge.from.0 as usize],
            &graph.nodes[edge.to.0 as usize],
        );
        if !seen.insert((edge.from, edge.to))
            || from_node.container != Some(source)
            || to_node.container != Some(target)
            || from_node.is_invisible
            || to_node.is_invisible
            || edge.source_arrow
            || !edge.target_arrow
            || edge.invisible
            || edge.is_curve
            || edge.label.is_some()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return false;
        }
    }
    // Declaration order: the source objects' order.
    from.sort_by_key(|node| graph.nodes[node.0 as usize].input_id.0);
    let Some(rows) = unique_handoff_rows(graph, &from, &to) else {
        return false;
    };
    let row_index = rows
        .iter()
        .enumerate()
        .flat_map(|(index, &(a, b))| [(a, index), (b, index)])
        .collect::<BTreeMap<_, _>>();
    let connections = edges
        .iter()
        .map(|edge| {
            let edge = &graph.edge_records[edge.0 as usize];
            (row_index[&edge.from], row_index[&edge.to])
        })
        .collect::<Vec<_>>();
    let rows = order_handoff_rows(&rows, &connections);

    const INSET: f64 = 24.0;
    const CORRIDOR: f64 = 80.0;
    const ROW_GAP: f64 = 26.0;
    let mut widths = [0.0_f64; 2];
    // Clone clears the seed's placement flags, and D2 input supplies no
    // earlier title position, so every panel title is automatic here.
    let mut top_title = 0.0_f64;
    let bottom_title = 0.0_f64;
    for (index, root) in [source, target].into_iter().enumerate() {
        if let Some(label) = graph.nodes[root.0 as usize].label_size {
            widths[index] = label.width;
            top_title = top_title.max(label.height);
        }
        for child in members(root) {
            let child = &graph.nodes[child.0 as usize];
            // Integer shape bounds need at least one interior pixel for the
            // primary port between the two corners of a vertical face.
            if child.rect.size.height < 2.0 {
                return false;
            }
            widths[index] = widths[index].max(child.rect.size.width);
            if let Some(label) = child.label_size
                && (ArenaGraph::label_position_is_outside(child.label_position)
                    || label.width > child.rect.size.width
                    || label.height > child.rect.size.height)
            {
                return false;
            }
        }
        widths[index] += 2.0 * INSET;
    }
    let size = |node: NodeId| graph.nodes[node.0 as usize].rect.size;
    let mut y = top_title + 20.0;
    let mut positions = BTreeMap::<NodeId, Point>::new();
    let mut indices = BTreeMap::<NodeId, i64>::new();
    for (index, &(row_from, row_to)) in rows.iter().enumerate() {
        let (from_size, to_size) = (size(row_from), size(row_to));
        let height = from_size.height.max(to_size.height);
        positions.insert(
            row_from,
            Point {
                x: widths[0] - INSET - from_size.width,
                y: y + (height - from_size.height) / 2.0,
            },
        );
        positions.insert(
            row_to,
            Point {
                x: widths[0] + CORRIDOR + INSET,
                y: y + (height - to_size.height) / 2.0,
            },
        );
        indices.insert(row_from, index as i64);
        indices.insert(row_to, index as i64);
        y += height + ROW_GAP;
    }
    let height = y - ROW_GAP + INSET + bottom_title;
    positions.insert(source, Point { x: 0.0, y: 0.0 });
    positions.insert(
        target,
        Point {
            x: widths[0] + CORRIDOR,
            y: 0.0,
        },
    );
    // Keep every secondary port on the side of its matching center port that
    // faces the other row. More distant rows get the outermost slots.
    let mut slots = BTreeMap::<EdgeId, (f64, f64)>::new();
    for &(row_from, row_to) in &rows {
        for node in [row_from, row_to] {
            let delta = |edge: EdgeId| {
                let edge = &graph.edge_records[edge.0 as usize];
                indices[&edge.from] + indices[&edge.to] - 2 * indices[&node]
            };
            let (mut above, mut below) = (Vec::new(), Vec::new());
            for edge in graph.nodes[node.0 as usize].edges.read().iter().copied() {
                match delta(edge) {
                    d if d < 0 => above.push(edge),
                    d if d > 0 => below.push(edge),
                    _ => {}
                }
            }
            for (sign, mut group) in [above, below].into_iter().enumerate() {
                if group.is_empty() {
                    continue;
                }
                let pitch =
                    12.0_f64.min(((size(node).height / 2.0 - 6.0) / group.len() as f64).floor());
                if pitch < 10.0 {
                    return false;
                }
                let multiplier = 2 * sign as i64 - 1;
                group.sort_by_key(|&edge| multiplier * delta(edge));
                for (index, edge) in group.into_iter().enumerate() {
                    let offset = (multiplier * (index as i64 + 1)) as f64 * pitch;
                    let slot = slots.entry(edge).or_default();
                    if node == graph.edge_records[edge.0 as usize].from {
                        slot.0 = offset;
                    } else {
                        slot.1 = offset;
                    }
                }
            }
        }
    }
    let flip = direction == Some(Direction::Left);
    let total_width = widths[0] + CORRIDOR + widths[1];
    if total_width > MAX_GRAPH_SIZE || height > MAX_GRAPH_SIZE {
        return false;
    }
    let mut routes = Vec::with_capacity(edges.len());
    for &edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        let (p, q) = (positions[&edge.from], positions[&edge.to]);
        let slot = slots.get(&edge_id).copied().unwrap_or_default();
        let (from_size, to_size) = (size(edge.from), size(edge.to));
        let mut a = Point {
            x: p.x + from_size.width,
            y: p.y + from_size.height / 2.0 + slot.0,
        };
        let mut b = Point {
            x: q.x,
            y: q.y + to_size.height / 2.0 + slot.1,
        };
        // Above this slope, separate rows begin reading like a vertical fan.
        if (a.y - b.y).abs() > 1.4 * (b.x - a.x) {
            return false;
        }
        if flip {
            a.x = total_width - a.x;
            b.x = total_width - b.x;
        }
        routes.push([a, b]);
    }
    graph.nodes[source.0 as usize].rect.size.width = widths[0];
    graph.nodes[target.0 as usize].rect.size.width = widths[1];
    graph.nodes[source.0 as usize].rect.size.height = height;
    graph.nodes[target.0 as usize].rect.size.height = height;
    for root in roots {
        let root = &mut graph.nodes[root.0 as usize];
        if root.label_size.is_some() {
            root.label_position = LabelPosition::InsideTopCenter;
        }
    }
    for (node, mut position) in positions {
        if flip {
            position.x = total_width - position.x - graph.nodes[node.0 as usize].rect.size.width;
        }
        graph.set_position(node, position);
    }
    for (edge_id, route) in edges.into_iter().zip(routes) {
        graph.edge_records[edge_id.0 as usize]
            .route
            .replace(super::RoutePoints::literal(&route));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edge, EdgeArrows, Node, Size};

    #[test]
    fn handoff_admission_respects_authored_root_and_panel_constraints() {
        // Pinned Go TestHandoffFallbacks checks both source shape guards.
        let mut graph = Graph::with_direction(Direction::Right);
        let mut add_node = |name, parent| {
            let mut node = Node::new(
                name,
                Size {
                    width: 80.0,
                    height: 60.0,
                },
            );
            node.parent = parent;
            node.d2_tala_attributes = Some(Default::default());
            graph.add_node(node)
        };
        let source = add_node("source", None);
        let target = add_node("target", None);
        let a = add_node("source.a", Some(source));
        let b = add_node("source.b", Some(source));
        let c = add_node("target.a", Some(target));
        let d = add_node("target.b", Some(target));
        for (source, target) in [(a, c), (b, d)] {
            let edge = graph.add_edge(Edge { source, target });
            graph.set_edge_arrows(
                edge,
                EdgeArrows {
                    source: false,
                    target: true,
                },
            );
        }
        assert!(supports_handoffs(&graph));

        graph.root_hierarchy = true;
        let root_admitted = supports_handoffs(&graph);
        graph.root_hierarchy = false;
        graph.node_mut(target).unwrap().force_hierarchy = true;
        let panel_admitted = supports_handoffs(&graph);
        assert_eq!((root_admitted, panel_admitted), (false, false));
        graph.node_mut(target).unwrap().force_hierarchy = false;

        for attributes in [
            serde_json::json!({"width": {"value": "0"}}),
            serde_json::json!({"height": {"value": "500"}}),
            serde_json::json!({"shape": {"value": "circle"}}),
        ] {
            graph.source_root = Some(serde_json::json!({"attributes": attributes}));
            assert!(!supports_handoffs(&graph), "{attributes}");
        }
        graph.source_root = Some(serde_json::json!({
            "attributes": {"shape": {"value": "rectangle"}, "width": null, "height": null}
        }));
        assert!(supports_handoffs(&graph));
    }
}
