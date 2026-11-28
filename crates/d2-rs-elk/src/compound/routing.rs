// Copyright (c) 2026 The elk-go Authors.
// SPDX-License-Identifier: EPL-2.0
//! Port anchors and lazy obstacle-grid search from core/compound_routing.go.

use super::{CompoundEdge, Endpoint, Hierarchy, rect};
use crate::layered::gwt_priority_queue as queue;
use crate::property::{enum_value, number};
use crate::utility::point;
use crate::{ElkEdge, ElkEdgeSection, ElkGraph, ElkPoint, LayeringError};
use d2_rs_core::{Point, Rect};
use serde_json::Value;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
struct ParallelGroup {
    count: usize,
    next: usize,
    labels: Vec<Rect>,
}

pub(super) fn route(graph: &mut ElkGraph, edges: &[CompoundEdge]) -> Result<(), LayeringError> {
    let hierarchy = Hierarchy::new(&graph.id, &graph.children);
    let root = rect(
        Point::default(),
        graph.width.unwrap_or(0.0),
        graph.height.unwrap_or(0.0),
    );
    let mut group_indices = HashMap::new();
    let mut groups: Vec<ParallelGroup> = Vec::new();
    let order: Vec<_> = edges
        .iter()
        .map(|entry| {
            let wire = &graph.edges[entry.index];
            let (src, dst) = (wire.sources[0].as_str(), wire.targets[0].as_str());
            let (src, dst) = if hierarchy.endpoints[src].node > hierarchy.endpoints[dst].node {
                (dst, src)
            } else {
                (src, dst)
            };
            let index = *group_indices.entry((src, dst)).or_insert_with(|| {
                groups.push(ParallelGroup::default());
                groups.len() - 1
            });
            groups[index].count += 1;
            index
        })
        .collect();
    drop(group_indices);
    for (edge, &group) in edges.iter().zip(&order) {
        let group = &mut groups[group];
        let fraction = (group.next as f64 + 0.5) / group.count as f64;
        group.next += 1;
        route_edge(
            &hierarchy,
            root,
            &graph.layout_options,
            edge.container,
            &mut graph.edges[edge.index],
            fraction,
            group,
        )?;
    }
    Ok(())
}

