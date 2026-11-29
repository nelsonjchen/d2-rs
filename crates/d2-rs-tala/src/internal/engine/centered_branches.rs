// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! hierarchy/centered_branches.go (v0.10.0): one composition of closed,
//! disjoint parallel regions on a small, flat workflow. A branch shares a
//! flow axis with its fork and join; every coordinate below is in (across
//! flow, along flow) space, for all four directions.
use super::{ArenaGraph, LabelPosition, NodeId, Point, ShapeKind};
use crate::Direction;
use std::collections::BTreeMap;

/// branchGap.
const BRANCH_GAP: f64 = 42.0;
/// layoutgraph.MinPortClearance.
const MIN_PORT_CLEARANCE: f64 = 20.0;
/// layoutgraph.NodeGap.
const NODE_GAP: f64 = 20.0;
/// limits.MaxGraphSize.
const MAX_GRAPH_SIZE: f64 = 30_000.0;

#[derive(Clone, Debug, Default)]
struct BranchNode {
    cross_size: f64,
    depth_size: f64,
    old_cross: f64,
    old_depth: f64,
    cross: f64,
    depth: f64,
    incoming: usize,
    next: Vec<usize>,
    visited: bool,
}

#[derive(Clone, Debug, Default)]
struct BranchBlock {
    nodes: Vec<usize>,
    left: f64,
    right: f64,
    height: f64,
}

fn go_min(a: f64, b: f64) -> f64 {
    super::routing::channel_solver::minimum(a, b)
}

fn go_max(a: f64, b: f64) -> f64 {
    super::routing::channel_solver::maximum(a, b)
}

struct BranchLayout {
    nodes: Vec<BranchNode>,
    /// At least one shorter lane must actually be off center in the incumbent.
    unbalanced: bool,
}

impl BranchLayout {
    /// branchBlock.add.
    fn add(&mut self, block: &mut BranchBlock, child: BranchBlock, cross: f64, depth: f64) {
        for &node in &child.nodes {
            self.nodes[node].cross += cross;
            self.nodes[node].depth += depth;
        }
        block.nodes.extend(child.nodes);
        block.left = go_min(block.left, cross + child.left);
        block.right = go_max(block.right, cross + child.right);
        block.height = go_max(block.height, depth + child.height);
    }

    /// series consumes consecutive nodes until the next join. Each arm of a
    /// fork must stop at the same join, fed solely by those arms.
    fn series(&mut self, mut node: usize) -> Option<(BranchBlock, Option<usize>)> {
        let mut block = BranchBlock::default();
        loop {
            if self.nodes[node].visited {
                return None;
            }
            self.nodes[node].visited = true;
            let size = self.nodes[node].cross_size;
            let half = (size / 2.0).floor();
            let mut depth = block.height;
            if !block.nodes.is_empty() {
                depth += BRANCH_GAP;
            }
            let single = BranchBlock {
                nodes: vec![node],
                left: -half,
                right: size - half,
                height: self.nodes[node].depth_size,
            };
            self.add(&mut block, single, 0.0, depth);
            match self.nodes[node].next.len() {
                0 => return Some((block, None)),
                1 => {
                    node = self.nodes[node].next[0];
                    if self.nodes[node].incoming > 1 {
                        return Some((block, Some(node)));
                    }
                }
                _ => {
                    // Preserve the selected drawing's lane order. Equal
                    // coordinates retain the stable edge order.
                    let mut next = self.nodes[node].next.clone();
                    next.sort_by(|&a, &b| {
                        go_compare(self.nodes[a].old_cross, self.nodes[b].old_cross)
                    });
                    self.nodes[node].next = next.clone();
                    let mut arms = Vec::new();
                    let mut end = None;
                    for next in next {
                        if self.nodes[next].incoming != 1 {
                            return None;
                        }
                        let (arm, stop) = self.series(next)?;
                        let stop = stop?;
                        if end.is_some_and(|end| end != stop) {
                            return None;
                        }
                        arms.push(arm);
                        end = Some(stop);
                    }
                    let end = end.expect("a fork has arms");
                    if self.nodes[end].incoming != arms.len() {
                        return None;
                    }
                    self.place_arms(&mut block, arms, node, end);
                    node = end;
                }
            }
        }
    }

