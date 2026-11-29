// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Diagnostic verifier for a swap edge-length session (diagnostic-traces
//! builds only, enabled by `D2RS_VERIFY_SWAP_SESSION`).
//!
//! Go's SwapOptimize scores trials through `placementcost.EdgeLengthSession`
//! (edge_length_session.go), which keeps the per-node terms of its base
//! evaluation and re-evaluates only the terms a trial can change. Rust still
//! scores every trial with the full sum. This module recomputes the global
//! score of the base and of every scored trial serially, term by term, and:
//!
//! - asserts that the ordered fold of the terms and the crossing penalty is
//!   bit-equal to the score the swap pass used, so a session that stores
//!   terms and sums them in node order reproduces it;
//! - classifies each trial's terms against the base: terms whose bits
//!   changed, terms a direct-read rule marks dirty (the node or an endpoint
//!   of one of its scoring edges moved; as in Go's sessionGeom, a node's
//!   herd fence orientation and value count as its geometry), and terms a bounds rule adds (a
//!   moved box, before or after the trial, is not excluded by the box that
//!   spans the node and all its edge endpoints). A changed term that neither
//!   rule marks is a term such a session would get wrong; it is counted and
//!   the first ones are printed.
//!
//! The counts are printed after each swap pass as `SWAP_SESSION_VERIFY`.

use super::super::{ArenaGraph, NodeId, Orientation};
use d2_rs_core::{Point, Size};
use std::cell::RefCell;

pub(super) fn enabled() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_SWAP_SESSION")
}

struct Base {
    nodes: Vec<NodeId>,
    terms: Vec<u64>,
    geometry: Vec<Geometry>,
    costs: [u64; 3],
}

#[derive(Default)]
struct Stats {
    bases: u64,
    trials: u64,
    cost_fallback: u64,
    topology_changed: u64,
    terms: u64,
    moved: u64,
    changed: u64,
    direct: u64,
    bounds: u64,
    changed_not_direct: u64,
    missed: u64,
    family: u64,
    family_bounds: u64,
    family_missed: u64,
}

thread_local! {
    static STATE: RefCell<(Option<Base>, Stats)> = RefCell::new((None, Stats::default()));
}

type Geometry = (Option<Point>, Size, Option<(Orientation, u64)>);

fn geometry(graph: &ArenaGraph, nodes: &[NodeId]) -> Vec<Geometry> {
    nodes
        .iter()
        .map(|&node| {
            (
                graph.active_node_position(node),
                graph.active_node_size(node),
                graph
                    .herd_assignment_snapshot(node)
                    .map(|herd| (herd.orientation, herd.value.to_bits())),
            )
        })
        .collect()
}

fn terms_checked(graph: &ArenaGraph, score: f64, what: &str) -> (Vec<NodeId>, Vec<u64>) {
    let (nodes, terms, total) = graph.global_sized_edge_length_terms_for_verify(true);
    assert!(
        total.to_bits() == score.to_bits(),
        "swap session verify: {what} total 0x{:016x} differs from the score 0x{:016x}",
        total.to_bits(),
        score.to_bits()
    );
    (nodes, terms.into_iter().map(f64::to_bits).collect())
}

/// The swap pass measured its base state (`current_global`).
pub(super) fn base(graph: &ArenaGraph, score: f64) {
    let (nodes, terms) = terms_checked(graph, score, "base");
    let geometry = geometry(graph, &nodes);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.1.bases += 1;
        state.0 = Some(Base {
            nodes,
            terms,
            geometry,
            costs: cost_bits(graph),
        });
    });
}

fn cost_bits(graph: &ArenaGraph) -> [u64; 3] {
    let costs = graph.raw_routing_costs();
    [costs.0.to_bits(), costs.1.to_bits(), costs.2.to_bits()]
}

type Box2 = (f64, f64, f64, f64);

fn box_of(position: Option<Point>, size: Size) -> Option<Box2> {
    let position = position?;
    Some((
        position.x,
        position.y,
        position.x + size.width,
        position.y + size.height,
    ))
}

