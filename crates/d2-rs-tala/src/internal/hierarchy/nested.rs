// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Nested hierarchy placement from D2 v0.10.1 hierarchy/nested.go.
//!
//! Each real connection is contracted to the sibling graph of its lowest
//! common ancestor. Internal precedence stays inside the child frame, and an
//! external edge pulls the two enclosing blocks into successive ranks.

use super::compound::{
    CompoundBlock, CompoundInterface, compound_endpoint_offset, order_compound_interfaces,
};
use super::hierarchy_placement::{HierarchyPlacement, HierarchySpacing};
use super::limits::{Context, ContextError, Error, WorkGuard};
use crate::{
    Direction, Edge, EdgeArrowheads, EdgeArrows, Graph, LabelPosition, Node, NodeId, Point, Size,
};

const NODE_GAP: f64 = 20.0;

struct Background;

impl Context for Background {
    fn done(&self) -> Option<bool> {
        None
    }
    fn error(&self) -> Option<ContextError> {
        None
    }
}

struct NestedBlock {
    original: NodeId,
    tala_id: i64,
    source_order: usize,
    members: Vec<NodeId>,
    original_center: Point,
    position: Point,
    size: Size,
    level: usize,
    level_count: usize,
    hierarchy_id: usize,
    ranked: bool,
}

struct NestedRanks {
    next_id: usize,
    source_order: Vec<usize>,
}

/// `engine.HasNestedHierarchy`. Flat diagrams stay on the ordinary pipeline.
pub(super) fn has_nested_hierarchy(graph: &super::ArenaGraph) -> bool {
    if graph.nodes.len() > 128 || graph.member_edges().count() > 256 || graph.containers.len() <= 1
    {
        return false;
    }
    if graph.root_hierarchy {
        return true;
    }
    graph
        .nodes
        .iter()
        .any(|node| node.is_container && (node.force_hierarchy || node.hierarchy.is_some()))
}

/// `NestedHierarchyCandidate`'s pre-clone rejection. Authored anchors, near
/// hints, sequences, clusters, invisible nodes, and non-rectangular containers
/// stay on the incumbent.
pub(super) fn nested_candidate_blocked(graph: &super::ArenaGraph) -> bool {
    graph.nodes.iter().any(|node| {
        node.fixed_top_left.is_some()
            || !node.nears.is_empty()
            || node.sequence.is_some()
            || node.cluster.is_some()
            || node.is_invisible
            || (node.is_container
                && !matches!(
                    node.shape,
                    crate::ShapeKind::Rectangle | crate::ShapeKind::Square
                ))
    })
}

/// Place contracted sibling blocks. A `false` result leaves `graph` mutated
/// only on the caller's clone; the candidate builder discards that clone.
pub(super) fn place_nested(
    input: &Graph,
    graph: &mut super::ArenaGraph,
    headers: &mut Vec<NodeId>,
) -> Result<bool, Error> {
    let context = Background;
    let mut guard = WorkGuard::new(Some(&context), "Nested hierarchy", 1_000_000_000)?;
    let mut changed = false;
    let next_id = graph
        .nodes
        .iter()
        .filter_map(|node| node.hierarchy.as_ref().map(|hierarchy| hierarchy.id))
        .max()
        .map_or(1, |id| id + 1);
    let objects = if input.source_object_order.is_empty() {
        &input.node_order_override
    } else {
        &input.source_object_order
    };
    let source_order = if objects.is_empty() {
        (0..input.nodes.len()).collect()
    } else {
        let mut order = vec![0; input.nodes.len()];
        for (index, id) in objects.iter().enumerate() {
            if let Some(slot) = order.get_mut(id.0 as usize) {
                *slot = index;
            }
        }
        order
    };
    let mut ranks = NestedRanks {
        next_id,
        source_order,
    };
    let ok = visit(
        graph,
        None,
        Direction::Down,
        &mut guard,
        &mut changed,
        &mut ranks,
        headers,
    )?;
    Ok(changed && ok)
}

fn direction_of(graph: &super::ArenaGraph, container: Option<NodeId>) -> Option<Direction> {
    graph.directions.get(&container).copied()
}