    fn place_arms(
        &mut self,
        block: &mut BranchBlock,
        arms: Vec<BranchBlock>,
        start: usize,
        end: usize,
    ) {
        let mut height = 0.0;
        for arm in &arms {
            height = go_max(height, arm.height);
        }
        // Leave room between the outer lanes and the sides of the fork/join
        // for the horizontal port approach. Keep a middle lane on the axis.
        let clearance = (go_max(self.nodes[start].cross_size, self.nodes[end].cross_size) / 2.0)
            .ceil()
            + MIN_PORT_CLEARANCE;
        let mut offsets = vec![0.0; arms.len()];
        if arms.len() == 2 {
            let offset = go_max(
                clearance,
                ((arms[0].right - arms[1].left + BRANCH_GAP) / 2.0).ceil(),
            );
            offsets[0] = -offset;
            offsets[1] = offset;
        } else {
            offsets[0] = -go_max(
                clearance,
                (arms[0].right - arms[1].left + BRANCH_GAP).ceil(),
            );
            offsets[2] = go_max(
                clearance,
                (arms[1].right - arms[2].left + BRANCH_GAP).ceil(),
            );
        }
        let top = block.height + BRANCH_GAP;
        for (i, arm) in arms.into_iter().enumerate() {
            let first = arm.nodes[0];
            let last = *arm.nodes.last().expect("nonempty arm");
            if arm.height < height {
                let above = self.nodes[first].old_depth
                    - (self.nodes[start].old_depth + self.nodes[start].depth_size);
                let below = self.nodes[end].old_depth
                    - (self.nodes[last].old_depth + self.nodes[last].depth_size);
                self.unbalanced = self.unbalanced || (above - below).abs() > NODE_GAP;
            }
            let depth = top + ((height - arm.height) / 2.0).floor();
            self.add(block, arm, offsets[i], depth);
        }
    }
}

/// Go cmp.Compare for float64 (NaN first).
fn go_compare(a: f64, b: f64) -> std::cmp::Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.partial_cmp(&b).expect("ordered floats"),
    }
}