fn route_edge(
    hierarchy: &Hierarchy<'_>,
    root: Rect,
    root_options: &Value,
    container: usize,
    edge: &mut ElkEdge,
    fraction: f64,
    group: &mut ParallelGroup,
) -> Result<(), LayeringError> {
    let source = hierarchy.endpoints[edge.sources[0].as_str()];
    let target = hierarchy.endpoints[edge.targets[0].as_str()];
    let mut branches = HashSet::new();
    for mut node in [source.node, target.node] {
        while node != container {
            node = hierarchy.nodes[node].parent;
            branches.insert(node);
        }
    }
    let mut src_box = Rect::default();
    let mut dst_box = Rect::default();
    let mut obstacles = Vec::new();
    let mut stack = vec![(container, Point::default())];
    while let Some((id, at)) = stack.pop() {
        let node = &hierarchy.nodes[id];
        let inside = branches.contains(&id);
        let bbox = node.wire.map_or(root, |n| rect(at, n.width, n.height));
        if id == source.node {
            src_box = bbox;
        }
        if id == target.node {
            dst_box = bbox;
        }
        if !inside && id != source.node && id != target.node {
            obstacles.push(bbox);
        }
        if let Some(wire) = node.wire {
            for label in &wire.labels {
                if label.width <= 0.0 || label.height <= 0.0 {
                    continue;
                }
                obstacles.push(rect(
                    Point {
                        x: at.x + label.x,
                        y: at.y + label.y,
                    },
                    label.width,
                    label.height,
                ));
                if inside && label.x == 0.0 && label.y == 0.0 {
                    obstacles.push(rect(
                        Point {
                            x: bbox.center().x - label.width / 2.0,
                            y: bbox.origin.y,
                        },
                        label.width,
                        label.height + 5.0,
                    ));
                }
            }
        }
        if inside {
            for &child in &node.children {
                let wire = hierarchy.nodes[child].wire.expect("child wire node");
                stack.push((
                    child,
                    Point {
                        x: at.x + wire.x,
                        y: at.y + wire.y,
                    },
                ));
            }
        }
    }

    let owner = hierarchy.nodes[container].wire;
    let bounds = owner.map_or(root, |n| rect(Point::default(), n.width, n.height));
    let options = owner.map_or(Some(root_options), |n| n.layout_options.as_ref());
    let preferred_lead = number(options.unwrap_or(&Value::Null), "spacing.edgeNode", 16.0).max(5.0);
    let (source_inside, target_inside) = (
        branches.contains(&source.node),
        branches.contains(&target.node),
    );
    let mut path = Vec::new();
    let mut blocked = Vec::new();
    for (lead, clearance) in [(preferred_lead, 5.0), (5.0, 5.0), (0.0, 0.0)] {
        let starts = anchors(source, src_box, dst_box, source_inside, lead, fraction);
        let ends = anchors(target, dst_box, src_box, target_inside, lead, fraction);
        blocked.clear();
        blocked.extend(obstacles.iter().map(|&b| expand(b, clearance, clearance)));
        if !source_inside {
            blocked.push(src_box);
        }
        if !target_inside {
            blocked.push(dst_box);
        }
        if clearance > 0.0 && !group.labels.is_empty() {
            let (width, height) = edge
                .labels
                .iter()
                .fold((0.0_f64, 0.0_f64), |(w, h), label| {
                    (w.max(label.width), h.max(label.height))
                });
            blocked.extend(
                group
                    .labels
                    .iter()
                    .map(|&b| expand(b, width / 2.0 + clearance, height / 2.0 + clearance)),
            );
        }
        path = find_path(&starts, &ends, &blocked, bounds, clearance);
        if path.len() >= 2 {
            if source.port.is_some() && starts[0].actual != path[0] {
                path.insert(0, starts[0].actual);
            }
            if target.port.is_some() && ends[0].actual != path[path.len() - 1] {
                path.push(ends[0].actual);
            }
            compact(&mut path);
            break;
        }
    }
    if path.len() < 2 {
        return Err(LayeringError::CompoundRoute(edge.id.clone()));
    }

    let section = if let Some(section) = edge.sections.first_mut() {
        section
    } else {
        edge.sections.push(ElkEdgeSection {
            id: Some(format!("{}_s0", edge.id)),
            start: ElkPoint::default(),
            end: ElkPoint::default(),
            bends: Vec::new(),
            incoming_shape: None,
            outgoing_shape: None,
        });
        &mut edge.sections[0]
    };
    section.start = wire_point(path[0]);
    section.end = wire_point(path[path.len() - 1]);
    section.bends.clear();
    section
        .bends
        .extend(path[1..path.len() - 1].iter().copied().map(wire_point));
    section.incoming_shape = Some(edge.sources[0].clone());
    section.outgoing_shape = Some(edge.targets[0].clone());

    if !edge.labels.is_empty() {
        let length = path
            .windows(2)
            .map(|segment| distance(segment[0], segment[1]))
            .sum::<f64>();
        let center = point_at(&path, length / 2.0);
        for label in &mut edge.labels {
            let box_at = |p: Point| {
                rect(
                    Point {
                        x: p.x - label.width / 2.0,
                        y: p.y - label.height / 2.0,
                    },
                    label.width,
                    label.height,
                )
            };
            let middle = box_at(center);
            let bounds = [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8, 0.1, 0.9]
                .into_iter()
                .map(|fraction| box_at(point_at(&path, length * fraction)))
                .find(|&b| blocked.iter().all(|&r| !intersects(b, r)))
                .unwrap_or(middle);
            label.x = bounds.origin.x;
            label.y = bounds.origin.y;
            blocked.push(bounds);
            if group.count > 1 {
                group.labels.push(bounds);
                if bounds.center() != center {
                    group.labels.push(middle);
                }
            }
        }
    }
    Ok(())
}