fn visit(
    graph: &mut super::ArenaGraph,
    parent: Option<NodeId>,
    mut dir: Direction,
    guard: &mut WorkGuard<'_>,
    changed: &mut bool,
    ranks: &mut NestedRanks,
    headers: &mut Vec<NodeId>,
) -> Result<bool, Error> {
    if let Some(own) = direction_of(graph, parent) {
        dir = own;
    }
    let children = graph.containers.get(&parent).unwrap_or_default();
    if children.is_empty() {
        return Ok(true);
    }
    let first_hierarchy = graph.nodes[children[0].0 as usize].hierarchy.clone();
    let mut inferred = first_hierarchy.is_some();
    let mut has_frame = false;
    for &child in &children {
        inferred = inferred && graph.nodes[child.0 as usize].hierarchy == first_hierarchy;
        has_frame = has_frame || graph.nodes[child.0 as usize].is_container;
    }
    let forced = match parent {
        None => graph.root_hierarchy,
        Some(id) => graph.nodes[id.0 as usize].force_hierarchy,
    };
    if has_frame && (forced || inferred) {
        let saved = parent.map(|id| graph.nodes[id.0 as usize].rect.size);
        for &child in &children {
            let mut members = vec![child];
            members.extend(graph.descendants(child));
            for member in members {
                graph.remove_hierarchy_member(member);
            }
        }
        let ok = scope(graph, parent, dir, guard, ranks, headers)?;
        if !ok {
            return Ok(false);
        }
        if let Some(id) = parent {
            let top_level = graph.containers.get(&None).unwrap_or_default();
            let established = graph.nodes[id.0 as usize].container.is_some() || top_level.len() > 1;
            let size = graph.nodes[id.0 as usize].rect.size;
            let saved = saved.unwrap();
            if established {
                if size.width > saved.width || size.height > saved.height {
                    return Ok(false);
                }
                graph.nodes[id.0 as usize].rect.size = saved;
            }
        }
        *changed = true;
        return Ok(true);
    }
    for &child in &children {
        if graph.nodes[child.0 as usize].is_container
            && !visit(graph, Some(child), dir, guard, changed, ranks, headers)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn scope(
    graph: &mut super::ArenaGraph,
    parent: Option<NodeId>,
    mut dir: Direction,
    guard: &mut WorkGuard<'_>,
    ranks: &mut NestedRanks,
    headers: &mut Vec<NodeId>,
) -> Result<bool, Error> {
    if let Some(own) = direction_of(graph, parent) {
        dir = own;
    }
    let children = graph.containers.get(&parent).unwrap_or_default();
    if std::env::var_os("T4_NESTED_TRACE").is_some() {
        eprintln!(
            "scope parent={:?} children={} dir={:?}",
            parent.map(|id| graph.nodes[id.0 as usize].d2_id.clone()),
            children.len(),
            dir
        );
    }
    for &child in &children {
        guard.step()?;
        if graph.nodes[child.0 as usize].is_container
            && !scope(graph, Some(child), dir, guard, ranks, headers)?
        {
            return Ok(false);
        }
    }
    let mut blocks = Vec::with_capacity(children.len());
    let mut owners = vec![None; graph.nodes.len()];
    for (index, &child) in children.iter().enumerate() {
        guard.step()?;
        let mut members = vec![child];
        members.extend(graph.descendants(child));
        for &member in &members {
            owners[member.0 as usize] = Some(index);
        }
        let origin = graph.position(child).unwrap_or_default();
        let size = graph.nodes[child.0 as usize].rect.size;
        blocks.push(NestedBlock {
            original: child,
            tala_id: graph.nodes[child.0 as usize].tala_id,
            source_order: ranks.source_order[graph.nodes[child.0 as usize].input_id.0 as usize],
            members,
            original_center: Point {
                x: origin.x + size.width / 2.0,
                y: origin.y + size.height / 2.0,
            },
            position: Point::default(),
            size,
            level: 0,
            level_count: 0,
            hierarchy_id: 0,
            ranked: false,
        });
    }
    let mut boundary = Vec::new();
    for edge in graph.member_edges() {
        guard.step()?;
        let (Some(from), Some(to)) = (owners[edge.from.0 as usize], owners[edge.to.0 as usize])
        else {
            continue;
        };
        if from == to {
            continue;
        }
        boundary.push(BoundaryEdge {
            from,
            to,
            source_arrow: edge.source_arrow,
            target_arrow: edge.target_arrow,
            source_arrowhead: edge.source_arrowhead.clone(),
            target_arrowhead: edge.target_arrowhead.clone(),
            label: edge.label.clone(),
            tala_id: edge.tala_id,
            reversed_for_layout: edge.reversed_for_layout,
            moving_icon: edge.moving_icon,
            from_offset: compound_endpoint_offset(
                graph,
                edge.from,
                blocks[from].original,
                edge.source_table_column,
            ),
            to_offset: compound_endpoint_offset(
                graph,
                edge.to,
                blocks[to].original,
                edge.target_table_column,
            ),
        });
    }
    if std::env::var_os("T4_NESTED_TRACE").is_some() {
        eprintln!("  boundary={} blocks={}", boundary.len(), blocks.len());
    }
    if boundary.is_empty() {
        if parent.is_none() && blocks.len() > 1 {
            return Ok(false);
        }
        pack_unconstrained(&mut blocks, dir);
    } else if !place_connected(&mut blocks, &boundary, dir, guard, &mut ranks.next_id)? {
        return Ok(false);
    }
    if std::env::var_os("T4_NESTED_TRACE").is_some() {
        for block in &blocks {
            eprintln!(
                "  block {} pos {:.0},{:.0} size {:.0}x{:.0} ranked={}",
                graph.nodes[block.original.0 as usize]
                    .d2_id
                    .as_deref()
                    .unwrap_or("?"),
                block.position.x,
                block.position.y,
                block.size.width,
                block.size.height,
                block.ranked
            );
        }
    }
    let Some((tl, br)) = block_bounds(&blocks) else {
        return Ok(false);
    };
    let mut start = Point::default();
    if let Some(parent) = parent {
        let mut previous = None;
        if graph.nodes[parent.0 as usize].label_size.is_some()
            && !graph.nodes[parent.0 as usize].label_position_fixed
        {
            if !headers.contains(&parent) {
                headers.push(parent);
            }
            previous = Some(graph.nodes[parent.0 as usize].label_position);
            graph.nodes[parent.0 as usize].label_position = LabelPosition::InsideTopCenter;
        }
        let padding = graph.shape_fit_padding_with_children(parent, true);
        let content = Size {
            width: br.x - tl.x,
            height: br.y - tl.y,
        };
        graph.nodes[parent.0 as usize].rect.size =
            graph.bin_pack_shape_dimensions_to_fit(parent, content, padding);
        if std::env::var_os("T4_NESTED_TRACE").is_some() {
            let fitted = graph.bin_pack_shape_dimensions_to_fit(parent, content, padding);
            eprintln!(
                "  fit parent content {:.3}x{:.3} pad {:.3},{:.3},{:.3},{:.3} fitted {:.3}x{:.3} label={:?}",
                content.width,
                content.height,
                padding.left,
                padding.top,
                padding.right,
                padding.bottom,
                fitted.width,
                fitted.height,
                graph.nodes[parent.0 as usize].label_size
            );
        }
        start = graph
            .shape_inside_placement_absolute(parent, content, padding)
            .unwrap_or_else(|| graph.bin_pack_shape_inside_placement(parent, content, padding));
        if let Some(previous) = previous {
            graph.nodes[parent.0 as usize].label_position = previous;
        }
    }
    for block in &blocks {
        let origin = graph.position(block.original).unwrap_or_default();
        let dx = block.position.x - tl.x + start.x - origin.x;
        let dy = block.position.y - tl.y + start.y - origin.y;
        for &member in &block.members {
            if let Some(mut position) = graph.position(member) {
                position.x += dx;
                position.y += dy;
                graph.set_position(member, position);
            }
            if block.ranked && graph.nodes[member.0 as usize].hierarchy.is_none() {
                graph.assign_hierarchy_member(
                    member,
                    block.hierarchy_id,
                    None,
                    block.level,
                    block.level_count,
                );
            }
        }
    }
    guard.finish()?;
    Ok(true)
}

struct BoundaryEdge {
    from: usize,
    to: usize,
    source_arrow: bool,
    target_arrow: bool,
    source_arrowhead: Option<String>,
    target_arrowhead: Option<String>,
    label: Option<crate::EdgeLabel>,
    tala_id: i64,
    reversed_for_layout: bool,
    moving_icon: d2_rs_core::connection_icon::StoredMovingIcon,
    from_offset: Point,
    to_offset: Point,
}

fn pack_unconstrained(blocks: &mut [NestedBlock], dir: Direction) {
    let horizontal = matches!(dir, Direction::Left | Direction::Right);
    let mut order = (0..blocks.len()).collect::<Vec<_>>();
    super::go_sort::sort_by(&mut order, |&a, &b| {
        let (left, right) = (blocks[a].original_center, blocks[b].original_center);
        if horizontal {
            left.y < right.y
        } else {
            left.x < right.x
        }
    });
    let mut offset = 0.0;
    for index in order {
        let block = &mut blocks[index];
        if horizontal {
            block.position = Point {
                x: -block.size.width / 2.0,
                y: offset,
            };
            offset += block.size.height + NODE_GAP;
        } else {
            block.position = Point {
                x: offset,
                y: -block.size.height / 2.0,
            };
            offset += block.size.width + NODE_GAP;
        }
    }
}

fn place_connected(
    blocks: &mut [NestedBlock],
    boundary: &[BoundaryEdge],
    dir: Direction,
    guard: &mut WorkGuard<'_>,
    next_hierarchy_id: &mut usize,
) -> Result<bool, Error> {
    let mut adjacent = vec![Vec::new(); blocks.len()];
    for edge in boundary {
        adjacent[edge.from].push(edge.to);
        adjacent[edge.to].push(edge.from);
    }
    let mut seen = vec![false; blocks.len()];
    let mut components = Vec::new();
    for start in 0..blocks.len() {
        if seen[start] {
            continue;
        }
        let mut component = Vec::new();
        let mut queue = vec![start];
        seen[start] = true;
        while let Some(node) = queue.pop() {
            component.push(node);
            for &next in &adjacent[node] {
                if !seen[next] {
                    seen[next] = true;
                    queue.push(next);
                }
            }
        }
        components.push(component);
    }
    let horizontal = matches!(dir, Direction::Left | Direction::Right);
    for component in &components {
        if component.len() > 1
            && !place_component(blocks, boundary, component, dir, guard, next_hierarchy_id)?
        {
            return Ok(false);
        }
    }
    if components.len() > 1 {
        let mut offset = 0.0;
        for component in &components {
            let slice = component
                .iter()
                .map(|&index| blocks[index].clone_geometry())
                .collect::<Vec<_>>();
            let Some((tl, br)) = geometry_bounds(&slice) else {
                continue;
            };
            let (dx, dy, size) = if horizontal {
                (-tl.x, offset - tl.y, br.y - tl.y)
            } else {
                (offset - tl.x, -tl.y, br.x - tl.x)
            };
            for &index in component {
                blocks[index].position.x += dx;
                blocks[index].position.y += dy;
            }
            offset += size + NODE_GAP;
        }
    }
    Ok(true)
}

fn place_component(
    blocks: &mut [NestedBlock],
    boundary: &[BoundaryEdge],
    component: &[usize],
    dir: Direction,
    guard: &mut WorkGuard<'_>,
    next_hierarchy_id: &mut usize,
) -> Result<bool, Error> {
    let local = component
        .iter()
        .enumerate()
        .map(|(local, &global)| (global, local))
        .collect::<std::collections::BTreeMap<_, _>>();
    let mut input = Graph::with_direction(dir);
    for &index in component {
        let block = &blocks[index];
        input.add_node(Node::new(block.tala_id.to_string(), block.size));
    }
    let mut interfaces = Vec::new();
    for edge in boundary {
        let (Some(&from), Some(&to)) = (local.get(&edge.from), local.get(&edge.to)) else {
            continue;
        };
        let id = input.add_edge(Edge {
            source: NodeId(from as u32),
            target: NodeId(to as u32),
        });
        input.tala_edge_ids[id.0 as usize] = Some(edge.tala_id);
        input.set_edge_arrows(
            id,
            EdgeArrows {
                source: edge.source_arrow,
                target: edge.target_arrow,
            },
        );
        input.set_edge_arrowheads(
            id,
            EdgeArrowheads {
                source: edge.source_arrowhead.clone(),
                target: edge.target_arrowhead.clone(),
            },
        );
        input.set_edge_label(id, edge.label.clone());
        input.set_tala_edge_reversed(id, edge.reversed_for_layout);
        input.set_tala_moving_icon(id, edge.moving_icon);
        interfaces.push(CompoundInterface {
            from,
            to,
            from_offset: edge.from_offset,
            to_offset: edge.to_offset,
        });
    }
    let mut proxy = super::ArenaGraph::from_input_without_tree_routing(&input);
    let nodes = proxy.node_order.clone();
    let edges = proxy
        .member_edges()
        .map(|edge| {
            if edge.source_arrow && !edge.target_arrow {
                (edge.to, edge.from, true)
            } else {
                (edge.from, edge.to, edge.source_arrow != edge.target_arrow)
            }
        })
        .collect::<Vec<_>>();
    let Some(rank) = proxy.rank_hierarchy_component(&nodes, &edges, true) else {
        return Ok(false);
    };
    for &node in &nodes {
        guard.step()?;
        proxy.assign_hierarchy_member(node, 0, None, rank.level[&node], rank.level_count);
    }
    let placement_order = proxy.hierarchy_components(&nodes, &edges).remove(0);
    proxy.compute_cell_size();
    let mut rng = super::go_rng::GoRng::new(0);
    let mut placement = HierarchyPlacement::build(&proxy, &placement_order, &rank, &mut rng);
    let horizontal = matches!(dir, Direction::Left | Direction::Right);
    if horizontal {
        swap_axes(&mut proxy);
    }
    let points =
        placement.place_ranked_nodes_traced(&mut proxy, false, HierarchySpacing::CompactChannels);
    for (node, mut position) in points.0 {
        if horizontal {
            std::mem::swap(&mut position.x, &mut position.y);
        }
        proxy.set_position(node, position);
    }
    if horizontal {
        swap_axes(&mut proxy);
    }
    for &node in &nodes {
        let mut position = proxy.position(node).unwrap_or_default();
        let size = proxy.nodes[node.0 as usize].rect.size;
        if dir == Direction::Left {
            position.x = -position.x - size.width;
        }
        if dir == Direction::Up {
            position.y = -position.y - size.height;
        }
        proxy.set_position(node, position);
    }
    let mut placed = nodes
        .iter()
        .map(|&id| CompoundBlock {
            position: proxy.position(id).unwrap_or_default(),
            size: proxy.nodes[id.0 as usize].rect.size,
            level: rank.level[&id],
        })
        .collect::<Vec<_>>();
    let source_order = component
        .iter()
        .map(|&index| blocks[index].source_order)
        .collect::<Vec<_>>();
    order_compound_interfaces(
        &mut placed,
        &interfaces,
        rank.level_count,
        horizontal,
        guard,
        Some(&source_order),
    )?;
    compact_nested_rows(&mut placed, horizontal);
    let hierarchy_id = *next_hierarchy_id;
    *next_hierarchy_id += 1;
    for (local_index, &global) in component.iter().enumerate() {
        let block = &mut blocks[global];
        block.position = placed[local_index].position;
        block.size = placed[local_index].size;
        block.level = placed[local_index].level;
        block.level_count = rank.level_count;
        block.hierarchy_id = hierarchy_id;
        block.ranked = true;
    }
    Ok(true)
}

fn swap_axes(graph: &mut super::ArenaGraph) {
    for node in &mut graph.nodes {
        std::mem::swap(&mut node.rect.size.width, &mut node.rect.size.height);
    }
    for edge_index in graph.member_edge_indices() {
        let edge = &mut graph.edge_records[edge_index];
        if let Some(label) = edge.label.as_mut() {
            std::mem::swap(&mut label.size.width, &mut label.size.height);
        }
    }
}

fn compact_nested_rows(blocks: &mut [CompoundBlock], horizontal: bool) {
    let mut rows: std::collections::BTreeMap<usize, Vec<usize>> = std::collections::BTreeMap::new();
    for (index, block) in blocks.iter().enumerate() {
        rows.entry(block.level).or_default().push(index);
    }
    for row in rows.values_mut() {
        if row.len() < 2 {
            continue;
        }
        super::go_sort::sort_by(row, |&a, &b| {
            coordinate(&blocks[a], horizontal) < coordinate(&blocks[b], horizontal)
        });
        let first = coordinate(&blocks[row[0]], horizontal);
        let last = coordinate(&blocks[*row.last().unwrap()], horizontal);
        let last_size = extent(&blocks[*row.last().unwrap()], horizontal);
        let mut length = ((row.len() - 1) as f64) * NODE_GAP;
        for &index in row.iter() {
            length += extent(&blocks[index], horizontal);
        }
        if length >= last + last_size - first {
            continue;
        }
        let mut cursor = ((first + last + last_size - length) / 2.0).round();
        for &index in row.iter() {
            let size = extent(&blocks[index], horizontal);
            set_coordinate(&mut blocks[index], horizontal, cursor);
            cursor += size + NODE_GAP;
        }
    }
}

fn coordinate(block: &CompoundBlock, horizontal: bool) -> f64 {
    if horizontal {
        block.position.y
    } else {
        block.position.x
    }
}

fn extent(block: &CompoundBlock, horizontal: bool) -> f64 {
    if horizontal {
        block.size.height
    } else {
        block.size.width
    }
}

fn set_coordinate(block: &mut CompoundBlock, horizontal: bool, value: f64) {
    if horizontal {
        block.position.y = value;
    } else {
        block.position.x = value;
    }
}

fn block_bounds(blocks: &[NestedBlock]) -> Option<(Point, Point)> {
    geometry_bounds(
        &blocks
            .iter()
            .map(|block| (block.position, block.size))
            .collect::<Vec<_>>(),
    )
}

fn geometry_bounds(blocks: &[(Point, Size)]) -> Option<(Point, Point)> {
    let mut iter = blocks.iter();
    let (position, size) = *iter.next()?;
    // Go's Nodes.BoundingBox rounds each node's bottom-right before the max.
    // A half-pixel center (`-width/2`) otherwise loses the pixel that
    // fittedDimensions ceils into the frame.
    let mut tl = position;
    let mut br = Point {
        x: (position.x + size.width).round(),
        y: (position.y + size.height).round(),
    };
    for &(position, size) in iter {
        tl.x = tl.x.min(position.x);
        tl.y = tl.y.min(position.y);
        br.x = br.x.max((position.x + size.width).round());
        br.y = br.y.max((position.y + size.height).round());
    }
    Some((tl, br))
}

impl NestedBlock {
    fn clone_geometry(&self) -> (Point, Size) {
        (self.position, self.size)
    }
}

/// Directed edges that advance along their lowest enclosing flow.
pub(super) fn nested_forward_edges(graph: &super::ArenaGraph) -> (i64, i64) {
    let mut forward = 0;
    let mut separated = 0;
    for edge in graph.member_edges() {
        if edge.invisible || edge.from == edge.to || edge.source_arrow == edge.target_arrow {
            continue;
        }
        let (from, to) = if edge.source_arrow && !edge.target_arrow {
            (edge.to, edge.from)
        } else {
            (edge.from, edge.to)
        };
        let mut parent = graph.nearest_shared_container(from, to);
        let mut dir = direction_of(graph, parent);
        while dir.is_none() {
            let Some(id) = parent else {
                break;
            };
            parent = graph.nodes[id.0 as usize].container;
            dir = direction_of(graph, parent);
        }
        let dir = dir.unwrap_or(Direction::Down);
        let (Some(a), Some(b)) = (graph.position(from), graph.position(to)) else {
            continue;
        };
        let a_size = graph.nodes[from.0 as usize].rect.size;
        let b_size = graph.nodes[to.0 as usize].rect.size;
        let (mut distance, extent) = if matches!(dir, Direction::Left | Direction::Right) {
            (
                (b.x + b_size.width / 2.0) - (a.x + a_size.width / 2.0),
                (a_size.width + b_size.width) / 2.0,
            )
        } else {
            (
                (b.y + b_size.height / 2.0) - (a.y + a_size.height / 2.0),
                (a_size.height + b_size.height) / 2.0,
            )
        };
        if matches!(dir, Direction::Left | Direction::Up) {
            distance = -distance;
        }
        if distance > 0.0 {
            forward += 1;
            if distance >= extent {
                separated += 1;
            }
        }
    }
    (forward, separated)
}

/// Physical wire plus one port clearance per corner.
pub(super) fn nested_wire_cost(graph: &super::ArenaGraph) -> f64 {
    let mut total = 0.0;
    for edge in graph.member_edges() {
        if edge.invisible {
            continue;
        }
        let points = edge.route.read();
        let mut length = 0.0;
        for index in 1..points.len() {
            let a = points[index - 1];
            let b = points[index];
            length += (b.x - a.x).abs() + (b.y - a.y).abs();
        }
        let mut bends = 0.0;
        for index in 2..points.len() {
            let a = points[index - 2];
            let b = points[index - 1];
            let c = points[index];
            if (b.x - a.x) * (c.y - b.y) != (b.y - a.y) * (c.x - b.x) {
                bends += 1.0;
            }
        }
        total += length + bends * NODE_GAP;
    }
    total
}
