// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Pinned ovg.go boundary layers, port connections, fallback and corners.
use super::ovg_intersections::{Budget, check, descendant, rect, step};
use super::ovg_ports::{PortBuild, PortList};
use super::route_geometry::recovered_segment_intersects_box;
use super::{ArenaGraph, NodeId, Point, Rect};
use std::collections::BTreeSet;

pub(super) type Bounds = Option<(Point, Point)>;
fn required(bounds: Bounds) -> (Point, Point) {
    bounds.expect("runtime error: invalid memory address or nil pointer dereference")
}
pub(super) fn directions(bits: u16) -> impl Iterator<Item = i64> {
    (0..=8).filter(move |&raw| {
        if bits == 0 {
            raw == 8
        } else {
            bits & (1 << raw) != 0
        }
    })
}
fn near_graph_node(
    graph: &ArenaGraph,
    nodes: &[NodeId],
    point: Point,
    budget: Budget<'_, '_>,
) -> Result<bool, ()> {
    for &node in nodes {
        step(budget)?;
        if graph.nodes[node.0 as usize].is_container {
            continue;
        }
        let r = rect(graph, node);
        if r.origin.x - 20.0 <= point.x
            && r.origin.x + r.size.width + 20.0 >= point.x
            && r.origin.y - 20.0 <= point.y
            && r.origin.y + r.size.height + 20.0 >= point.y
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// ovgNearScan: near_graph_node without the guard, with its step count. A
/// point outside the union of the near boxes of all non-container nodes is
/// near none of them, so the scan would visit every node: the answer is
/// false and the count is the node count. Boxes that cannot contain a point
/// (NaN or inverted) stay out of the union; a non-container node without a
/// position disables the shortcut, so the scan panics where the stepped scan
/// does.
pub(super) struct NearScan {
    nodes: Vec<(bool, Option<Rect>)>,
    union: Option<(f64, f64, f64, f64)>,
}

impl NearScan {
    pub(super) fn new(graph: &ArenaGraph, nodes: &[NodeId]) -> Self {
        let nodes = nodes
            .iter()
            .map(|&node| {
                let n = &graph.nodes[node.0 as usize];
                (
                    n.is_container,
                    graph.position(node).map(|origin| Rect {
                        origin,
                        size: n.rect.size,
                    }),
                )
            })
            .collect::<Vec<_>>();
        let mut bounded = true;
        let mut union: Option<(f64, f64, f64, f64)> = None;
        for &(container, r) in &nodes {
            if container {
                continue;
            }
            let Some(r) = r else {
                bounded = false;
                break;
            };
            let left = r.origin.x - 20.0;
            let right = r.origin.x + r.size.width + 20.0;
            let top = r.origin.y - 20.0;
            let bottom = r.origin.y + r.size.height + 20.0;
            if !(left <= right && top <= bottom) {
                continue;
            }
            union = Some(match union {
                None => (left, right, top, bottom),
                Some((l, rt, t, b)) => (l.min(left), rt.max(right), t.min(top), b.max(bottom)),
            });
        }
        Self {
            nodes,
            // No node can be near any point when the union is empty.
            union: bounded.then_some(union.unwrap_or((1.0, 0.0, 1.0, 0.0))),
        }
    }

    pub(super) fn near(&self, point: Point) -> (bool, u64) {
        if let Some((left, right, top, bottom)) = self.union
            && !(left <= point.x && point.x <= right && top <= point.y && point.y <= bottom)
        {
            return (false, self.nodes.len() as u64);
        }
        let mut units = 0;
        for &(container, r) in &self.nodes {
            units += 1;
            if container {
                continue;
            }
            let r = r.expect("runtime error: invalid memory address or nil pointer dereference");
            if r.origin.x - 20.0 <= point.x
                && r.origin.x + r.size.width + 20.0 >= point.x
                && r.origin.y - 20.0 <= point.y
                && r.origin.y + r.size.height + 20.0 >= point.y
            {
                return (true, units);
            }
        }
        (false, units)
    }
}

/// The rectangles of one add_port_boundary_nodes sweep with their port
/// points and segment boxes, so the per-boundary scans need no lookups.
/// Valid while no node or port moves, which holds during the sweep.
struct BoundaryScan {
    rects: Vec<(
        NodeId,
        bool,
        Vec<Option<Point>>,
        super::route_geometry::SegmentBox,
    )>,
    near: NearScan,
}

impl BoundaryScan {
    fn new(
        build: &PortBuild,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        rectangles: &[NodeId],
    ) -> Self {
        let rects = rectangles
            .iter()
            .map(|&rectangle| {
                let ports = build
                    .ports
                    .get(&rectangle)
                    .map(PortList::nodes)
                    .unwrap_or_default()
                    .iter()
                    .map(|node| {
                        node.read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .point_ref
                            .as_ref()
                            .map(|p| p.get())
                    })
                    .collect();
                let segment_box = graph.position(rectangle).map_or(
                    super::route_geometry::SegmentBox::NEVER,
                    |origin| {
                        super::route_geometry::SegmentBox::new(Rect {
                            origin,
                            size: graph.nodes[rectangle.0 as usize].rect.size,
                        })
                    },
                );
                (
                    rectangle,
                    graph.nodes[rectangle.0 as usize].is_container,
                    ports,
                    segment_box,
                )
            })
            .collect();
        Self {
            rects,
            near: NearScan::new(graph, graph_nodes),
        }
    }

    /// The stepped rectangle scan for the segment from the port `first` of
    /// `owner` to `second`: the same rectangles in order, the port exemption
    /// with its per-port steps, the container exception with descendant's
    /// steps, and the first blocking rectangle ends the scan.
    fn ray_blocked(
        &self,
        graph: &ArenaGraph,
        owner: NodeId,
        first: Point,
        second: Point,
        direction: i64,
    ) -> (bool, u64) {
        let allows_port = match direction {
            4 => first.x == second.x && first.y > second.y,
            6 => first.x == second.x && first.y < second.y,
            7 => first.y == second.y && first.x > second.x,
            5 => first.y == second.y && first.x < second.x,
            _ => false,
        };
        let mut units = 0;
        for (rectangle, container, ports, segment_box) in &self.rects {
            units += 1;
            if allows_port {
                let mut exempt = false;
                for port in ports {
                    units += 1;
                    let port = port
                        .expect("runtime error: invalid memory address or nil pointer dereference");
                    if port == first || port == second {
                        exempt = true;
                        break;
                    }
                }
                if exempt {
                    continue;
                }
            }
            if !segment_box.intersects(first, second) {
                continue;
            }
            if *container {
                let (below, more) = descendant_counted(graph, Some(owner), *rectangle);
                units += more;
                if below {
                    continue;
                }
            }
            return (true, units);
        }
        (false, units)
    }
}

/// descendant without the guard, plus its step count (one per level).
pub(super) fn descendant_counted(
    graph: &ArenaGraph,
    mut node: Option<NodeId>,
    ancestor: NodeId,
) -> (bool, u64) {
    use super::ovg_groups::group;
    use crate::internal::owner_groups::OwnerGroupKind::{Cluster, Sequence};
    let ancestor = Some(ancestor);
    let mut units = 0;
    loop {
        units += 1;
        if node == ancestor {
            return (true, units);
        }
        let Some(id) = node else {
            return (ancestor.is_none(), units);
        };
        let n = &graph.nodes[id.0 as usize];
        node = if let Some(container) = n.container {
            Some(container)
        } else if let Some(cluster) = group(graph, id, Cluster) {
            cluster.vessel(graph)
        } else if let Some(sequence) = group(graph, id, Sequence) {
            sequence.vessel(graph)
        } else {
            return (ancestor.is_none(), units);
        };
    }
}

impl PortBuild {
    // Most blockers have direction NONE. Keep their direction test and box
    // query outside the port walk, whose work guard needs a much larger frame.
    // ovg_resource.go:429-464 likewise skips the walk unless a port can exempt
    // this segment; its checks and point reads stay in the same order below.
    #[inline(always)]
    pub(super) fn passes_through_allowing_ports(
        &self,
        graph: &ArenaGraph,
        owner: NodeId,
        first: Point,
        second: Point,
        direction: i64,
        budget: Budget<'_, '_>,
    ) -> Result<bool, ()> {
        let allows_port = match direction {
            4 => first.x == second.x && first.y > second.y,
            6 => first.x == second.x && first.y < second.y,
            7 => first.y == second.y && first.x > second.x,
            5 => first.y == second.y && first.x < second.x,
            _ => false,
        };
        if allows_port && self.endpoint_is_port(owner, first, second, budget)? {
            return Ok(false);
        }
        // Source evaluates PassesThrough before guard.check; its nil box
        // origin yields false, unlike the proximity predicate's dereference.
        let blocked = match graph.position(owner) {
            Some(origin) => recovered_segment_intersects_box(
                first,
                second,
                Rect {
                    origin,
                    size: graph.nodes[owner.0 as usize].rect.size,
                },
            ),
            None => false,
        };
        check(budget)?;
        Ok(blocked)
    }

    #[inline(never)]
    fn endpoint_is_port(
        &self,
        owner: NodeId,
        first: Point,
        second: Point,
        budget: Budget<'_, '_>,
    ) -> Result<bool, ()> {
        // Only the exemption scan reads the owner's port list; the map is
        // not mutated by this predicate's context callbacks.
        let ports = self
            .ports
            .get(&owner)
            .map(PortList::nodes)
            .unwrap_or_default();
        for node in ports {
            step(budget)?;
            let point = node
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .point();
            if point == first || point == second {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn add_boundary_layers(
        &mut self,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        bounds: Bounds,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        for layer in 1..=3 {
            step(budget)?;
            let count = self.members.len();
            for slot in 0..count {
                let index = self.members[slot];
                step(budget)?;
                let point = self.nodes[index].point();
                let (tl, br) = required(bounds);
                let delta = 20.0 * f64::from(layer);
                let mut boundary = None;
                // Each later matching side overwrites the previous candidate.
                if point.y == tl.y {
                    boundary = Some(Point {
                        x: point.x,
                        y: point.y - delta,
                    });
                }
                if point.y == br.y {
                    boundary = Some(Point {
                        x: point.x,
                        y: point.y + delta,
                    });
                }
                if point.x == tl.x {
                    boundary = Some(Point {
                        x: point.x - delta,
                        y: point.y,
                    });
                }
                if point.x == br.x {
                    boundary = Some(Point {
                        x: point.x + delta,
                        y: point.y,
                    });
                }
                if let Some(boundary) = boundary
                    && !near_graph_node(graph, graph_nodes, boundary, budget)?
                {
                    self.add_point(boundary, budget)?;
                }
            }
        }
        Ok(())
    }

    fn create_port_boundary_connections(
        &mut self,
        owner: NodeId,
        ports: &[usize],
        bounds: Bounds,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        let mut seen = BTreeSet::new();
        for &index in ports {
            step(budget)?;
            if !seen.insert(index) {
                continue;
            }
            for direction in directions(self.port_directions(index, owner)) {
                step(budget)?;
                let point = self.nodes[index].point();
                let point = match direction {
                    4 => Point {
                        x: point.x,
                        y: point.y - 20.0,
                    },
                    6 => Point {
                        x: point.x,
                        y: point.y + 20.0,
                    },
                    7 => Point {
                        x: point.x - 20.0,
                        y: point.y,
                    },
                    5 => Point {
                        x: point.x + 20.0,
                        y: point.y,
                    },
                    _ => continue,
                };
                let new_node = self.add_point(point, budget)?;
                for layer in 1..=3 {
                    step(budget)?;
                    let (tl, br) = required(bounds);
                    // addPoint may reuse an earlier signed-zero representative.
                    let point = self.nodes[new_node].point();
                    let delta = 20.0 * f64::from(layer);
                    let pair = if direction == 4 || direction == 6 {
                        [
                            Point {
                                x: tl.x - delta,
                                y: point.y,
                            },
                            Point {
                                x: br.x + delta,
                                y: point.y,
                            },
                        ]
                    } else {
                        [
                            Point {
                                x: point.x,
                                y: tl.y - delta,
                            },
                            Point {
                                x: point.x,
                                y: br.y + delta,
                            },
                        ]
                    };
                    self.add_point(pair[0], budget)?;
                    self.add_point(pair[1], budget)?;
                }
            }
        }
        check(budget)
    }

    pub(super) fn add_port_boundary_nodes(
        &mut self,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        rectangles: &[NodeId],
        bounds: Bounds,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        // ovg_fastpath.go addPortConnectionNodesAtBoundaries: without a
        // caller context, each boundary point's rectangle scan and proximity
        // scan are evaluated without the guard and their steps charged with
        // one step_n before the point is added.
        let counted = budget
            .counted_scans()
            .then(|| BoundaryScan::new(self, graph, graph_nodes, rectangles));
        for layer in 1..=3 {
            step(budget)?;
            // Go permits varying Ports-map traversal. This stable native
            // traversal is not a claim of a guaranteed source map order.
            for owner in self.port_order.clone() {
                step(budget)?;
                let ports = self.ports[&owner]
                    .iter()
                    .map(|&(index, _)| index)
                    .collect::<Vec<_>>();
                let mut added = false;
                let mut seen = BTreeSet::new();
                for &index in &ports {
                    step(budget)?;
                    if !seen.insert(index) {
                        continue;
                    }
                    for direction in directions(self.port_directions(index, owner)) {
                        step(budget)?;
                        let point = self.nodes[index].point();
                        let (tl, br) = required(bounds);
                        let delta = 20.0 * f64::from(layer);
                        let boundaries = [
                            Point {
                                x: point.x,
                                y: tl.y - delta,
                            },
                            Point {
                                x: point.x,
                                y: br.y + delta,
                            },
                            Point {
                                x: tl.x - delta,
                                y: point.y,
                            },
                            Point {
                                x: br.x + delta,
                                y: point.y,
                            },
                        ];
                        if let Some(scan) = &counted {
                            for boundary in boundaries {
                                let (blocked, mut units) =
                                    scan.ray_blocked(graph, owner, point, boundary, direction);
                                units += 1; // the boundary point's own step
                                if blocked {
                                    budget.step_n(units)?;
                                    continue;
                                }
                                let (near, more) = scan.near.near(boundary);
                                budget.step_n(units + more)?;
                                if !near {
                                    self.add_point(boundary, budget)?;
                                    added = true;
                                }
                            }
                            continue;
                        }
                        for boundary in boundaries {
                            step(budget)?;
                            let mut blocked = false;
                            for &rectangle in rectangles {
                                step(budget)?;
                                if self.passes_through_allowing_ports(
                                    graph, rectangle, point, boundary, direction, budget,
                                )? {
                                    let ancestor_container = graph.nodes[rectangle.0 as usize]
                                        .is_container
                                        && descendant(graph, Some(owner), rectangle, budget)?;
                                    if !ancestor_container {
                                        blocked = true;
                                        break;
                                    }
                                }
                            }
                            if blocked {
                                continue;
                            }
                            if !near_graph_node(graph, graph_nodes, boundary, budget)? {
                                self.add_point(boundary, budget)?;
                                added = true;
                            }
                        }
                    }
                }
                if !added {
                    self.create_port_boundary_connections(owner, &ports, bounds, budget)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn add_corners(
        &mut self,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        bounds: Bounds,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        for layer in 1..=3 {
            step(budget)?;
            let (tl, br) = required(bounds);
            let delta = 20.0 * f64::from(layer);
            let corners = [
                Point {
                    x: tl.x - delta,
                    y: tl.y - delta,
                },
                Point {
                    x: br.x + delta,
                    y: tl.y - delta,
                },
                Point {
                    x: br.x + delta,
                    y: br.y + delta,
                },
                Point {
                    x: tl.x - delta,
                    y: br.y + delta,
                },
            ];
            for corner in corners {
                if !near_graph_node(graph, graph_nodes, corner, budget)? {
                    self.add_point(corner, budget)?;
                }
            }
        }
        check(budget)
    }
}

#[cfg(test)]
mod tests {
    use super::super::route_search_guard::OvgBuildBudget;
    use super::*;
    use crate::internal::limits::{Context, ContextError};
    use std::cell::Cell;
    fn graph() -> ArenaGraph {
        let input = serde_json::json!({"nodes":[{"id":1,"width":0,"height":0,"topLeft":{"x":0,"y":0}}],
            "edges":[{"id":11,"from":1,"to":1,"points":[]}],"containers":{"0":[1]}});
        ArenaGraph::from_input(
            &crate::graphjson::graphjson_to_graph(&serde_json::to_vec(&input).unwrap()).unwrap(),
        )
    }
    struct Caller {
        polls: Cell<u64>,
        cancel_at: u64,
    }
    impl Context for Caller {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<ContextError> {
            let n = self.polls.get() + 1;
            self.polls.set(n);
            (self.cancel_at != 0 && n >= self.cancel_at).then_some(ContextError::Cancelled)
        }
    }
    #[test]
    fn fallback_visits_every_coincident_port_direction_once() {
        let graph = graph();
        let mut build = PortBuild::default();
        build
            .add_ports(
                &graph,
                &[NodeId(0)],
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let ports = build.ports[&NodeId(0)]
            .iter()
            .map(|&(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(ports.len(), 12);
        assert_eq!(build.nodes.len(), 1);
        build
            .create_port_boundary_connections(
                NodeId(0),
                &ports,
                Some((Point { x: 0.0, y: 0.0 }, Point { x: 0.0, y: 0.0 })),
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        assert_eq!(build.nodes.len(), 25);
        for point in [
            Point { x: 0.0, y: -20.0 },
            Point { x: 20.0, y: 0.0 },
            Point { x: 0.0, y: 20.0 },
            Point { x: -20.0, y: 0.0 },
            Point { x: -60.0, y: 20.0 },
            Point { x: 20.0, y: -60.0 },
        ] {
            assert!(build.nodes.iter().any(|node| node.read().point() == point));
        }
    }
    /// The counted boundary sweep charges exactly what the stepped sweep
    /// charges, adds the same points in the same order, and fails at the
    /// same unit with the same counts left behind.
    #[test]
    fn counted_boundary_sweep_matches_the_stepped_sweep() {
        use super::super::route_search_guard::{MAX_OVG_WORK_UNITS, RouteStageWork};
        let mut nodes = Vec::new();
        for (i, (x, y, w, h)) in [
            (0.0, 0.0, 40.0, 40.0),
            (200.0, 120.0, 40.0, 60.0),
            (90.0, 300.0, 80.0, 40.0),
            (320.0, 0.0, 40.0, 40.0),
            (100.0, 140.0, 60.0, 30.0),
            (400.0, 200.0, 200.0, 160.0),
            (440.0, 240.0, 40.0, 40.0),
        ]
        .into_iter()
        .enumerate()
        {
            nodes.push(serde_json::json!({"id":i+1,"width":w,"height":h,"topLeft":{"x":x,"y":y}}));
        }
        let input = serde_json::json!({"nodes":nodes,"edges":[
            {"id":11,"from":1,"to":2,"points":[]},
            {"id":12,"from":3,"to":4,"points":[]},
            {"id":13,"from":5,"to":7,"points":[]},
            {"id":14,"from":1,"to":7,"points":[]}
        ],"containers":{"0":[1,2,3,4,5,6],"6":[7]}});
        let graph = ArenaGraph::from_input(
            &crate::graphjson::graphjson_to_graph(&serde_json::to_vec(&input).unwrap()).unwrap(),
        );
        let all = (0..graph.nodes.len() as u32)
            .map(NodeId)
            .collect::<Vec<_>>();
        let bounds = Some((Point { x: -10.0, y: -10.0 }, Point { x: 700.0, y: 700.0 }));
        let run = |counted: bool, work: u64, aggregate_used: u64, aggregate_limit: u64| {
            let token = d2_rs_core::CancellationToken::new();
            crate::internal::with_cancellation(Some(&token), || {
                let aggregate = RouteStageWork::new(aggregate_limit);
                aggregate.reserve(aggregate_used).unwrap();
                let budget = OvgBuildBudget::for_current_scope(Some(aggregate.clone()));
                let mut build = PortBuild::default();
                build
                    .add_ports(&graph, &all, &OvgBuildBudget::new())
                    .unwrap();
                budget.set_work_for_test(work);
                if !counted {
                    budget.force_stepped_scans();
                }
                let result = build.add_port_boundary_nodes(&graph, &all, &all, bounds, &budget);
                let points = build
                    .member_nodes()
                    .map(|n| {
                        let p = n.point();
                        (p.x.to_bits(), p.y.to_bits())
                    })
                    .collect::<Vec<_>>();
                (
                    result.is_ok(),
                    budget.observed_resources(),
                    {
                        // Counted scans leave steps pending, as ovgBuildGuard does.
                        let _ = budget.flush_stage();
                        aggregate.used()
                    },
                    budget.exhausted(),
                    points,
                )
            })
        };
        let unlimited = u64::MAX / 4;
        let clean = run(false, 0, 0, unlimited);
        assert!(clean.0);
        let total = clean.1[0];
        assert!(total > 3000, "the sweep crosses several poll boundaries");
        let mut cases = Vec::new();
        for work in [0, 1, 1023, 1024, 5000] {
            for aggregate_used in [0, 511, 1023, 3000] {
                cases.push((work, aggregate_used, unlimited));
            }
        }
        for offset in [total / 2, total / 3 + 1, 1] {
            cases.push((MAX_OVG_WORK_UNITS - offset, 0, unlimited));
            cases.push((7, 1000, 1000 + offset));
        }
        let mut failures = 0;
        for (work, aggregate_used, aggregate_limit) in cases {
            let stepped = run(false, work, aggregate_used, aggregate_limit);
            let counted = run(true, work, aggregate_used, aggregate_limit);
            failures += usize::from(!stepped.0);
            assert_eq!(
                stepped, counted,
                "work {work}, aggregate {aggregate_used}/{aggregate_limit}"
            );
        }
        assert_eq!(failures, 6, "every limit case fails part-way");
    }
    #[test]
    fn nil_bounds_are_read_after_the_guarded_layer_and_node_steps() {
        let graph = graph();
        let mut build = PortBuild::default();
        build
            .add_boundary_layers(
                &graph,
                &[],
                None,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        build
            .add_point(
                Point { x: 0.0, y: 0.0 },
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let context = Caller {
            polls: Cell::new(0),
            cancel_at: 3,
        };
        let budget = OvgBuildBudget::with_context(&context);
        assert!(
            build
                .add_boundary_layers(&graph, &[], None, &budget)
                .is_err()
        );
        assert_eq!(context.polls.get(), 3);
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            build.add_boundary_layers(
                &graph,
                &[],
                None,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
        }));
        assert!(panic.is_err());
    }
    #[test]
    fn box_clipping_rejects_nan_bounds_and_propagates_nan_clip_values() {
        let first = Point { x: -10.0, y: 0.0 };
        let second = Point { x: 10.0, y: 0.0 };
        let mut bounds = Rect {
            origin: Point { x: 0.0, y: 0.0 },
            size: crate::Size {
                width: f64::NAN,
                height: 40.0,
            },
        };
        assert!(!recovered_segment_intersects_box(first, second, bounds));
        bounds.size.width = 40.0;
        assert!(!recovered_segment_intersects_box(
            Point {
                x: f64::NAN,
                y: -10.0
            },
            Point { x: 50.0, y: 50.0 },
            bounds
        ));
    }
    #[test]
    fn nil_origin_does_not_panic_in_passes_through_and_still_checks_context() {
        let mut graph = graph();
        let nil = graph.allocate_owner_node_point(None);
        graph.bind_owner_node_point(NodeId(0), nil).unwrap();
        let build = PortBuild::default();
        let context = Caller {
            polls: Cell::new(0),
            cancel_at: 1,
        };
        let budget = OvgBuildBudget::with_context(&context);
        assert!(
            build
                .passes_through_allowing_ports(
                    &graph,
                    NodeId(0),
                    Point { x: 0.0, y: 0.0 },
                    Point { x: 100.0, y: 0.0 },
                    8,
                    &budget
                )
                .is_err()
        );
        assert_eq!(context.polls.get(), 1);
        assert!(
            !build
                .passes_through_allowing_ports(
                    &graph,
                    NodeId(0),
                    Point { x: 0.0, y: 0.0 },
                    Point { x: 100.0, y: 0.0 },
                    8,
                    &super::super::route_search_guard::OvgBuildBudget::new()
                )
                .unwrap()
        );
    }
}