fn wire_point(p: Point) -> ElkPoint {
    ElkPoint { x: p.x, y: p.y }
}

fn distance(a: Point, b: Point) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    (dx * dx + dy * dy).sqrt()
}

fn point_at(path: &[Point], distance_along: f64) -> Point {
    let mut covered = 0.0;
    for segment in path.windows(2) {
        let (a, b) = (segment[0], segment[1]);
        let length = distance(a, b);
        if length > 0.0 && covered + length >= distance_along {
            let fraction = (distance_along - covered) / length;
            return Point {
                x: a.x + (b.x - a.x) * fraction,
                y: a.y + (b.y - a.y) * fraction,
            };
        }
        covered += length;
    }
    path[path.len() - 1]
}

fn expand(b: Rect, x: f64, y: f64) -> Rect {
    rect(
        Point {
            x: b.origin.x - x,
            y: b.origin.y - y,
        },
        b.size.width + 2.0 * x,
        b.size.height + 2.0 * y,
    )
}

fn intersects(a: Rect, b: Rect) -> bool {
    a.origin.x < b.right()
        && a.right() > b.origin.x
        && a.bottom() > b.origin.y
        && a.origin.y < b.bottom()
}

#[derive(Clone, Copy)]
struct Anchor {
    actual: Point,
    point: Point,
    lead: Point,
}

fn anchors(
    endpoint: Endpoint<'_>,
    b: Rect,
    other: Rect,
    inside: bool,
    lead: f64,
    fraction: f64,
) -> Vec<Anchor> {
    let center = Point {
        x: b.origin.x + fraction * b.size.width,
        y: b.origin.y + fraction * b.size.height,
    };
    let mut points = [
        Point {
            x: b.origin.x,
            y: center.y,
        },
        Point {
            x: b.right(),
            y: center.y,
        },
        Point {
            x: center.x,
            y: b.origin.y,
        },
        Point {
            x: center.x,
            y: b.bottom(),
        },
    ];
    let normals = [
        Point { x: -1.0, y: 0.0 },
        Point { x: 1.0, y: 0.0 },
        Point { x: 0.0, y: -1.0 },
        Point { x: 0.0, y: 1.0 },
    ];
    let faces = [b.origin.x, b.right(), b.origin.y, b.bottom()];
    let only = endpoint.port.map(|port| {
        let offset = point(&port.layout_options, "port.anchor")
            .unwrap_or((port.width / 2.0, port.height / 2.0));
        let mut p = Point {
            x: b.origin.x + port.x + offset.0,
            y: b.origin.y + port.y + offset.1,
        };
        let sides = ["WEST", "EAST", "NORTH", "SOUTH"];
        let side = enum_value(&port.layout_options, "port.side", &sides, "UNDEFINED");
        let index = match side.as_str() {
            "WEST" => 0,
            "EAST" => {
                if port.x == 0.0 && port.width == 0.0 {
                    p.x = b.right() + offset.0;
                }
                1
            }
            "NORTH" => 2,
            "SOUTH" => {
                if port.y == 0.0 && port.height == 0.0 {
                    p.y = b.bottom() + offset.1;
                }
                3
            }
            _ => {
                let gaps = [
                    p.x - faces[0],
                    p.x - faces[1],
                    p.y - faces[2],
                    p.y - faces[3],
                ];
                (0..gaps.len())
                    .min_by(|&a, &b| compare(gaps[a].abs(), gaps[b].abs()))
                    .unwrap()
            }
        };
        points[index] = p;
        index
    });
    points
        .iter()
        .copied()
        .enumerate()
        .filter_map(|(i, p)| {
            if only.is_some_and(|side| side != i) {
                return None;
            }
            let normal = normals[i];
            let sign = if inside { -1.0 } else { 1.0 };
            let mut at = p;
            if only.is_some() {
                if normal.x != 0.0 && (p.x - faces[i]) * (normal.x * sign) < 0.0 {
                    at.x = faces[i];
                }
                if normal.y != 0.0 && (p.y - faces[i]) * (normal.y * sign) < 0.0 {
                    at.y = faces[i];
                }
            }
            let mut length = lead * sign;
            if !inside {
                let gaps = [
                    at.x - other.right(),
                    other.origin.x - at.x,
                    at.y - other.bottom(),
                    other.origin.y - at.y,
                ];
                let face_to_face = if normal.x != 0.0 {
                    b.origin.y < other.bottom() && other.origin.y < b.bottom()
                } else {
                    b.origin.x < other.right() && other.origin.x < b.right()
                };
                if face_to_face && gaps[i] > 0.0 {
                    length = length.min(gaps[i] / 2.0);
                }
            }
            Some(Anchor {
                actual: p,
                point: at,
                lead: Point {
                    x: at.x + normal.x * length,
                    y: at.y + normal.y * length,
                },
            })
        })
        .collect()
}

