// Copyright (c) 2026 The elk-go Authors.
// SPDX-License-Identifier: EPL-2.0
// elk-go v0.3.2/internal/selfloops/{plan,labels,existing,collisions}.go.

use crate::property::{flag, node_flag, number};
use crate::utility::{option, point};
use crate::{ElkEdge, ElkEdgeSection, ElkGraph, ElkNode, ElkPoint as Point};
use d2_rs_core::{Insets, Rect, Size};
use std::collections::BTreeMap;

pub(crate) const ROUTE_OPTION: &str = "elkgo.routeSelfLoops";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Side {
    North,
    East,
    South,
    West,
}

impl Side {
    const CLOCKWISE: [Self; 4] = [Self::North, Self::East, Self::South, Self::West];
    pub(crate) const DEFAULT: [Self; 4] = [Self::West, Self::East, Self::North, Self::South];
}

struct Loop {
    edge: usize,
    source: Option<(Side, Point)>,
    target: Option<(Side, Point)>,
    label_size: Size,
    path: Vec<Point>,
    center: Point,
}

impl Loop {
    fn sides(&self, preferred: Side) -> (Side, Side) {
        let source = self.source.map(|(side, _)| side);
        let target = self.target.map(|(side, _)| side);
        (
            source.or(target).unwrap_or(preferred),
            target.or(source).unwrap_or(preferred),
        )
    }

    fn label_box(&self) -> Rect {
        Rect {
            origin: d2_rs_core::Point {
                x: self.center.x - self.label_size.width / 2.0,
                y: self.center.y - self.label_size.height / 2.0,
            },
            size: self.label_size,
        }
    }
}

#[derive(Clone, Copy)]
struct LabelBand {
    near: f64,
    first: f64,
    last: f64,
}

pub(crate) struct Plan {
    pub(crate) margin: Insets,
    size: Size,
    spacing: f64,
    lane_gap: f64,
    loops: Vec<Loop>,
    existing: Vec<usize>,
    existing_origin: Point,
    existing_margin: Insets,
    existing_bands: [Option<LabelBand>; 4],
}

pub(crate) fn collect(graph: &ElkGraph, owners: &BTreeMap<&str, usize>) -> BTreeMap<usize, Plan> {
    let mut plans = BTreeMap::new();
    if !flag(&graph.layout_options, ROUTE_OPTION, false) {
        return plans;
    }
    for (index, edge) in graph.edges.iter().enumerate() {
        let ([source], [target]) = (edge.sources.as_slice(), edge.targets.as_slice()) else {
            continue;
        };
        let Some(&owner) = owners.get(source.as_str()) else {
            continue;
        };
        if owners.get(target.as_str()) != Some(&owner) {
            continue;
        }
        let node = &graph.children[owner];
        if edge.layout_options.as_ref().is_some_and(|options| {
            flag(options, "noLayout", false)
                || (flag(options, "insideSelfLoops.yo", false)
                    && node_flag(node, "insideSelfLoops.activate"))
        }) {
            continue;
        }
        let plan = plans.entry(owner).or_insert_with(|| Plan {
            margin: Insets::uniform(0.0),
            size: Size {
                width: node.width,
                height: node.height,
            },
            spacing: number(&graph.layout_options, "spacing.nodeSelfLoop", 10.0).max(12.0),
            lane_gap: number(&graph.layout_options, "spacing.edgeEdge", 10.0).max(4.0),
            loops: Vec::new(),
            existing: Vec::new(),
            existing_origin: Point {
                x: node.x,
                y: node.y,
            },
            existing_margin: Insets::uniform(0.0),
            existing_bands: [None; 4],
        });
        if !edge.sections.is_empty() {
            plan.retain_existing(index, edge);
            continue;
        }
        let mut label_size = Size::default();
        for (i, label) in edge.labels.iter().enumerate() {
            label_size.width = label_size.width.max(label.width);
            if i > 0 {
                label_size.height += 4.0;
            }
            label_size.height += label.height;
        }
        plan.loops.push(Loop {
            edge: index,
            source: port_endpoint(node, source),
            target: port_endpoint(node, target),
            label_size,
            path: Vec::new(),
            center: Point::default(),
        });
    }
    for plan in plans.values_mut() {
        plan.arrange(&Side::DEFAULT);
    }
    plans
}

