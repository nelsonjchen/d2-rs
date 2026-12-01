// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Clustered two-panel handoffs from hierarchy/grouped_handoffs.go,
//! grouped_order.go and grouped_captions.go (v0.10.1).

use super::{ArenaGraph, EdgeId, LabelPosition, LayoutError, NodeId, Point, Rect, Size};
use crate::Direction;
use std::collections::BTreeMap;

pub(super) const MAX_ITEMS: usize = 64;
const NODE_GAP: f64 = 20.0;
const CONNECTED_NODE_GAP: f64 = 60.0;
const MIN_ARROWHEAD_CLEARANCE: f64 = 20.0;
const MIN_PORT_CLEARANCE: f64 = 20.0;
const MAX_HANDOFF_SLOPE: f64 = 1.4;
const LABEL_PADDING: f64 = 5.0;
const CAPTION_INSET: f64 = 2.0 * LABEL_PADDING;
const MAX_GRAPH_SIZE: f64 = 30_000.0;
const ORDER_WORK_LIMIT: i64 = 2_000_000;

/// hierarchy.PlaceGroupedHandoffs. `declaration` is the source object index.
pub(super) fn place_grouped_handoffs(
    graph: &mut ArenaGraph,
    declaration: &BTreeMap<NodeId, i32>,
) -> Result<bool, LayoutError> {
    let roots = graph.containers.get(&None).unwrap_or_default();
    let edges = graph.edge_order.read().to_vec();
    let direction = graph.scoring_directions.get(&None).copied();
    if roots.len() != 2
        || edges.is_empty()
        || graph.nodes.len() > MAX_ITEMS
        || edges.len() > MAX_ITEMS
        || direction
            .is_some_and(|direction| !matches!(direction, Direction::Right | Direction::Left))
    {
        return Ok(false);
    }
    let first = &graph.edge_records[edges[0].0 as usize];
    let Some((source, target)) = directed_endpoints(first) else {
        return Ok(false);
    };
    let panels = [root_of(graph, source), root_of(graph, target)];
    if panels[0] == panels[1] {
        return Ok(false);
    }
    let mut leaves = [Vec::new(), Vec::new()];
    let mut index = BTreeMap::new();
    for side in 0..2 {
        for leaf in graph.descendants(panels[side]) {
            let node = &graph.nodes[leaf.0 as usize];
            if node.is_container {
                continue;
            }
            let label = node.label_size;
            if node.edges.is_empty()
                || node.is_invisible
                || node.rect.size.height < 2.0
                || label.is_some_and(|label| {
                    node.label_position.is_outside()
                        || label.height > node.rect.size.height
                        || label.width > node.rect.size.width
                })
            {
                return Ok(false);
            }
            leaves[side].push(leaf);
        }
        if leaves[side].is_empty() {
            return Ok(false);
        }
        leaves[side].sort_by_key(|leaf| {
            let input_id = graph.nodes[leaf.0 as usize].input_id;
            declaration
                .get(&input_id)
                .copied()
                .unwrap_or(input_id.0 as i32)
        });
        for (offset, leaf) in leaves[side].iter().copied().enumerate() {
            index.insert(leaf, offset);
        }
    }
    let mut links = Vec::new();
    let mut seen = BTreeMap::new();
    for edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        let Some((from, to)) = directed_endpoints(edge) else {
            return Ok(false);
        };
        if graph.nodes[from.0 as usize].is_container
            || graph.nodes[to.0 as usize].is_container
            || root_of(graph, from) != panels[0]
            || root_of(graph, to) != panels[1]
            || edge.is_curve
            || edge.is_invisible()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return Ok(false);
        }
        let Some(&from_index) = index.get(&from) else {
            return Ok(false);
        };
        let Some(&to_index) = index.get(&to) else {
            return Ok(false);
        };
        let pair = [from_index, to_index];
        if seen.insert(pair, ()).is_some() {
            return Ok(false);
        }
        links.push(pair);
    }
    let Some(rank) = order_leaves(graph, &leaves, &links)? else {
        return Ok(false);
    };
    for side in &leaves {
        for leaf in side {
            let node = &graph.nodes[leaf.0 as usize];
            let needed = node.edges.len() as f64 * MIN_ARROWHEAD_CLEARANCE;
            if node.edges.len() > 1 && node.rect.size.height < needed {
                if node.desired_height.is_some()
                    || matches!(
                        node.shape,
                        crate::ShapeKind::Circle | crate::ShapeKind::RealSquare
                    )
                    || needed
                        > node.rect.size.height + node.rect.size.width.min(node.rect.size.height)
                {
                    return Ok(false);
                }
                graph.nodes[leaf.0 as usize].rect.size.height = needed;
            }
        }
    }
    for (side, panel) in panels.into_iter().enumerate() {
        pack_panel(graph, panel, &rank, side == 0, 0.0);
    }
    let drawn = draw_handoffs(
        graph,
        panels,
        &leaves,
        &rank,
        direction == Some(Direction::Left),
    );
    crate::internal::check_cancellation()?;
    Ok(drawn)
}

