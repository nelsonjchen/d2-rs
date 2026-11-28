// Copyright (c) 2026 The elk-go Authors.
// SPDX-License-Identifier: EPL-2.0
// elk-go v0.3.2/internal/force/{selfloops,loop_clearance}.go and stress/fixed_loops.go.

use super::{Arena, Component, ElkGraph, LayeringError, V};
use crate::self_loops::Side;
use d2_rs_core::{Point, Rect, Size};
use std::collections::{BTreeMap, BTreeSet};

impl Arena {
    pub(super) fn occupied_bounds(&self, node: usize) -> (V, V) {
        let p = &self.particles[node];
        let half = p.size.scale(0.5);
        let mut min = p.position.sub(half);
        let mut max = p.position.add(half);
        if let Some(plan) = self.loop_plans.get(&node) {
            min.x -= plan.margin.left;
            min.y -= plan.margin.top;
            max.x += plan.margin.right;
            max.y += plan.margin.bottom;
        }
        (min, max)
    }

    pub(super) fn loop_extent(&self, node: usize, delta: V, distance: f64) -> f64 {
        let Some(plan) = self.loop_plans.get(&node) else {
            return 0.0;
        };
        let margin = plan.margin;
        let horizontal = (delta.x * margin.right).max(-delta.x * margin.left);
        let vertical = (delta.y * margin.bottom).max(-delta.y * margin.top);
        (horizontal + vertical) / distance
    }

    pub(super) fn arrange_loops(&mut self, component: &Component) -> bool {
        if self.loop_plans.is_empty() {
            return false;
        }
        let mut has_loops = false;
        for &owner in &component.nodes {
            let Some(plan) = self.loop_plans.get_mut(&owner) else {
                continue;
            };
            has_loops = true;
            let mut sides = Side::DEFAULT.map(|side| (side, 0.0));
            for &other in &component.nodes {
                let delta = self.particles[other]
                    .position
                    .sub(self.particles[owner].position);
                let distance = crate::go_math::hypot(delta.x, delta.y);
                if distance == 0.0 {
                    continue;
                }
                for ((_, penalty), projection) in
                    sides.iter_mut().zip([-delta.x, delta.x, -delta.y, delta.y])
                {
                    if projection > 0.0 {
                        let cosine = projection / distance;
                        *penalty += cosine * cosine / distance;
                    }
                }
            }
            sides.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            let preferred = sides.map(|(side, _)| side);
            let count = 1 + sides[1..]
                .iter()
                .take_while(|(_, penalty)| *penalty == 0.0)
                .count();
            plan.arrange(&preferred[..count]);
        }
        has_loops
    }

    pub(super) fn fit_fixed_loops(
        &mut self,
        component: &Component,
        graph: &ElkGraph,
        fixed: impl Fn(usize) -> bool,
    ) -> Result<(), LayeringError> {
        let fixed: Vec<_> = component
            .nodes
            .iter()
            .copied()
            .filter(|&node| fixed(node))
            .collect();
        for &owner in &fixed {
            let Some(plan) = self.loop_plans.get_mut(&owner) else {
                continue;
            };
            let p = &self.particles[owner];
            let origin = p.position.sub(p.size.scale(0.5));
            let fits = |plan: &crate::self_loops::Plan| {
                fixed
                    .iter()
                    .copied()
                    .filter(|&node| node != owner)
                    .all(|node| {
                        let other = &self.particles[node];
                        let position = other.position.sub(other.size.scale(0.5)).sub(origin);
                        !plan.intersects(
                            &graph.edges,
                            Rect {
                                origin: Point {
                                    x: position.x,
                                    y: position.y,
                                },
                                size: Size {
                                    width: other.size.x,
                                    height: other.size.y,
                                },
                            },
                        )
                    })
            };
            if fits(plan) {
                continue;
            }
            let clear = Side::DEFAULT.into_iter().any(|side| {
                plan.arrange(&[side]);
                fits(plan)
            });
            if !clear {
                return Err(LayeringError::Provider {
                    algorithm: "org.eclipse.elk.stress",
                    message: format!(
                        "cannot route self-loops on fixed node {:?} clear of other fixed nodes",
                        graph.children[owner].id
                    ),
                });
            }
        }
        Ok(())
    }