fn port_endpoint(node: &ElkNode, id: &str) -> Option<(Side, Point)> {
    let port = node.ports.iter().find(|port| port.id == id)?;
    let (x, y) =
        point(&port.layout_options, "port.anchor").unwrap_or((port.width / 2.0, port.height / 2.0));
    let position = Point {
        x: port.x + x,
        y: port.y + y,
    };
    let side = match option(&port.layout_options, "port.side").and_then(serde_json::Value::as_str) {
        Some("NORTH") => Side::North,
        Some("EAST") => Side::East,
        Some("SOUTH") => Side::South,
        Some("WEST") => Side::West,
        _ => {
            let distances = [
                position.y.abs(),
                (position.x - node.width).abs(),
                (position.y - node.height).abs(),
                position.x.abs(),
            ];
            let mut side = Side::North;
            for next in [Side::East, Side::South, Side::West] {
                if distances[next as usize] < distances[side as usize] {
                    side = next;
                }
            }
            side
        }
    };
    Some((side, position))
}

fn include(margin: &mut Insets, size: Size, point: Point) {
    margin.left = margin.left.max(-point.x);
    margin.top = margin.top.max(-point.y);
    margin.right = margin.right.max(point.x - size.width);
    margin.bottom = margin.bottom.max(point.y - size.height);
}

fn include_label(bands: &mut [Option<LabelBand>; 4], size: Size, label: Rect) {
    if label.size.width <= 0.0 || label.size.height <= 0.0 {
        return;
    }
    let left = label.origin.x;
    let top = label.origin.y;
    let right = label.right();
    let bottom = label.bottom();
    for (band, (near, first, last)) in bands.iter_mut().zip([
        (-bottom, left, right),
        (left - size.width, top, bottom),
        (top - size.height, left, right),
        (-right, top, bottom),
    ]) {
        if near < 0.0 {
            continue;
        }
        *band = Some(match *band {
            Some(b) => LabelBand {
                near: b.near.min(near),
                first: b.first.min(first),
                last: b.last.max(last),
            },
            None => LabelBand { near, first, last },
        });
    }
}

fn anchor(size: Size, side: Side, fraction: f64) -> Point {
    match side {
        Side::North => Point {
            x: size.width * fraction,
            y: 0.0,
        },
        Side::East => Point {
            x: size.width,
            y: size.height * fraction,
        },
        Side::South => Point {
            x: size.width * fraction,
            y: size.height,
        },
        Side::West => Point {
            x: 0.0,
            y: size.height * fraction,
        },
    }
}

fn add(a: Point, b: Point) -> Point {
    Point {
        x: a.x + b.x,
        y: a.y + b.y,
    }
}

fn distance(a: Point, b: Point) -> f64 {
    let x = b.x - a.x;
    let y = b.y - a.y;
    crate::js_trig::product_sum(x, x, y * y).sqrt()
}

fn chain_length(path: &[Point]) -> f64 {
    path.windows(2)
        .map(|points| distance(points[0], points[1]))
        .sum()
}

fn midpoint(path: &[Point]) -> Point {
    let half = chain_length(path) / 2.0;
    let mut covered = 0.0;
    for segment in path.windows(2) {
        let (a, b) = (segment[0], segment[1]);
        let length = distance(a, b);
        if length == 0.0 {
            continue;
        }
        if covered + length >= half {
            let fraction = (half - covered) / length;
            return Point {
                x: a.x + (b.x - a.x) * fraction,
                y: a.y + (b.y - a.y) * fraction,
            };
        }
        covered += length;
    }
    path[path.len() - 1]
}