/// CenteredBranchCandidate. Returns the candidate graph, or None when the
/// incumbent stays (Go returns the incumbent graph itself).
pub(super) fn centered_branch_candidate(graph: &ArenaGraph) -> Option<ArenaGraph> {
    let order = graph.node_order.clone();
    let edges = graph.edge_order.read();
    // A fork and join give a connected DAG at least as many edges as nodes.
    if graph.root_hierarchy
        || order.len() < 5
        || order.len() > 64
        || edges.len() < order.len()
        || edges.len() > 2 * order.len()
    {
        return None;
    }
    let direction = graph.scoring_directions.get(&None).copied();
    let horizontal = matches!(direction, Some(Direction::Left | Direction::Right));
    let reverse = matches!(direction, Some(Direction::Up | Direction::Left));
    let mut index = BTreeMap::<NodeId, usize>::new();
    let mut nodes = Vec::with_capacity(order.len());
    for &id in &order {
        let n = &graph.nodes[id.0 as usize];
        if n.container.is_some()
            || n.is_container
            || n.fixed_top_left.is_some()
            || !n.nears.is_empty()
            || n.has_icon
            || !matches!(
                n.shape,
                ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
            )
            || n.is_3d
            || n.is_multiple
            || n.is_invisible
            || n.label_size.is_some_and(|label| {
                n.label_position != LabelPosition::InsideMiddleCenter
                    || label.width > n.rect.size.width
                    || label.height > n.rect.size.height
            })
        {
            return None;
        }
        let position = graph.position(id)?;
        let (mut across, mut along, mut width, mut height) = (
            position.x,
            position.y,
            n.rect.size.width,
            n.rect.size.height,
        );
        if horizontal {
            (across, along, width, height) = (along, across, height, width);
        }
        // Each lane uses an integer port inside the leading and trailing
        // faces. A one-pixel face has only its two corners on that grid.
        if width < 2.0 {
            return None;
        }
        if reverse {
            along = -along - height;
        }
        index.insert(id, nodes.len());
        nodes.push(BranchNode {
            cross_size: width,
            depth_size: height,
            old_cross: across + width / 2.0,
            old_depth: along,
            ..BranchNode::default()
        });
    }
    for &edge_id in &edges {
        let edge = &graph.edge_records[edge_id.0 as usize];
        if edge.source_arrow
            || edge.target_arrowhead.as_deref() != Some("triangle")
            || edge.invisible
            || edge.is_curve
            || edge.label.is_some()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
        {
            return None;
        }
        let from = *index.get(&edge.from)?;
        let to = *index.get(&edge.to)?;
        // An unhinted mesh may have chosen an entirely different
        // orientation. Refine a downward reading order only when it exists.
        if direction.is_none()
            && nodes[to].old_depth < nodes[from].old_depth + nodes[from].depth_size
        {
            return None;
        }
        if nodes[from].next.len() == 3 || nodes[to].incoming == 3 || nodes[from].next.contains(&to)
        {
            return None;
        }
        nodes[from].next.push(to);
        nodes[to].incoming += 1;
    }
    let mut root = None;
    for node in 0..nodes.len() {
        if nodes[node].incoming == 0 {
            if root.is_some() {
                return None;
            }
            root = Some(node);
        }
    }
    let root = root?;
    let count = nodes.len();
    let mut layout = BranchLayout {
        nodes,
        unbalanced: false,
    };
    let (block, end) = layout.series(root)?;
    if end.is_some()
        || !layout.unbalanced
        || block.nodes.len() != count
        || block.height > MAX_GRAPH_SIZE
        || block.right - block.left > MAX_GRAPH_SIZE
    {
        return None;
    }
    let nodes = layout.nodes;
    let point = |cross: f64, depth: f64| {
        let cross = cross - block.left;
        let depth = if reverse { block.height - depth } else { depth };
        if horizontal {
            Point { x: depth, y: cross }
        } else {
            Point { x: cross, y: depth }
        }
    };
    let mut candidate = graph.clone();
    for &id in &order {
        let v = &nodes[index[&id]];
        let mut depth = v.depth;
        if reverse {
            depth += v.depth_size;
        }
        candidate.set_position(id, point(v.cross - (v.cross_size / 2.0).floor(), depth));
    }
    for &edge_id in &edges {
        let edge = &candidate.edge_records[edge_id.0 as usize];
        let a = &nodes[index[&edge.from]];
        let b = &nodes[index[&edge.to]];
        // At an ordinary chain, centered top/bottom ports stay straight. At a
        // fork or join the outer arms use distinct faces and one bend. A
        // shared join/fork separates incoming and outgoing side ports.
        let points = if a.cross == b.cross {
            vec![
                point(a.cross, a.depth + a.depth_size),
                point(b.cross, b.depth),
            ]
        } else if a.next.len() > 1 && b.incoming == 1 {
            let mut depth = a.depth + a.depth_size / 2.0;
            if a.incoming > 1 {
                if a.depth_size < 48.0 {
                    return None;
                }
                depth += 14.0;
            }
            let mut side = a.cross - (a.cross_size / 2.0).floor();
            if b.cross > a.cross {
                side += a.cross_size;
            }
            vec![
                point(side, depth),
                point(b.cross, depth),
                point(b.cross, b.depth),
            ]
        } else if b.incoming > 1 && a.next.len() == 1 {
            let mut depth = b.depth + b.depth_size / 2.0;
            if b.next.len() > 1 {
                if b.depth_size < 48.0 {
                    return None;
                }
                depth -= 14.0;
            }
            let mut side = b.cross - (b.cross_size / 2.0).floor();
            if a.cross > b.cross {
                side += b.cross_size;
            }
            vec![
                point(a.cross, a.depth + a.depth_size),
                point(a.cross, depth),
                point(side, depth),
            ]
        } else {
            return None;
        };
        edge.route.replace(super::RoutePoints::literal(&points));
    }
    Some(candidate)
}