fn union(a: Box2, b: Box2) -> Box2 {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// The scoring paths' bounds filter: entirely on one side of the bounds.
fn excluded(bounds: Box2, other: Box2) -> bool {
    other.2 < bounds.0 || other.0 > bounds.2 || other.3 < bounds.1 || other.1 > bounds.3
}

/// A trial's global score was computed.
pub(super) fn trial(graph: &ArenaGraph, score: f64) {
    let (nodes, terms) = terms_checked(graph, score, "trial");
    let current = geometry(graph, &nodes);
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        let (base, stats) = &mut *state;
        stats.trials += 1;
        let Some(base) = base.as_ref() else {
            stats.topology_changed += 1;
            return;
        };
        if base.nodes != nodes {
            stats.topology_changed += 1;
            return;
        }
        // edge_length_session.go leaves a graph whose turn or crossing cost
        // is still 0 to the plain EdgeLength, which initializes it.
        if graph.raw_turn_cost() == 0.0
            || graph.raw_crossing_cost() == 0.0
            || cost_bits(graph) != base.costs
        {
            stats.cost_fallback += 1;
            return;
        }
        let index_of = |node: NodeId| nodes.iter().position(|&candidate| candidate == node);
        let moved = (0..nodes.len())
            .filter(|&index| current[index] != base.geometry[index])
            .collect::<Vec<_>>();
        stats.moved += moved.len() as u64;
        let mut moved_flag = vec![false; nodes.len()];
        for &index in &moved {
            moved_flag[index] = true;
        }
        let moved_boxes = moved
            .iter()
            .flat_map(|&index| {
                [
                    box_of(base.geometry[index].0, base.geometry[index].1),
                    box_of(current[index].0, current[index].1),
                ]
            })
            .flatten()
            .collect::<Vec<_>>();
        for (index, &node) in nodes.iter().enumerate() {
            stats.terms += 1;
            let changed = terms[index] != base.terms[index];
            let mut direct = moved_flag[index];
            let mut bounds = box_of(current[index].0, current[index].1);
            for edge in graph.scoring_edge_ids(node).iter() {
                let record = &graph.edge_records[edge.0 as usize];
                let other = if record.from == node {
                    record.to
                } else {
                    record.from
                };
                match index_of(other) {
                    Some(other_index) => {
                        direct |= moved_flag[other_index];
                        if let (Some(left), Some(right)) =
                            (bounds, box_of(current[other_index].0, current[other_index].1))
                        {
                            bounds = Some(union(left, right));
                        }
                    }
                    // An endpoint outside the graph's node order: the term
                    // reads a view this rule does not model.
                    None => direct = true,
                }
            }
            let by_bounds = !direct
                && bounds.is_none_or(|bounds| {
                    moved_boxes.iter().any(|&other| !excluded(bounds, other))
                });
            // The family rule: the node and its descendants, the endpoints
            // of all their scoring edges, and those endpoints' descendants
            // (symmetry reads children's and neighbours' values).
            let mut family = vec![node];
            family.extend(graph.active_descendants(node));
            let inner = family.len();
            for member in 0..inner {
                for edge in graph.scoring_edge_ids(family[member]).iter() {
                    let record = &graph.edge_records[edge.0 as usize];
                    for endpoint in [record.from, record.to] {
                        if !family.contains(&endpoint) {
                            family.push(endpoint);
                            for descendant in graph.active_descendants(endpoint) {
                                if !family.contains(&descendant) {
                                    family.push(descendant);
                                }
                            }
                        }
                    }
                }
            }
            let mut family_direct = false;
            let mut family_box: Option<Box2> = None;
            for &member in &family {
                match index_of(member) {
                    Some(member_index) => {
                        family_direct |= moved_flag[member_index];
                        if let Some(member_box) =
                            box_of(current[member_index].0, current[member_index].1)
                        {
                            family_box = Some(family_box.map_or(member_box, |bounds| {
                                union(bounds, member_box)
                            }));
                        }
                    }
                    None => family_direct = true,
                }
            }
            let family_by_bounds = !family_direct
                && family_box.is_none_or(|bounds| {
                    moved_boxes.iter().any(|&other| !excluded(bounds, other))
                });
            stats.family += u64::from(family_direct);
            stats.family_bounds += u64::from(family_by_bounds);
            if changed && !family_direct && !family_by_bounds {
                stats.family_missed += 1;
                if stats.family_missed <= 20 {
                    eprintln!(
                        "SWAP_SESSION_VERIFY_FAMILY_MISS node={} family={} moved={:?} base=0x{:016x} trial=0x{:016x}",
                        graph.nodes[node.0 as usize].tala_id,
                        family.len(),
                        moved
                            .iter()
                            .map(|&moved_index| graph.nodes[nodes[moved_index].0 as usize].tala_id)
                            .collect::<Vec<_>>(),
                        base.terms[index],
                        terms[index]
                    );
                }
            }
            stats.changed += u64::from(changed);
            stats.direct += u64::from(direct);
            stats.bounds += u64::from(by_bounds);
            if changed && !direct {
                stats.changed_not_direct += 1;
            }
            if changed && !direct && !by_bounds {
                stats.missed += 1;
                if stats.missed <= 20 {
                    eprintln!(
                        "SWAP_SESSION_VERIFY_MISS node={} moved={:?} base=0x{:016x} trial=0x{:016x}",
                        graph.nodes[node.0 as usize].tala_id,
                        moved
                            .iter()
                            .map(|&moved_index| graph.nodes[nodes[moved_index].0 as usize].tala_id)
                            .collect::<Vec<_>>(),
                        base.terms[index],
                        terms[index]
                    );
                }
            }
        }
    });
}

/// End of a swap pass: print the cumulative counts.
pub(super) fn report() {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.0 = None;
        let stats = &state.1;
        eprintln!(
            "SWAP_SESSION_VERIFY bases={} trials={} cost_fallback={} topology_changed={} terms={} moved={} changed={} direct={} bounds={} changed_not_direct={} missed={} family={} family_bounds={} family_missed={}",
            stats.bases,
            stats.trials,
            stats.cost_fallback,
            stats.topology_changed,
            stats.terms,
            stats.moved,
            stats.changed,
            stats.direct,
            stats.bounds,
            stats.changed_not_direct,
            stats.missed,
            stats.family,
            stats.family_bounds,
            stats.family_missed
        );
    });
}