fn route(
    path: &mut Vec<Point>,
    size: Size,
    start: Point,
    source: Side,
    end: Point,
    target: Side,
    reach: f64,
) {
    let left = 0.0_f64.min(start.x.min(end.x)) - reach;
    let right = size.width.max(start.x.max(end.x)) + reach;
    let top = 0.0_f64.min(start.y.min(end.y)) - reach;
    let bottom = size.height.max(start.y.max(end.y)) + reach;
    let corners = [
        Point { x: right, y: top },
        Point {
            x: right,
            y: bottom,
        },
        Point { x: left, y: bottom },
        Point { x: left, y: top },
    ];
    let project = |p: Point, side| match side {
        Side::North => Point { y: top, ..p },
        Side::East => Point { x: right, ..p },
        Side::South => Point { y: bottom, ..p },
        Side::West => Point { x: left, ..p },
    };
    let (a, b) = (project(start, source), project(end, target));
    path.clear();
    path.extend([start, a]);
    if source == target && start.x == end.x && start.y == end.y {
        // Identical ports still need distinct incoming and outgoing directions.
        let step = match source {
            Side::West | Side::East => Point {
                x: 0.0,
                y: reach / 2.0,
            },
            Side::North | Side::South => Point {
                x: reach / 2.0,
                y: 0.0,
            },
        };
        path.extend([add(a, step), add(end, step)]);
    } else if source != target {
        let walk = |step| {
            let mut chain = [a; 5];
            let mut side = source as usize;
            let mut index = 1;
            while Side::CLOCKWISE[side] != target {
                let next = (side + step) % 4;
                chain[index] = corners[if step == 1 { side } else { next }];
                side = next;
                index += 1;
            }
            chain[index] = b;
            (chain, index + 1)
        };
        let (cw, cw_len) = walk(1);
        let (ccw, ccw_len) = walk(3);
        if chain_length(&ccw[..ccw_len]) < chain_length(&cw[..cw_len]) {
            path.extend_from_slice(&ccw[1..ccw_len]);
        } else {
            path.extend_from_slice(&cw[1..cw_len]);
        }
    } else {
        path.push(b);
    }
    path.push(end);
    path.dedup_by(|a, b| a.x == b.x && a.y == b.y);
}

fn clear_inner_labels(
    path: &mut Vec<Point>,
    size: Size,
    side: Side,
    band: LabelBand,
    lane_gap: f64,
) {
    let tangent = |p: Point| match side {
        Side::North | Side::South => p.x,
        Side::East | Side::West => p.y,
    };
    let point = |t, outward: f64| match side {
        Side::North => Point { x: t, y: -outward },
        Side::East => Point {
            x: size.width + outward,
            y: t,
        },
        Side::South => Point {
            x: t,
            y: size.height + outward,
        },
        Side::West => Point { x: -outward, y: t },
    };
    let (start, end) = (path[0], path[path.len() - 1]);
    let (from, to) = (tangent(start), tangent(end));
    let (left, right) = (band.first - lane_gap, band.last + lane_gap);
    if (from <= left || from >= right) && (to <= left || to >= right) {
        return;
    }
    let grow = (from.min(to) - left).max(right - from.max(to));
    if grow <= 0.0 {
        return;
    }
    let delta = if from > to { -grow } else { grow };
    let lead = (band.near / 2.0).min(lane_gap);
    let outer = path[1];
    let reach = match side {
        Side::North => -outer.y,
        Side::East => outer.x - size.width,
        Side::South => outer.y - size.height,
        Side::West => -outer.x,
    };
    path.clear();
    path.extend([
        start,
        point(from, lead),
        point(from - delta, lead),
        point(from - delta, reach),
        point(to + delta, reach),
        point(to + delta, lead),
        point(to, lead),
        end,
    ]);
    path.dedup_by(|a, b| a.x == b.x && a.y == b.y);
}

