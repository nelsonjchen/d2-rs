// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Selected fork and join routing from v0.10.1 sibling_fans.go.
use super::{
    ArenaEdge, ArenaGraph, EdgeId, Env, MARKER_PITCH, MAX_ROUTE_STAGE_WORK_UNITS,
    MIN_ARROWHEAD_CLEARANCE, NodeId, OWNER, Orientation, Point, Rect, RouteAtomicGuard,
    RoutePoints, RouteStageError, RouteStageWork, RuntimeRouteContext, bends, coord, edges,
    face_span, fan_endpoint, fan_face, has_arrow, install, length, node_box, route,
    route_obstacles, route_stage_guard, shortcut, square_type, stable_sort,
};
use crate::internal::owner_pointer_slices::SharedPointSlice;
use crate::{Graph, LayoutError};
use std::collections::{BTreeMap, BTreeSet};

mod growth;
#[cfg(test)]
mod tests;
use growth::FaceGrowth;

const MIN_PORT_CLEARANCE: f64 = 20.0;
const CONNECTED_NODE_GAP: f64 = 60.0;
const STAGE: &str = "RefineSiblingFans";

pub(in crate::internal) fn refine(
    graph: &mut ArenaGraph,
    input: &Graph,
    seed: i64,
) -> Result<bool, LayoutError> {
    crate::internal::check_cancellation()?;
    if shortcut::input_too_large(graph)
        || !graph.node_order.iter().any(|&hub| ranked_hub(graph, hub))
    {
        return Ok(false);
    }

    let mut growth = FaceGrowth::new(input);
    let mut changed = false;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        route_stage_guard::run_atomic_route_stage_typed(
            graph,
            Some(OWNER),
            Some(&RuntimeRouteContext),
            STAGE,
            &[],
            &RouteStageWork::new(MAX_ROUTE_STAGE_WORK_UNITS),
            |graph, guard| {
                let Some(labels) = route_obstacles(graph, guard)? else {
                    return Ok(());
                };
                let ids = edges(graph);
                let pass = FanPass {
                    edges: &ids,
                    labels: &labels,
                    guard,
                };
                let original = route_headers(graph, &ids);
                pass.refine_fans(graph, None)?;
                // The optional interior pass starts with a completed compact plan.
                let compact = route_headers(graph, &ids);
                let mut trial = InteriorTrial {
                    eligible: BTreeSet::new(),
                    growth: &mut growth,
                };
                let result = pass.refine_fans(graph, Some(&mut trial)).and_then(|()| {
                    align_straight_branches(
                        &pass.obstacles(graph),
                        input,
                        &trial.eligible,
                        &compact,
                    )
                });
                match result {
                    Err(error) if error.is_route_work_limit() => {
                        growth.restore(graph);
                        restore_headers(graph, &compact);
                    }
                    result => result?,
                }
                changed = growth.changed()
                    || original.iter().any(|(&id, header)| {
                        !header.same_backing_allocation(&edge(graph, id).route.header())
                    });
                Ok(())
            },
        )
    }));
    match result {
        Ok(Ok(())) => Ok(changed),
        Ok(Err(error)) => {
            growth.restore(graph);
            if error.is_route_work_limit() {
                crate::internal::check_cancellation()?;
                return Ok(false);
            }
            Err(error.into_layout_error(seed))
        }
        Err(payload) => {
            growth.restore(graph);
            std::panic::resume_unwind(payload)
        }
    }
}

fn edge(graph: &ArenaGraph, edge: EdgeId) -> &ArenaEdge {
    &graph.edge_records[edge.0 as usize]
}

fn adjacent(edge: &ArenaEdge, hub: NodeId) -> NodeId {
    if edge.from == hub { edge.to } else { edge.from }
}

fn directed_endpoints(edge: &ArenaEdge) -> Option<(NodeId, NodeId)> {
    match (has_arrow(edge, false), has_arrow(edge, true)) {
        (false, true) => Some((edge.from, edge.to)),
        (true, false) => Some((edge.to, edge.from)),
        _ => None,
    }
}