fn hits(a: Point, b: Point, obstacle: Rect) -> bool {
    intersects(
        obstacle,
        rect(
            Point {
                x: a.x.min(b.x),
                y: a.y.min(b.y),
            },
            (a.x - b.x).abs(),
            (a.y - b.y).abs(),
        ),
    )
}

fn find_path(
    starts: &[Anchor],
    ends: &[Anchor],
    obstacles: &[Rect],
    bounds: Rect,
    clearance: f64,
) -> Vec<Point> {
    let mut active = Vec::new();
    let mut seen = vec![false; obstacles.len()];
    loop {
        let path = search(starts, ends, &active, bounds, clearance);
        if path.len() < 2 {
            return Vec::new();
        }
        let before = active.len();
        for (&obstacle, seen) in obstacles.iter().zip(&mut seen) {
            if !*seen
                && obstacle.size.width > 0.0
                && obstacle.size.height > 0.0
                && path
                    .windows(2)
                    .any(|segment| hits(segment[0], segment[1], obstacle))
            {
                active.push(obstacle);
                *seen = true;
            }
        }
        if before == active.len() {
            return path;
        }
    }
}

type Cell = (isize, isize);

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
struct State {
    cell: Cell,
    heading: Cell,
}

#[derive(Clone, Copy)]
struct Entry {
    state: State,
    cost: f64,
}

fn compare(a: f64, b: f64) -> Ordering {
    a.partial_cmp(&b).unwrap_or(Ordering::Equal)
}

fn heading(a: Point, b: Point) -> Cell {
    (compare(b.x, a.x) as isize, compare(b.y, a.y) as isize)
}