fn root_of(graph: &ArenaGraph, mut node: NodeId) -> NodeId {
    while let Some(parent) = graph.nodes[node.0 as usize].container {
        node = parent;
    }
    node
}

fn directed_endpoints(edge: &super::ArenaEdge) -> Option<(NodeId, NodeId)> {
    if edge.source_arrow == edge.target_arrow {
        return None;
    }
    if edge.source_arrow {
        Some((edge.to, edge.from))
    } else {
        Some((edge.from, edge.to))
    }
}

fn order_leaves(
    graph: &ArenaGraph,
    leaves: &[Vec<NodeId>; 2],
    links: &[[usize; 2]],
) -> Result<Option<BTreeMap<NodeId, i32>>, LayoutError> {
    let limit = ORDER_WORK_LIMIT / links.len() as i64 / links.len() as i64;
    let left = panel_order_count(graph, &leaves[0], limit);
    if left > limit {
        return Ok(Some(sweep_leaves(graph, leaves, links)?));
    }
    let right = panel_order_count(graph, &leaves[1], limit / left);
    if right > limit / left {
        return Ok(Some(sweep_leaves(graph, leaves, links)?));
    }
    let mut work = left * right * (links.len() * links.len()) as i64;
    for (side, count) in [left, right].into_iter().enumerate() {
        let depth = leaves[side]
            .iter()
            .map(|leaf| {
                let mut depth = 0;
                let mut node = Some(*leaf);
                while let Some(current) = node {
                    depth += 1;
                    node = graph.nodes[current.0 as usize].container;
                }
                depth
            })
            .max()
            .unwrap_or(0);
        work += count * (leaves[side].len() * (depth + 2)) as i64;
    }
    if work > ORDER_WORK_LIMIT {
        return Ok(Some(sweep_leaves(graph, leaves, links)?));
    }
    let mut orders = [Vec::new(), Vec::new()];
    for side in 0..2 {
        orders[side] = panel_orders(graph, &leaves[side])?;
    }
    let mut best = [i64::MAX, i64::MAX];
    let mut chosen = [Vec::new(), Vec::new()];
    for left in &orders[0] {
        for right in &orders[1] {
            crate::internal::check_cancellation()?;
            let cost = order_cost(left, right, links);
            if cost < best {
                best = cost;
                chosen = [left.clone(), right.clone()];
            }
        }
    }
    Ok(Some(grouped_rank(graph, leaves, &chosen)))
}

fn panel_order_count(graph: &ArenaGraph, leaves: &[NodeId], limit: i64) -> i64 {
    let mut seen = BTreeMap::new();
    let mut children = BTreeMap::new();
    let mut count = 1i64;
    for leaf in leaves {
        let mut node = *leaf;
        while let Some(parent) = graph.nodes[node.0 as usize].container {
            if seen.insert(node, ()).is_some() {
                break;
            }
            let degree = children.entry(parent).or_insert(0);
            *degree += 1;
            let degree = *degree;
            if count > limit / degree {
                return limit + 1;
            }
            count *= degree;
            node = parent;
        }
    }
    count
}