fn ranked_hub(graph: &ArenaGraph, hub: NodeId) -> bool {
    let n = &graph.nodes[hub.0 as usize];
    n.edges.len() >= 2
        && (n.hierarchy.is_some()
            || n.container.map_or(graph.root_hierarchy, |parent| {
                let parent = &graph.nodes[parent.0 as usize];
                parent.hierarchy.is_some() || parent.force_hierarchy
            }))
}

fn fan_rectangle(graph: &ArenaGraph, node: NodeId) -> bool {
    let n = &graph.nodes[node.0 as usize];
    graph.position(node).is_some()
        && !n.is_invisible
        && !n.is_3d
        && !n.is_multiple
        && square_type(n.shape)
}

struct FanPass<'a, 'g> {
    edges: &'a [EdgeId],
    labels: &'a [Rect],
    guard: &'a RouteAtomicGuard<'g>,
}

struct InteriorTrial<'a, 'input> {
    eligible: BTreeSet<EdgeId>,
    growth: &'a mut FaceGrowth<'input>,
}

impl<'g> FanPass<'_, 'g> {
    fn obstacles<'a>(&'a self, graph: &'a ArenaGraph) -> Env<'a, 'g> {
        Env {
            graph,
            nodes: &graph.node_order,
            edges: self.edges,
            labels: self.labels,
            guard: self.guard,
        }
    }

    fn refine_fans(
        &self,
        graph: &mut ArenaGraph,
        mut trial: Option<&mut InteriorTrial<'_, '_>>,
    ) -> Result<(), RouteStageError> {
        let interior = trial.is_some();
        for index in 0..graph.node_order.len() {
            let hub = graph.node_order[index];
            let node = &graph.nodes[hub.0 as usize];
            let degree = node.edges.len();
            self.guard.add(1 + degree as u64)?;
            if !ranked_hub(graph, hub) || !fan_rectangle(graph, hub) {
                continue;
            }
            let mut groups = [Vec::new(), Vec::new()];
            for id in node.edges.read() {
                if let Some((from, to)) = directed_endpoints(edge(graph, id)) {
                    if from == hub {
                        groups[0].push(id);
                    } else if to == hub {
                        groups[1].push(id);
                    }
                }
            }
            for mut group in groups {
                let env = self.obstacles(graph);
                let Some(dir) = fan_direction(&env, hub, &group)? else {
                    continue;
                };
                route_fan(&env, hub, &mut group, dir, interior, 0)?;
                if let Some(trial) = trial.as_deref_mut() {
                    trial.eligible.extend(group.iter().copied());
                    trial.growth.fit_face(graph, self, hub, &mut group, dir)?;
                }
                if interior && group.len() == degree && group.len() >= 4 {
                    let peak = peak_face_load(graph, hub, &group);
                    if peak > 2 {
                        route_fan(&self.obstacles(graph), hub, &mut group, dir, true, peak)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn fan_direction(
    env: &Env<'_, '_>,
    hub: NodeId,
    group: &[EdgeId],
) -> Result<Option<Orientation>, RouteStageError> {
    if group.len() < 2 {
        return Ok(None);
    }
    let graph = env.graph;
    let mut peers = BTreeSet::new();
    for &id in group {
        let e = edge(graph, id);
        let peer = adjacent(e, hub);
        if e.route.len() < 2
            || !fan_rectangle(graph, peer)
            || graph.nodes[hub.0 as usize].container != graph.nodes[peer.0 as usize].container
            || !peers.insert(peer)
            || e.is_invisible()
            || e.is_curve
            || e.has_table_column()
            || e.label.is_some()
            || e.source_arrowhead_label.is_some()
            || e.target_arrowhead_label.is_some()
        {
            return Ok(None);
        }
    }
    for dir in [
        Orientation::Bottom,
        Orientation::Top,
        Orientation::Right,
        Orientation::Left,
    ] {
        env.guard.add(2 * group.len() as u64)?;
        let front = face(node_box(graph, hub), dir, true, 0.5).x;
        let (mut near, mut far) = (f64::NEG_INFINITY, f64::INFINITY);
        for &id in group {
            let peer = node_box(graph, adjacent(edge(graph, id), hub));
            let back = face(peer, dir, false, 0.5).x;
            near = near.max(back);
            far = far.min(face(peer, dir, true, 0.5).x);
            if back <= front {
                far = f64::NEG_INFINITY;
                break;
            }
        }
        if near < far {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

// In flow coordinates every branch advances along +X.
fn face(bounds: Rect, dir: Orientation, outgoing: bool, fraction: f64) -> Point {
    let (mut x, y, width, height) = if dir.is_vertical() {
        (
            bounds.origin.y,
            bounds.origin.x,
            bounds.size.height,
            bounds.size.width,
        )
    } else {
        (
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            bounds.size.height,
        )
    };
    if matches!(dir, Orientation::Left | Orientation::Top) {
        x = -x - width;
    }
    if outgoing {
        x += width;
    }
    Point {
        x,
        y: y + fraction * height,
    }
}

fn port_interior(low: f64, high: f64) -> (f64, f64) {
    let inset = MARKER_PITCH.min((high - low) / 2.0);
    (low + inset, high - inset)
}

fn endpoint_face(graph: &ArenaGraph, id: EdgeId, node: NodeId) -> (Point, Orientation) {
    let (tip, next) = fan_endpoint(edge(graph, id), &route(graph, id), node);
    (tip, fan_face(node_box(graph, node), tip, next))
}

fn cramped_edge(graph: &ArenaGraph, id: EdgeId, points: &[Point]) -> bool {
    let e = edge(graph, id);
    [e.from, e.to].into_iter().any(|node| {
        let (tip, next) = fan_endpoint(e, points, node);
        let bounds = node_box(graph, node);
        let face = fan_face(bounds, tip, next);
        if face == Orientation::None {
            return false;
        }
        let (low, high) = face_span(bounds, face);
        let (low, high) = port_interior(low, high);
        let lane = coord(tip, face.is_vertical());
        lane < low || lane > high || (points.len() > 2 && length(&[tip, next]) < MIN_PORT_CLEARANCE)
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Forward,
    Right,
    Dogleg,
}

struct Branch {
    side: Side,
    end: Point,
    front_slot: f64,
}

fn peer_lane(
    graph: &ArenaGraph,
    peer: NodeId,
    id: EdgeId,
    dir: Orientation,
    (low, high): (f64, f64),
) -> f64 {
    let mid = face(node_box(graph, peer), dir, false, 0.5).y;
    let incident = graph.nodes[peer.0 as usize].edges.read();
    if incident.len() != 2 {
        return mid;
    }
    let other = if incident[0] == id {
        incident[1]
    } else {
        incident[0]
    };
    if edge(graph, other).route.len() < 2 {
        return mid;
    }
    let (tip, side) = endpoint_face(graph, other, peer);
    let lane = coord(tip, dir.is_vertical());
    if side == dir && (low..=high).contains(&lane) {
        lane
    } else {
        mid
    }
}

fn allocate_front(
    branches: &mut [Branch],
    low: f64,
    high: f64,
    guard: &RouteAtomicGuard<'_>,
) -> Result<bool, RouteStageError> {
    let mut front: Vec<_> = (0..branches.len())
        .filter(|&i| matches!(branches[i].side, Side::Forward | Side::Dogleg))
        .collect();
    stable_sort(
        &mut front,
        |&a, &b| branches[a].end.y < branches[b].end.y,
        guard,
    )?;
    let gaps = (front.len() - 1) as f64;
    if gaps * MARKER_PITCH > high - low {
        return Ok(false);
    }
    let mid = (low + high) / 2.0;
    let mut upper = high;
    for &i in front.iter().rev() {
        let branch = &mut branches[i];
        if branch.side == Side::Forward {
            upper = upper.min(branch.end.y);
        }
        branch.front_slot = upper;
        upper -= MARKER_PITCH;
    }
    let mut lower = low;
    for (i, &index) in front.iter().enumerate() {
        let branch = &mut branches[index];
        if branch.front_slot < lower {
            return Ok(false);
        }
        if branch.side == Side::Forward {
            if !(lower..=branch.front_slot).contains(&branch.end.y) {
                return Ok(false);
            }
            branch.front_slot = branch.end.y;
        } else {
            let ideal = mid + (i as f64 - gaps / 2.0) * MARKER_PITCH;
            branch.front_slot = ideal.clamp(lower, branch.front_slot);
        }
        lower = branch.front_slot + MARKER_PITCH;
    }
    Ok(true)
}

fn peak_face_load(graph: &ArenaGraph, hub: NodeId, group: &[EdgeId]) -> usize {
    let mut loads = [0; 4];
    for &id in group {
        let slot = match endpoint_face(graph, id, hub).1 {
            Orientation::Top => 0,
            Orientation::Bottom => 1,
            Orientation::Left => 2,
            Orientation::Right => 3,
            _ => return 0,
        };
        loads[slot] += 1;
    }
    loads.into_iter().max().unwrap_or(0)
}

fn spread_pair(
    graph: &ArenaGraph,
    hub: NodeId,
    group: &[EdgeId],
    dir: Orientation,
    branches: &mut [Branch],
    counts: &mut [usize; 4],
    old_peak: usize,
) -> bool {
    let hub_bounds = node_box(graph, hub);
    let low = face(hub_bounds, dir, true, 0.0).y;
    let high = face(hub_bounds, dir, true, 1.0).y;
    let (mut left, mut right) = (None, None);
    for (i, branch) in branches.iter().enumerate() {
        if !matches!(branch.side, Side::Left | Side::Right) {
            continue;
        }
        let peer = node_box(graph, adjacent(edge(graph, group[i]), hub));
        if face(peer, dir, false, 0.0).y >= high || face(peer, dir, false, 1.0).y <= low {
            continue;
        }
        if branch.side == Side::Left {
            left = Some(i);
        } else {
            right = Some(i);
        }
    }
    let (Some(left), Some(right)) = (left, right) else {
        return false;
    };
    if (counts[Side::Left as usize] - 1)
        .max(counts[Side::Right as usize] - 1)
        .max(counts[Side::Forward as usize] + counts[Side::Dogleg as usize] + 2)
        >= old_peak
    {
        return false;
    }
    for i in [left, right] {
        let branch = &mut branches[i];
        counts[branch.side as usize] -= 1;
        branch.side = Side::Dogleg;
        counts[Side::Dogleg as usize] += 1;
        let peer = adjacent(edge(graph, group[i]), hub);
        let bounds = node_box(graph, peer);
        branch.end.y = peer_lane(
            graph,
            peer,
            group[i],
            dir,
            port_interior(
                face(bounds, dir, false, 0.0).y,
                face(bounds, dir, false, 1.0).y,
            ),
        );
    }
    true
}

fn route_fan(
    env: &Env<'_, '_>,
    hub: NodeId,
    group: &mut [EdgeId],
    dir: Orientation,
    interior: bool,
    old_peak: usize,
) -> Result<(), RouteStageError> {
    let graph = env.graph;
    let bounds = node_box(graph, hub);
    let near = face(bounds, dir, false, 0.0);
    let far = face(bounds, dir, true, 1.0);
    let mid = (near.y + far.y) / 2.0;
    let distance = |id| {
        let peer = node_box(graph, adjacent(edge(graph, id), hub));
        (face(peer, dir, false, 0.5).y - mid).abs()
    };
    stable_sort(group, |&a, &b| distance(a) > distance(b), env.guard)?;

    let mut counts = [0; 4];
    let mut branches = Vec::with_capacity(group.len());
    let mut old_bends = 0;
    let mut old_length = 0.0;
    let mut cramped = 0;
    let mut needs_repair = false;
    let mut occupied = Vec::with_capacity(group.len());
    let (hub_low, hub_high) = port_interior(near.y, far.y);
    let (side_low, side_high) = port_interior(near.x, far.x);
    let side_capacity = 1 + ((side_high - side_low) / MARKER_PITCH).floor() as usize;
    let mut nearest_peer = f64::INFINITY;
    for &id in group.iter() {
        let e = edge(graph, id);
        let peer = adjacent(e, hub);
        let bounds = node_box(graph, peer);
        let peer_near = face(bounds, dir, false, 0.0).y;
        let peer_far = face(bounds, dir, false, 1.0).y;
        let (peer_low, peer_high) = port_interior(peer_near, peer_far);
        let raw_low = near.y.max(peer_near);
        let raw_high = far.y.min(peer_far);
        let mut end = face(bounds, dir, false, 0.5);
        let peer_mid = end.y;
        nearest_peer = nearest_peer.min(end.x);
        let (low, high) = if interior {
            end.y = peer_lane(graph, peer, id, dir, (peer_low, peer_high));
            (hub_low.max(peer_low), hub_high.min(peer_high))
        } else {
            (raw_low + MARKER_PITCH / 2.0, raw_high - MARKER_PITCH / 2.0)
        };
        let mut side = Side::Forward;
        if low <= high {
            if !interior {
                end.y = mid.clamp(low, high);
            } else if !(low..=high).contains(&end.y) {
                end.y = ((raw_low + raw_high) / 2.0).clamp(low, high);
            }
        } else {
            let (face, sign) = if peer_mid < mid {
                side = Side::Left;
                (near.y, -1.0)
            } else {
                side = Side::Right;
                (far.y, 1.0)
            };
            let clearance = sign * (end.y - face);
            if interior {
                let preferred = end.y;
                end.y = if side == Side::Left {
                    end.y.min(face - MIN_PORT_CLEARANCE)
                } else {
                    end.y.max(face + MIN_PORT_CLEARANCE)
                };
                if counts[side as usize] >= side_capacity
                    || !(peer_low..=peer_high).contains(&end.y)
                {
                    side = Side::Dogleg;
                    end.y = preferred;
                }
            } else if clearance < MIN_PORT_CLEARANCE {
                return Ok(());
            }
        }

        let old = route(graph, id);
        let (port, _) = fan_endpoint(e, &old, hub);
        let bends = bends(&old);
        cramped += usize::from(interior && cramped_edge(graph, id, &old));
        needs_repair |= occupied.contains(&port) || (side == Side::Forward && bends > 0);
        occupied.push(port);
        old_bends += bends;
        old_length += length(&old);
        counts[side as usize] += 1;
        branches.push(Branch {
            side,
            end,
            front_slot: 0.0,
        });
    }
    let spread = old_peak > 0;
    if spread && !spread_pair(graph, hub, group, dir, &mut branches, &mut counts, old_peak) {
        return Ok(());
    }
    let new_bends = group.len() - counts[Side::Forward as usize] + counts[Side::Dogleg as usize];
    if !spread && cramped == 0 && (!needs_repair || new_bends >= old_bends) {
        return Ok(());
    }
    let extra_bends = cramped + cramped.min(counts[Side::Dogleg as usize]);
    if (!spread && new_bends > old_bends + extra_bends)
        || (!interior
            && far.x - near.x
                < counts[Side::Left as usize].max(counts[Side::Right as usize]) as f64
                    * MARKER_PITCH)
    {
        return Ok(());
    }
    if counts[Side::Dogleg as usize] > 0
        && !allocate_front(&mut branches, hub_low, hub_high, env.guard)?
    {
        return Ok(());
    }
    let mut allocated = [0; 4];
    let mut jogs = [0; 2];
    for b in &branches {
        if b.side == Side::Dogleg {
            jogs[usize::from(b.end.y > b.front_slot)] += 1;
        }
    }
    let mut jog_index = [0; 2];
    let mut proposals = Vec::with_capacity(group.len());
    let mut new_length = 0.0;
    for (&id, b) in group.iter().zip(branches) {
        let mut start = Point {
            x: far.x,
            y: b.end.y,
        };
        let mut points = Vec::with_capacity(4);
        if b.side == Side::Dogleg {
            let direction = usize::from(b.end.y > b.front_slot);
            start.y = b.front_slot;
            let channel =
                (far.x + nearest_peer) / 2.0 + lane_offset(jog_index[direction], jogs[direction]);
            jog_index[direction] += 1;
            if (channel - start.x).min(b.end.x - channel) < MIN_PORT_CLEARANCE {
                return Ok(());
            }
            points.extend([
                start,
                Point {
                    x: channel,
                    y: start.y,
                },
            ]);
            start = Point {
                x: channel,
                y: b.end.y,
            };
        } else if b.side != Side::Forward {
            let side = b.side as usize;
            start.y = if b.side == Side::Right { far.y } else { near.y };
            start.x = (near.x + far.x) / 2.0 + lane_offset(allocated[side], counts[side]);
            allocated[side] += 1;
            points.push(start);
            start.y = b.end.y;
        }
        if b.end.x - start.x < MIN_ARROWHEAD_CLEARANCE {
            return Ok(());
        }
        points.extend([start, b.end]);
        for point in &mut points {
            if matches!(dir, Orientation::Top | Orientation::Left) {
                point.x = -point.x;
            }
            if dir.is_vertical() {
                std::mem::swap(&mut point.x, &mut point.y);
            }
        }
        let e = edge(graph, id);
        if e.from != hub {
            points.reverse();
        }
        if spread && e.route.len() == 2 && points.len() != 2 {
            return Ok(());
        }
        new_length += length(&points);
        proposals.push(points);
    }
    let side_reach = ((far.x - near.x) / 2.0).min(CONNECTED_NODE_GAP) + MIN_PORT_CLEARANCE;
    let wire_allowance = CONNECTED_NODE_GAP.max(side_reach);
    let clearance_budget =
        cramped as f64 * wire_allowance + extra_bends as f64 * MIN_PORT_CLEARANCE;
    let bend_cost = (new_bends as f64 - old_bends as f64) * MIN_PORT_CLEARANCE;
    let cost = new_length - old_length + bend_cost;
    if cost > clearance_budget || (spread && cost >= 0.0) {
        return Ok(());
    }
    install_fan(env, group, &proposals)
}

fn lane_offset(index: usize, count: usize) -> f64 {
    (index as f64 - (count as f64 - 1.0) / 2.0) * MARKER_PITCH
}

fn route_headers(graph: &ArenaGraph, ids: &[EdgeId]) -> BTreeMap<EdgeId, SharedPointSlice> {
    ids.iter()
        .map(|&id| (id, edge(graph, id).route.header()))
        .collect()
}

fn restore_headers(graph: &ArenaGraph, headers: &BTreeMap<EdgeId, SharedPointSlice>) {
    for (&id, header) in headers {
        edge(graph, id).route.replace_header(header.clone());
    }
}

fn install_fan(
    env: &Env<'_, '_>,
    group: &[EdgeId],
    proposals: &[Vec<Point>],
) -> Result<(), RouteStageError> {
    let original: Vec<_> = group
        .iter()
        .map(|&id| edge(env.graph, id).route.header())
        .collect();
    let headers: Vec<_> = proposals
        .iter()
        .map(|points| RoutePoints::literal(points).header())
        .collect();
    for (&id, header) in group.iter().zip(&headers) {
        edge(env.graph, id).route.replace_header(header.clone());
    }
    for (i, (&id, points)) in group.iter().zip(proposals).enumerate() {
        edge(env.graph, id)
            .route
            .replace_header(original[i].clone());
        // Test each route against the proposed positions of its siblings,
        // comparing the marker at its own attachment to the incumbent.
        match env.corridor_clear(id, points) {
            Ok(true) => edge(env.graph, id).route.replace_header(headers[i].clone()),
            result => {
                for (&id, header) in group.iter().zip(original) {
                    edge(env.graph, id).route.replace_header(header);
                }
                return result.map(|_| ());
            }
        }
    }
    Ok(())
}

fn align_straight_branches(
    env: &Env<'_, '_>,
    input: &Graph,
    eligible: &BTreeSet<EdgeId>,
    compact: &BTreeMap<EdgeId, SharedPointSlice>,
) -> Result<(), RouteStageError> {
    if eligible.len() < 2 {
        return Ok(());
    }
    for &middle in env.nodes {
        env.guard.step()?;
        let incident = env.graph.nodes[middle.0 as usize].edges.read();
        let [a, b] = incident.as_slice() else {
            continue;
        };
        let ids = [*a, *b];
        if !ids.iter().all(|id| eligible.contains(id))
            || ids.iter().any(|&id| {
                let e = edge(env.graph, id);
                e.route.len() != 2 || explicit(input, e.input_id)
            })
        {
            continue;
        }
        if ids.iter().all(|id| {
            let old = &compact[id];
            old.len() == 2
                && old
                    .iter_slots()
                    .zip(edge(env.graph, *id).route.read().iter())
                    .all(|(before, after)| before.is_some_and(|point| point.get() == *after))
        }) {
            continue;
        }
        let arrives =
            |id| directed_endpoints(edge(env.graph, id)).is_some_and(|(_, to)| to == middle);
        if arrives(ids[0]) == arrives(ids[1]) {
            continue;
        }
        let (a, face) = endpoint_face(env.graph, ids[0], middle);
        let (b, other_face) = endpoint_face(env.graph, ids[1], middle);
        if face == Orientation::None
            || other_face != face.opposite()
            || coord(a, face.is_vertical()) == coord(b, face.is_vertical())
        {
            continue;
        }
        align_through_lane(env, middle, face, ids)?;
    }
    Ok(())
}

fn explicit(input: &Graph, id: EdgeId) -> bool {
    let declarations = input.edge_arrowhead_declarations(id);
    input.edge_tooltip(id).is_some()
        || input.edge_link(id).is_some()
        || input.connection_icon(id).has_icon()
        || input
            .target_edge_classes
            .get(&id)
            .is_some_and(|classes| !classes.is_empty())
        || declarations.source.is_some()
        || declarations.target.is_some()
}

fn align_through_lane(
    env: &Env<'_, '_>,
    middle: NodeId,
    face: Orientation,
    ids: [EdgeId; 2],
) -> Result<(), RouteStageError> {
    let graph = env.graph;
    let x_axis = face.is_vertical();
    let (left, right) = face_span(node_box(graph, middle), face);
    let (mut low, mut high) = port_interior(left, right);
    for id in ids {
        let hub = adjacent(edge(graph, id), middle);
        let (tip, side) = endpoint_face(graph, id, hub);
        if side == Orientation::None || side.is_vertical() != x_axis {
            return Ok(());
        }
        let (lo, hi) = face_span(node_box(graph, hub), side);
        let (lo, hi) = port_interior(lo, hi);
        low = low.max(lo);
        high = high.min(hi);
        let lane = coord(tip, x_axis);
        let incident = graph.nodes[hub.0 as usize].edges.read();
        env.guard.add(incident.len() as u64)?;
        for other in incident {
            if other == id || edge(graph, other).route.len() < 2 {
                continue;
            }
            let (tip, other_side) = endpoint_face(graph, other, hub);
            if side != other_side {
                continue;
            }
            let pinned = coord(tip, x_axis);
            if pinned < lane {
                low = low.max(pinned + MARKER_PITCH);
            } else if pinned > lane {
                high = high.min(pinned - MARKER_PITCH);
            } else {
                return Ok(());
            }
        }
    }
    if low > high {
        return Ok(());
    }
    let lane = ((left + right) / 2.0).clamp(low, high);
    let proposals = ids.map(|id| {
        let points = edge(graph, id).route.read();
        [
            super::at(points[0], x_axis, lane),
            super::at(points[1], x_axis, lane),
        ]
    });
    for (id, points) in ids.into_iter().zip(proposals) {
        if !env.corridor_clear(id, &points)? {
            return Ok(());
        }
    }
    for (id, points) in ids.into_iter().zip(proposals) {
        install(graph, id, &points);
    }
    Ok(())
}