    pub(super) fn loop_clearance_distance(&self, first: usize, second: usize, gap: f64) -> f64 {
        let a = self.particles[first].position;
        let b = self.particles[second].position;
        let direction = b.sub(a);
        let length =
            crate::js_trig::product_sum(direction.x, direction.x, direction.y * direction.y).sqrt();
        if length == 0.0 {
            return 0.0;
        }
        let direction = direction.scale(1.0 / length);
        let (first_min, first_max) = self.occupied_bounds(first);
        let (second_min, second_max) = self.occupied_bounds(second);
        let x = if direction.x > 0.0 {
            (first_max.x - a.x + b.x - second_min.x + gap) / direction.x
        } else if direction.x < 0.0 {
            (second_max.x - b.x + a.x - first_min.x + gap) / -direction.x
        } else {
            f64::INFINITY
        };
        let y = if direction.y > 0.0 {
            (first_max.y - a.y + b.y - second_min.y + gap) / direction.y
        } else if direction.y < 0.0 {
            (second_max.y - b.y + a.y - first_min.y + gap) / -direction.y
        } else {
            f64::INFINITY
        };
        x.min(y)
    }

    pub(super) fn separate_footprints(
        &mut self,
        component: &Component,
        spacing: f64,
        can_move: impl Fn(usize) -> bool,
        move_x: bool,
        move_y: bool,
    ) {
        if component.nodes.len() < 2
            || (!move_x && !move_y)
            || (self.loop_plans.is_empty() && self.compound_endpoints.is_empty())
            || !component.nodes.iter().any(|node| {
                self.loop_plans.contains_key(node) || self.compound_endpoints.contains(node)
            })
        {
            return;
        }
        let mut placed = Vec::with_capacity(component.nodes.len());
        placed.extend(
            component
                .nodes
                .iter()
                .copied()
                .filter(|&node| !can_move(node)),
        );
        let (mut x, mut y) = (Vec::new(), Vec::new());
        let mut moved = BTreeMap::new();
        let gap = spacing.max(0.0);
        for &node in component.nodes.iter().filter(|&&node| can_move(node)) {
            x.clear();
            y.clear();
            let mut conflict = false;
            let (min, max) = self.occupied_bounds(node);
            for &other in &placed {
                let (other_min, other_max) = self.occupied_bounds(other);
                let dx = (other_min.x - max.x - gap, other_max.x - min.x + gap);
                let dy = (other_min.y - max.y - gap, other_max.y - min.y + gap);
                let overlap_x = dx.0 < 0.0 && dx.1 > 0.0;
                let overlap_y = dy.0 < 0.0 && dy.1 > 0.0;
                conflict |= overlap_x
                    && overlap_y
                    && (self.loop_plans.contains_key(&node)
                        || self.loop_plans.contains_key(&other)
                        || self.compound_endpoints.contains(&node)
                        || self.compound_endpoints.contains(&other)
                        || moved.contains_key(&other));
                if move_x && overlap_y {
                    x.push(dx);
                }
                if move_y && overlap_x {
                    y.push(dy);
                }
            }
            if conflict {
                let dx = if move_x {
                    nearest_clear_displacement(&mut x)
                } else {
                    f64::INFINITY
                };
                let dy = if move_y {
                    nearest_clear_displacement(&mut y)
                } else {
                    f64::INFINITY
                };
                let delta = if dx.abs() <= dy.abs() {
                    V { x: dx, y: 0.0 }
                } else {
                    V { x: 0.0, y: dy }
                };
                self.particles[node].position = self.particles[node].position.add(delta);
                moved.insert(node, delta);
            }
            placed.push(node);
        }
        if moved.is_empty() {
            return;
        }
        // A cyclic component can contain the same edge twice.
        let mut adjusted = BTreeSet::new();
        for &index in &component.edges {
            let edge = &self.edges[index];
            let source = moved.get(&edge.source);
            let target = moved.get(&edge.target);
            if source.is_none() && target.is_none() || !adjusted.insert(index) {
                continue;
            }
            let (source, target) = (
                source.copied().unwrap_or_default(),
                target.copied().unwrap_or_default(),
            );
            for (i, &bend) in edge.bends.iter().enumerate() {
                let t = (i + 1) as f64 / (edge.bends.len() + 1) as f64;
                let p = &mut self.particles[bend].position;
                *p = p.add(source.scale(1.0 - t)).add(target.scale(t));
            }
            for i in 0..self.edges[index].labels.len() {
                self.refresh(self.edges[index].labels[i]);
            }
        }
    }
}

// The nearest free translation is a boundary of the merged open interval
// containing zero.
fn nearest_clear_displacement(intervals: &mut [(f64, f64)]) -> f64 {
    intervals.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut run = intervals[0];
    for &(min, max) in &intervals[1..] {
        if min >= run.1 {
            if run.1 > 0.0 {
                break;
            }
            run = (min, max);
        } else {
            run.1 = run.1.max(max);
        }
    }
    if -run.0 < run.1 { run.0 } else { run.1 }
}