impl Plan {
    pub(crate) fn arrange(&mut self, preferred: &[Side]) {
        self.margin = self.existing_margin;
        let mut counts = [0; 4];
        let mut used = [0; 4];
        for (index, edge) in self.loops.iter().enumerate() {
            let (source, target) = edge.sides(preferred[index % preferred.len()]);
            counts[source as usize] += 1;
            if source != target {
                counts[target as usize] += 1;
            }
        }
        let mut bands = self.existing_bands;
        for (index, edge) in self.loops.iter_mut().enumerate() {
            let (source, target) = edge.sides(preferred[index % preferred.len()]);
            let (s, t) = (source as usize, target as usize);
            let start = edge.source.map_or_else(
                || {
                    anchor(
                        self.size,
                        source,
                        f64::from(counts[s] - used[s]) / f64::from(2 * counts[s] + 1),
                    )
                },
                |(_, point)| point,
            );
            let end = edge.target.map_or_else(
                || {
                    anchor(
                        self.size,
                        target,
                        f64::from(counts[t] + 1 + used[t]) / f64::from(2 * counts[t] + 1),
                    )
                },
                |(_, point)| point,
            );
            used[s] += 1;
            if source != target {
                used[t] += 1;
            }
            let half_label = if source != target {
                edge.label_size.width.max(edge.label_size.height) / 2.0
            } else if matches!(source, Side::North | Side::South) {
                edge.label_size.height / 2.0
            } else {
                edge.label_size.width / 2.0
            };
            let Insets {
                top,
                right,
                bottom,
                left,
            } = self.margin;
            let occupied = [top, right, bottom, left];
            let reach = self
                .spacing
                .max(occupied[s].max(occupied[t]) + self.lane_gap + half_label);
            route(&mut edge.path, self.size, start, source, end, target, reach);
            if source == target
                && let Some(band) = bands[s]
            {
                clear_inner_labels(&mut edge.path, self.size, source, band, self.lane_gap);
            }
            edge.center = midpoint(&edge.path);
            for &point in &edge.path {
                include(&mut self.margin, self.size, point);
            }
            let label = edge.label_box();
            include(
                &mut self.margin,
                self.size,
                Point {
                    x: label.origin.x,
                    y: label.origin.y,
                },
            );
            include(
                &mut self.margin,
                self.size,
                Point {
                    x: label.right(),
                    y: label.bottom(),
                },
            );
            include_label(&mut bands, self.size, label);
        }
    }

    fn retain_existing(&mut self, index: usize, edge: &ElkEdge) {
        self.existing.push(index);
        let owner = self.existing_origin;
        let mut include_local = |point: Point| {
            include(
                &mut self.existing_margin,
                self.size,
                Point {
                    x: point.x - owner.x,
                    y: point.y - owner.y,
                },
            );
        };
        for section in &edge.sections {
            for point in std::iter::once(section.start)
                .chain(section.bends.iter().copied())
                .chain(std::iter::once(section.end))
            {
                include_local(point);
            }
        }
        for &point in &edge.junction_points {
            include_local(point);
        }
        for label in edge
            .labels
            .iter()
            .filter(|label| label.x != 0.0 || label.y != 0.0)
        {
            include_local(Point {
                x: label.x,
                y: label.y,
            });
            include_local(Point {
                x: label.x + label.width,
                y: label.y + label.height,
            });
            let bounds = Rect {
                origin: d2_rs_core::Point {
                    x: label.x - owner.x,
                    y: label.y - owner.y,
                },
                size: Size {
                    width: label.width,
                    height: label.height,
                },
            };
            include_label(&mut self.existing_bands, self.size, bounds);
        }
    }