fn search(
    starts: &[Anchor],
    ends: &[Anchor],
    obstacles: &[Rect],
    bounds: Rect,
    clearance: f64,
) -> Vec<Point> {
    let in_bounds = |p: Point| {
        p.x >= bounds.origin.x
            && p.x <= bounds.right()
            && p.y >= bounds.origin.y
            && p.y <= bounds.bottom()
    };
    let clear = |a, b| obstacles.iter().all(|&r| !hits(a, b, r));
    let mut xs = vec![bounds.origin.x, bounds.right()];
    let mut ys = vec![bounds.origin.y, bounds.bottom()];
    for anchor in starts.iter().chain(ends) {
        if in_bounds(anchor.lead) {
            xs.push(anchor.lead.x);
            ys.push(anchor.lead.y);
        }
    }
    for &r in obstacles {
        xs.extend([
            bounds.origin.x.max(r.origin.x - clearance),
            bounds.right().min(r.right() + clearance),
        ]);
        ys.extend([
            bounds.origin.y.max(r.origin.y - clearance),
            bounds.bottom().min(r.bottom() + clearance),
        ]);
    }
    xs.sort_unstable_by(|&a, &b| compare(a, b));
    xs.dedup();
    ys.sort_unstable_by(|&a, &b| compare(a, b));
    ys.dedup();
    let at = |p: Point| {
        (
            xs.binary_search_by(|&x| compare(x, p.x)).unwrap() as isize,
            ys.binary_search_by(|&y| compare(y, p.y)).unwrap() as isize,
        )
    };
    let point = |cell: Cell| Point {
        x: xs[cell.0 as usize],
        y: ys[cell.1 as usize],
    };
    let mut end_at = HashMap::new();
    for &end in ends {
        if in_bounds(end.lead) && clear(end.point, end.lead) {
            end_at.insert(at(end.lead), end);
        }
    }
    if end_at.is_empty() {
        return Vec::new();
    }
    let mut frontier = Vec::new();
    let by_cost = |a: Entry, b: Entry| compare(a.cost, b.cost);
    let mut distances = HashMap::new();
    let mut previous = HashMap::new();
    let mut start_at = HashMap::new();
    for start in starts {
        if in_bounds(start.lead) && clear(start.point, start.lead) {
            let state = State {
                cell: at(start.lead),
                heading: heading(start.point, start.lead),
            };
            distances.insert(state, 0.0);
            start_at.insert(state, start.point);
            queue::offer(&mut frontier, Entry { state, cost: 0.0 }, by_cost);
        }
    }

    while let Some(Entry { state, cost }) = queue::poll_java(&mut frontier, by_cost) {
        if cost != distances[&state] {
            continue;
        }
        let p = point(state.cell);
        let reverse = (-state.heading.0, -state.heading.1);
        if let Some(end) = end_at.get(&state.cell)
            && (reverse == (0, 0) || heading(end.lead, end.point) != reverse)
        {
            let mut path = vec![end.point, p];
            let mut current = state;
            while let Some(&parent) = previous.get(&current) {
                current = parent;
                path.push(point(current.cell));
            }
            path.push(start_at[&current]);
            path.reverse();
            compact(&mut path);
            if path.len() >= 2 {
                return path;
            }
        }
        for step in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
            let next = (state.cell.0 + step.0, state.cell.1 + step.1);
            if step == reverse
                || next.0 < 0
                || next.0 as usize >= xs.len()
                || next.1 < 0
                || next.1 as usize >= ys.len()
            {
                continue;
            }
            let np = point(next);
            if !clear(p, np) {
                continue;
            }
            let next = State {
                cell: next,
                heading: step,
            };
            let mut next_cost = cost + (p.x - np.x).abs() + (p.y - np.y).abs();
            if state.heading != (0, 0) && step != state.heading {
                next_cost += 5.0;
            }
            if distances.get(&next).is_some_and(|&d| d <= next_cost) {
                continue;
            }
            distances.insert(next, next_cost);
            previous.insert(next, state);
            queue::offer(
                &mut frontier,
                Entry {
                    state: next,
                    cost: next_cost,
                },
                by_cost,
            );
        }
    }
    Vec::new()
}

fn compact(points: &mut Vec<Point>) {
    const EPSILON: f64 = 1e-9;
    let on_axis = |a: f64, b: f64, c: f64| (a - b).abs() <= EPSILON && (b - c).abs() <= EPSILON;
    let between = |a: f64, b: f64, c: f64| b >= a.min(c) - EPSILON && b <= a.max(c) + EPSILON;
    let mut len = 0;
    for index in 0..points.len() {
        let p = points[index];
        while len >= 2 {
            let (a, b) = (points[len - 2], points[len - 1]);
            let vertical = on_axis(a.x, b.x, p.x) && between(a.y, b.y, p.y);
            let horizontal = on_axis(a.y, b.y, p.y) && between(a.x, b.x, p.x);
            if !vertical && !horizontal {
                break;
            }
            len -= 1;
        }
        if len == 0 || points[len - 1] != p {
            points[len] = p;
            len += 1;
        }
    }
    points.truncate(len);
}