fn panel_orders(graph: &ArenaGraph, leaves: &[NodeId]) -> Result<Vec<Vec<i32>>, LayoutError> {
    let mut groups: BTreeMap<NodeId, u64> = BTreeMap::new();
    for (offset, leaf) in leaves.iter().copied().enumerate() {
        let mut node = graph.nodes[leaf.0 as usize].container;
        while let Some(current) = node {
            *groups.entry(current).or_insert(0) |= 1u64 << offset;
            node = graph.nodes[current.0 as usize].container;
        }
    }
    let all = (1u64 << leaves.len()) - 1;
    let mut order = vec![0; leaves.len()];
    let mut result = Vec::new();
    fn visit(
        graph: &ArenaGraph,
        leaves: &[NodeId],
        groups: &BTreeMap<NodeId, u64>,
        all: u64,
        used: u64,
        previous: Option<NodeId>,
        order: &mut [i32],
        result: &mut Vec<Vec<i32>>,
    ) -> Result<(), LayoutError> {
        crate::internal::check_cancellation()?;
        if used == all {
            result.push(order.to_vec());
            return Ok(());
        }
        let mut remaining = all & !used;
        let mut node = previous;
        while let Some(current) = node {
            if let Some(group) = groups.get(&current).copied() {
                let next = remaining & group;
                if next != 0 {
                    remaining = next;
                    break;
                }
            }
            node = graph.nodes[current.0 as usize].container;
        }
        while remaining != 0 {
            let offset = remaining.trailing_zeros() as usize;
            let bit = 1u64 << offset;
            remaining &= !bit;
            order[offset] = used.count_ones() as i32;
            visit(
                graph,
                leaves,
                groups,
                all,
                used | bit,
                graph.nodes[leaves[offset].0 as usize].container,
                order,
                result,
            )?;
        }
        Ok(())
    }
    visit(
        graph,
        leaves,
        &groups,
        all,
        0,
        None,
        &mut order,
        &mut result,
    )?;
    Ok(result)
}