    pub(crate) fn write(&self, edges: &mut [ElkEdge], x: f64, y: f64, generate: bool) {
        let offset = Point { x, y };
        let delta = Point {
            x: x - self.existing_origin.x,
            y: y - self.existing_origin.y,
        };
        if delta.x != 0.0 || delta.y != 0.0 {
            for &index in &self.existing {
                let edge = &mut edges[index];
                for section in &mut edge.sections {
                    section.start = add(section.start, delta);
                    section.end = add(section.end, delta);
                    for point in &mut section.bends {
                        *point = add(*point, delta);
                    }
                }
                for point in &mut edge.junction_points {
                    *point = add(*point, delta);
                }
                for label in edge
                    .labels
                    .iter_mut()
                    .filter(|label| label.x != 0.0 || label.y != 0.0)
                {
                    label.x += delta.x;
                    label.y += delta.y;
                }
            }
        }
        if !generate {
            return;
        }
        for planned in &self.loops {
            let edge = &mut edges[planned.edge];
            let last = planned.path.len() - 1;
            edge.sections.push(ElkEdgeSection {
                id: Some(format!("{}_s0", edge.id)),
                start: add(planned.path[0], offset),
                end: add(planned.path[last], offset),
                bends: planned.path[1..last]
                    .iter()
                    .map(|&p| add(p, offset))
                    .collect(),
                incoming_shape: Some(edge.sources[0].clone()),
                outgoing_shape: Some(edge.targets[0].clone()),
            });
            let mut label_y = y + planned.center.y - planned.label_size.height / 2.0;
            for label in &mut edge.labels {
                label.x = x + planned.center.x - label.width / 2.0;
                label.y = label_y;
                label_y += label.height + 4.0;
            }
        }
    }

    pub(crate) fn intersects(&self, edges: &[ElkEdge], mut obstacle: Rect) -> bool {
        for edge in &self.loops {
            if rect_intersects(obstacle, edge.label_box())
                || edge
                    .path
                    .windows(2)
                    .any(|pair| enters_box(pair[0], pair[1], obstacle))
            {
                return true;
            }
        }
        obstacle.origin.x += self.existing_origin.x;
        obstacle.origin.y += self.existing_origin.y;
        for &index in &self.existing {
            let edge = &edges[index];
            for section in &edge.sections {
                let mut previous = section.start;
                for next in section
                    .bends
                    .iter()
                    .copied()
                    .chain(std::iter::once(section.end))
                {
                    if enters_box(previous, next, obstacle) {
                        return true;
                    }
                    previous = next;
                }
            }
            for label in edge
                .labels
                .iter()
                .filter(|label| label.x != 0.0 || label.y != 0.0)
            {
                if rect_intersects(
                    obstacle,
                    Rect {
                        origin: d2_rs_core::Point {
                            x: label.x,
                            y: label.y,
                        },
                        size: Size {
                            width: label.width,
                            height: label.height,
                        },
                    },
                ) {
                    return true;
                }
            }
        }
        false
    }
}

fn rect_intersects(a: Rect, b: Rect) -> bool {
    b.size.width > 0.0
        && b.size.height > 0.0
        && a.origin.x < b.right()
        && b.origin.x < a.right()
        && a.origin.y < b.bottom()
        && b.origin.y < a.bottom()
}

fn enters_box(start: Point, end: Point, rect: Rect) -> bool {
    let (mut enter, mut exit) = (0.0_f64, 1.0_f64);
    let mut axis = |a, b, lo, hi| {
        if a == b {
            return a > lo && a < hi;
        }
        let t0: f64 = (lo - a) / (b - a);
        let t1: f64 = (hi - a) / (b - a);
        enter = enter.max(t0.min(t1));
        exit = exit.min(t0.max(t1));
        enter < exit
    };
    axis(start.x, end.x, rect.origin.x, rect.right())
        && axis(start.y, end.y, rect.origin.y, rect.bottom())
}

pub(crate) fn check_fixed_size(
    graph: &ElkGraph,
    width: f64,
    height: f64,
    algorithm: &'static str,
) -> Result<(), crate::LayeringError> {
    let graph_width = graph.width.unwrap_or(0.0);
    let graph_height = graph.height.unwrap_or(0.0);
    if width > graph_width + 1e-8 || height > graph_height + 1e-8 {
        return Err(crate::LayeringError::Provider {
            algorithm,
            message: format!(
                "self-loop layout with padding requires {width:.2} x {height:.2}, exceeding fixed parent {:?} ({graph_width:.2} x {graph_height:.2})",
                graph.id
            ),
        });
    }
    Ok(())
}