fn sweep_leaves(
    graph: &ArenaGraph,
    leaves: &[Vec<NodeId>; 2],
    links: &[[usize; 2]],
) -> Result<BTreeMap<NodeId, i32>, LayoutError> {
    let mut children: BTreeMap<NodeId, Vec<NodeId>> = BTreeMap::new();
    let mut indices = BTreeMap::new();
    let mut seen = BTreeMap::new();
    let mut roots = [NodeId(0), NodeId(0)];
    for (side, group) in leaves.iter().enumerate() {
        for (offset, leaf) in group.iter().copied().enumerate() {
            indices.insert(leaf, offset);
            let mut node = Some(leaf);
            while let Some(current) = node {
                if seen.insert(current, ()).is_some() {
                    break;
                }
                match graph.nodes[current.0 as usize].container {
                    None => roots[side] = current,
                    Some(parent) => children.entry(parent).or_default().push(current),
                }
                node = graph.nodes[current.0 as usize].container;
            }
        }
    }
    let order = |side: usize, centers: Option<&BTreeMap<NodeId, (i32, i32)>>| -> Vec<i32> {
        let mut ranks = vec![0; leaves[side].len()];
        let mut at = 0;
        let walk = |node: NodeId, ranks: &mut [i32], at: &mut i32| {
            fn rec(
                node: NodeId,
                children: &BTreeMap<NodeId, Vec<NodeId>>,
                indices: &BTreeMap<NodeId, usize>,
                centers: Option<&BTreeMap<NodeId, (i32, i32)>>,
                ranks: &mut [i32],
                at: &mut i32,
            ) {
                let kids = children.get(&node).map(Vec::as_slice).unwrap_or(&[]);
                if kids.is_empty() {
                    ranks[indices[&node]] = *at;
                    *at += 1;
                    return;
                }
                let mut ordered = kids.to_vec();
                if let Some(centers) = centers {
                    ordered.sort_by(|&left, &right| {
                        let (left_sum, left_count) = centers.get(&left).copied().unwrap_or((0, 0));
                        let (right_sum, right_count) =
                            centers.get(&right).copied().unwrap_or((0, 0));
                        let cross = i64::from(left_sum) * i64::from(right_count)
                            - i64::from(right_sum) * i64::from(left_count);
                        cross.cmp(&0).then_with(|| {
                            kids.iter()
                                .position(|child| *child == left)
                                .cmp(&kids.iter().position(|child| *child == right))
                        })
                    });
                }
                for child in ordered {
                    rec(child, children, indices, centers, ranks, at);
                }
            }
            rec(node, &children, &indices, centers, ranks, at);
        };
        walk(roots[side], &mut ranks, &mut at);
        ranks
    };
    let mut rows = [order(0, None), order(1, None)];
    let mut best = order_cost(&rows[0], &rows[1], links);
    for _ in 0..8 {
        let mut changed = false;
        for side in 0..2 {
            crate::internal::check_cancellation()?;
            let mut centers = BTreeMap::new();
            for pair in links {
                let mut node = Some(leaves[side][pair[side]]);
                while let Some(current) = node {
                    let entry = centers.entry(current).or_insert((0, 0));
                    entry.0 += rows[1 - side][pair[1 - side]];
                    entry.1 += 1;
                    node = graph.nodes[current.0 as usize].container;
                }
            }
            let mut trial = rows.clone();
            trial[side] = order(side, Some(&centers));
            let cost = order_cost(&trial[0], &trial[1], links);
            if cost < best {
                rows = trial;
                best = cost;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    Ok(grouped_rank(graph, leaves, &rows))
}

fn order_cost(left: &[i32], right: &[i32], links: &[[usize; 2]]) -> [i64; 2] {
    let mut cost = [0i64, 0];
    for (offset, pair) in links.iter().enumerate() {
        for other in &links[..offset] {
            if (left[pair[0]] - left[other[0]]) * (right[pair[1]] - right[other[1]]) < 0 {
                cost[0] += 1;
            }
        }
        let delta = (2 * left[pair[0]] + 1) * right.len() as i32
            - (2 * right[pair[1]] + 1) * left.len() as i32;
        cost[1] += i64::from(delta.abs());
    }
    cost
}

fn grouped_rank(
    graph: &ArenaGraph,
    leaves: &[Vec<NodeId>; 2],
    rows: &[Vec<i32>; 2],
) -> BTreeMap<NodeId, i32> {
    let mut rank = BTreeMap::new();
    for (side, group) in leaves.iter().enumerate() {
        for (offset, leaf) in group.iter().copied().enumerate() {
            let mut node = Some(leaf);
            while let Some(current) = node {
                let value = rows[side][offset];
                if rank.get(&current).is_none_or(|existing| value < *existing) {
                    rank.insert(current, value);
                }
                node = graph.nodes[current.0 as usize].container;
            }
        }
    }
    rank
}

fn pack_panel(
    graph: &mut ArenaGraph,
    node: NodeId,
    rank: &BTreeMap<NodeId, i32>,
    source: bool,
    y: f64,
) {
    let children = graph.containers.get(&Some(node)).unwrap_or_default();
    if children.is_empty() {
        let width = graph.nodes[node.0 as usize].rect.size.width;
        let x = if source { -width } else { 0.0 };
        graph.set_position(node, Point { x, y });
        return;
    }
    let mut children = children;
    children.sort_by_key(|child| rank.get(child).copied().unwrap_or(0));
    let label = graph.nodes[node.0 as usize].label_size;
    let mut cursor = y + NODE_GAP;
    let mut bottom = 0.0;
    if let Some(label) = label {
        if graph.nodes[node.0 as usize].label_position_fixed
            && graph.nodes[node.0 as usize].label_position == LabelPosition::InsideBottomCenter
        {
            bottom = label.height;
        } else {
            graph.nodes[node.0 as usize].label_position = LabelPosition::InsideTopCenter;
            cursor += label.height;
        }
    }
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for child in children {
        pack_panel(graph, child, rank, source, cursor);
        let origin = top_left(graph, child);
        let size = graph.nodes[child.0 as usize].rect.size;
        lo = lo.min(origin.x);
        hi = hi.max(origin.x + size.width);
        cursor += size.height + NODE_GAP;
    }
    let mut width = hi - lo + 2.0 * NODE_GAP;
    if let Some(label) = label {
        width = width.max(label.width + 2.0 * NODE_GAP);
    }
    let x = if source {
        hi + NODE_GAP - width
    } else {
        lo - NODE_GAP
    };
    graph.nodes[node.0 as usize].rect.size.height = cursor + bottom - y;
    graph.nodes[node.0 as usize].rect.size.width = width;
    graph.set_position(node, Point { x, y });
}

fn draw_handoffs(
    graph: &mut ArenaGraph,
    panels: [NodeId; 2],
    leaves: &[Vec<NodeId>; 2],
    rank: &BTreeMap<NodeId, i32>,
    flip: bool,
) -> bool {
    let mut ports = [BTreeMap::new(), BTreeMap::new()];
    for (side, nodes) in leaves.iter().enumerate() {
        for leaf in nodes {
            let mut incident = graph.nodes[leaf.0 as usize].edges.read();
            incident.sort_by_key(|edge| {
                rank.get(&graph.adjacent(*leaf, *edge))
                    .copied()
                    .unwrap_or(0)
            });
            let count = incident.len() as i32;
            let center = center_y(graph, *leaf);
            for (offset, edge) in incident.into_iter().enumerate() {
                let port = center
                    + f64::from(2 * offset as i32 + 1 - count) * MIN_ARROWHEAD_CLEARANCE / 2.0;
                ports[side].insert(edge, port);
            }
        }
    }
    let edges = graph.edge_order.read().to_vec();
    let mut offsets = edges
        .iter()
        .map(|edge| ports[0][edge] - ports[1][edge])
        .collect::<Vec<_>>();
    offsets.sort_by(f64::total_cmp);
    let heights = panels.map(|panel| graph.nodes[panel.0 as usize].rect.size.height);
    let origins = panels.map(|panel| top_left(graph, panel));
    let widths = panels.map(|panel| graph.nodes[panel.0 as usize].rect.size.width);
    let height_delta = heights[0] - heights[1];
    let median = (offsets[offsets.len() / 2] + offsets[(offsets.len() - 1) / 2]) / 2.0;
    let shift = median
        .clamp(height_delta.min(0.0), height_delta.max(0.0))
        .round();
    let dy = [(-shift).max(0.0), shift.max(0.0)];
    let mut between = CONNECTED_NODE_GAP;
    for edge_id in &edges {
        if let Some(label) = &graph.edge_records[edge_id.0 as usize].label {
            between = between.max(label.size.width + 2.0 * CAPTION_INSET);
        }
    }
    let mut gap = origins[0].x + widths[0] - origins[1].x + between;
    for edge_id in &edges {
        gap = gap.max(
            ((ports[0][edge_id] - ports[1][edge_id] - shift).abs() / MAX_HANDOFF_SLOPE).ceil(),
        );
    }
    let dx = [-origins[0].x, -origins[0].x + gap];
    let width = dx[1] + origins[1].x + widths[1];
    if width > MAX_GRAPH_SIZE || heights[0].max(heights[1]) > MAX_GRAPH_SIZE {
        return false;
    }
    for (side, panel) in panels.into_iter().enumerate() {
        move_with_children(graph, panel, dx[side], dy[side]);
    }
    if flip {
        for index in 0..graph.nodes.len() {
            let id = NodeId(index as u32);
            let origin = top_left(graph, id);
            let node_width = graph.nodes[index].rect.size.width;
            graph.set_position(
                id,
                Point {
                    x: width - origin.x - node_width,
                    y: origin.y,
                },
            );
        }
    }
    for edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        let mut start = Point {
            x: dx[0],
            y: ports[0][edge_id] + dy[0],
        };
        let mut end = Point {
            x: dx[1],
            y: ports[1][edge_id] + dy[1],
        };
        if flip {
            start.x = width - start.x;
            end.x = width - end.x;
        }
        if directed_endpoints(edge).is_some_and(|(from, _)| edge.from != from) {
            std::mem::swap(&mut start, &mut end);
        }
        graph.edge_records[edge_id.0 as usize]
            .route
            .replace(super::RoutePoints::literal(&[start, end]));
    }
    let mut crossings = Vec::new();
    for (offset, edge_id) in edges.iter().enumerate() {
        let route = graph.edge_records[edge_id.0 as usize].route.read();
        for other_id in &edges[..offset] {
            let other = graph.edge_records[other_id.0 as usize].route.read();
            let Some(point) = intersection_point(route[0], route[1], other[0], other[1]) else {
                continue;
            };
            if crossings.iter().any(|prior: &Point| {
                f64::hypot(point.x - prior.x, point.y - prior.y) < MIN_PORT_CLEARANCE / 2.0
            }) {
                return false;
            }
            crossings.push(point);
        }
    }
    place_captions(graph, panels)
}

fn place_captions(graph: &mut ArenaGraph, panels: [NodeId; 2]) -> bool {
    let mut left = top_left(graph, panels[0]);
    let mut left_width = graph.nodes[panels[0].0 as usize].rect.size.width;
    let mut right = top_left(graph, panels[1]);
    if left.x > right.x {
        std::mem::swap(&mut left, &mut right);
        left_width = graph.nodes[panels[1].0 as usize].rect.size.width;
    }
    let lo = left.x + left_width + CAPTION_INSET;
    let hi = right.x - CAPTION_INSET;
    let edges = graph.edge_order.read().to_vec();
    let mut placed = Vec::new();
    for edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        if edge.label.is_none() || !edge.label_position_fixed {
            continue;
        }
        if !caption_clear(graph, *edge_id, lo, hi, &placed) {
            return false;
        }
        if let Some(origin) = caption_origin(&graph.edge_records[edge_id.0 as usize]) {
            let size = graph.edge_records[edge_id.0 as usize]
                .label
                .as_ref()
                .unwrap()
                .size;
            placed.push(Rect { origin, size });
        }
    }
    for edge_id in edges {
        if graph.edge_records[edge_id.0 as usize].label.is_none()
            || graph.edge_records[edge_id.0 as usize].label_position_fixed
        {
            continue;
        }
        let size = graph.edge_records[edge_id.0 as usize]
            .label
            .as_ref()
            .unwrap()
            .size;
        let start = lo + size.width / 2.0;
        let end = hi - size.width / 2.0;
        if start > end {
            return false;
        }
        let mut positioned = false;
        for position in [
            LabelPosition::UnlockedMiddle,
            LabelPosition::UnlockedTop,
            LabelPosition::UnlockedBottom,
        ] {
            graph.edge_records[edge_id.0 as usize]
                .label
                .as_mut()
                .unwrap()
                .position = position;
            let route = graph.edge_records[edge_id.0 as usize].route.read();
            let span = route[1].x - route[0].x;
            for fraction in [0.5, 0.375, 0.625, 0.25, 0.75, 0.125, 0.875, 0.0, 1.0] {
                let percentage =
                    caption_percentage(graph, edge_id, position, size, start, end, fraction, span);
                graph.edge_records[edge_id.0 as usize]
                    .label
                    .as_mut()
                    .unwrap()
                    .percentage = percentage;
                if percentage > 0.0
                    && percentage < 1.0
                    && caption_clear(graph, edge_id, lo, hi, &placed)
                {
                    if let Some(origin) = caption_origin(&graph.edge_records[edge_id.0 as usize]) {
                        placed.push(Rect { origin, size });
                    }
                    positioned = true;
                    break;
                }
            }
            if positioned {
                break;
            }
        }
        if !positioned {
            return false;
        }
    }
    true
}

fn caption_percentage(
    graph: &ArenaGraph,
    edge_id: EdgeId,
    position: LabelPosition,
    size: Size,
    start: f64,
    end: f64,
    fraction: f64,
    span: f64,
) -> f64 {
    let x = start + fraction * (end - start);
    let Some(origin) = super::labels::edge_label_top_left(
        &graph.edge_records[edge_id.0 as usize],
        position,
        0.5,
        size.width,
        size.height,
    ) else {
        return f64::NAN;
    };
    0.5 + (x - (origin.x + size.width / 2.0)) / span
}

fn caption_origin(edge: &super::ArenaEdge) -> Option<Point> {
    let label = edge.label.as_ref()?;
    super::labels::edge_label_top_left(
        edge,
        label.position,
        label.percentage,
        label.size.width,
        label.size.height,
    )
}

fn caption_clear(graph: &ArenaGraph, edge_id: EdgeId, lo: f64, hi: f64, placed: &[Rect]) -> bool {
    let edge = &graph.edge_records[edge_id.0 as usize];
    let Some(label) = &edge.label else {
        return false;
    };
    let Some(origin) = super::labels::edge_label_top_left(
        edge,
        label.position,
        label.percentage,
        label.size.width,
        label.size.height,
    ) else {
        return false;
    };
    if origin.x < lo || origin.x + label.size.width > hi {
        return false;
    }
    let caption = Rect {
        origin,
        size: label.size,
    };
    for other_id in graph.edge_order.read() {
        if other_id == edge_id {
            continue;
        }
        let other = graph.edge_records[other_id.0 as usize].route.read();
        if box_intersects_segment(caption, other[0], other[1], LABEL_PADDING) {
            return false;
        }
    }
    let padded = Rect {
        origin: Point {
            x: origin.x - LABEL_PADDING,
            y: origin.y - LABEL_PADDING,
        },
        size: Size {
            width: caption.size.width + 2.0 * LABEL_PADDING,
            height: caption.size.height + 2.0 * LABEL_PADDING,
        },
    };
    !placed
        .iter()
        .any(|previous| boxes_overlap(padded, *previous))
}

fn move_with_children(graph: &mut ArenaGraph, node: NodeId, dx: f64, dy: f64) {
    if dx == 0.0 && dy == 0.0 {
        return;
    }
    let mut ids = graph.descendants(node);
    ids.push(node);
    for id in ids {
        let origin = top_left(graph, id);
        graph.set_position(
            id,
            Point {
                x: origin.x + dx,
                y: origin.y + dy,
            },
        );
    }
}

fn top_left(graph: &ArenaGraph, node: NodeId) -> Point {
    graph
        .position(node)
        .unwrap_or(graph.nodes[node.0 as usize].rect.origin)
}

fn center_y(graph: &ArenaGraph, node: NodeId) -> f64 {
    top_left(graph, node).y + graph.nodes[node.0 as usize].rect.size.height / 2.0
}

fn intersection_point(u0: Point, u1: Point, v0: Point, v1: Point) -> Option<Point> {
    let udx = u1.x - u0.x;
    let vdx = v1.x - v0.x;
    let uvdx = v0.x - u0.x;
    let udy = u1.y - u0.y;
    let vdy = v1.y - v0.y;
    let uvdy = v0.y - u0.y;
    let denom = udy * vdx - udx * vdy;
    if denom == 0.0 {
        return None;
    }
    let s = (vdx * uvdy - vdy * uvdx) / denom;
    let t = (udx * uvdy - udy * uvdx) / denom;
    if !(0.0..=1.0).contains(&s) || !(0.0..=1.0).contains(&t) {
        return None;
    }
    Some(Point {
        x: u0.x + (s * udx).round(),
        y: u0.y + (s * udy).round(),
    })
}

fn box_intersects_segment(rect: Rect, start: Point, end: Point, buffer: f64) -> bool {
    let left = rect.origin.x - buffer;
    let top = rect.origin.y - buffer;
    let right = rect.right() + buffer;
    let bottom = rect.bottom() + buffer;
    let corners = [
        Point { x: left, y: top },
        Point { x: right, y: top },
        Point {
            x: right,
            y: bottom,
        },
        Point { x: left, y: bottom },
    ];
    (0..4).any(|index| {
        intersection_point(start, end, corners[index], corners[(index + 1) % 4]).is_some()
    })
}

fn boxes_overlap(left: Rect, right: Rect) -> bool {
    left.origin.x < right.right()
        && right.origin.x < left.right()
        && left.origin.y < right.bottom()
        && right.origin.y < left.bottom()
}
