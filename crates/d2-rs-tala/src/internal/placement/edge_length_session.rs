// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Incremental whole-graph edge length for swap and equidistance trials.
//!
//! As in Go's EdgeLengthSession, a base holds the ordered terms and the
//! dependencies of their geometry reads. A trial recomputes dirty components
//! and folds all terms in graph order to preserve the scorer's rounding.

use super::scoring::{SymmetryObstructionBounds, SymmetryWorkspace};
use super::scoring_view::GlobalLengthKeyView;
use super::{
    ArenaGraph, ClusterArrangement, EdgeId, NodeId, Orientation, ShapeKind, TopologyVessel,
};
use d2_rs_core::{Point, Size};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::thread::LocalKey;

#[cfg(feature = "diagnostic-traces")]
pub(super) fn enabled() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_SWAP_SESSION")
}

/// Owned by one refinement pass. Its callers only change geometry between
/// the base and a trial, or roll that geometry back. Each accepted trial
/// leaves the next base call to capture the new geometry and dependencies.
#[derive(Default)]
pub(super) struct EdgeLengthSession {
    base: Option<Box<Base>>,
    key: GlobalLengthKeyView,
    trial: TrialPlan,
    symmetry_trial: Vec<Option<f64>>,
}

impl EdgeLengthSession {
    pub(super) fn for_graph(graph: &ArenaGraph, node_count: usize) -> Option<Box<Self>> {
        // The dependency index also saves repeated serial scores. Its
        // lifetime is the refinement pass, independent of scorer fanout.
        (!cfg!(target_arch = "wasm32")
            && node_count > 10
            && graph.cost_cache.edge_length_cache_enabled()
            && ![
                "TALA_TRACE_DISABLE_EDGE_CACHE",
                "TALA_TRACE_EDGE_LENGTH_CACHE",
                "TALA_TRACE_EDGE_LENGTH_CACHE_ORDER",
                "TALA_TRACE_EDGE_LENGTH_TERMS",
                "TALA_TRACE_EDGE_LENGTH_TOTAL_BITS",
                "TALA_TRACE_EDGE_CROSSINGS",
                "TALA_TRACE_EQ_SCORE",
                "TALA_TRACE_SIZED_DETAIL",
                "TALA_TRACE_SIZED_DETAIL_POSITION",
                "TALA_TRACE_SYMMETRY_NODE",
                "TALA_TRACE_SYMMETRY_PAIR",
                "D2RS_DISABLE_INCREMENTAL_EDGE_LENGTH",
            ]
            .into_iter()
            .any(crate::internal::trace_env_enabled))
        .then(Self::allocate)
    }

    #[inline(never)]
    fn allocate() -> Box<Self> {
        Box::default()
    }

    #[inline(never)]
    pub(super) fn score(&mut self, graph: &ArenaGraph, rebase: bool) -> Option<f64> {
        if graph.raw_turn_cost() == 0.0 || graph.raw_crossing_cost() == 0.0 {
            self.base = None;
            return None;
        }
        let state = self.key.key(graph)?;
        let cached = graph.cost_cache.lookup_edge_length(state);
        if !rebase && cached.is_some() {
            #[cfg(feature = "diagnostic-traces")]
            crate::internal::call_counts::count!(GlobalSessionCacheHit);
            return cached;
        }

        let base = self
            .base
            .as_ref()
            .filter(|base| base.matches_scoring_state(graph));
        let computed = if rebase {
            if let Some(base) = base.filter(|base| {
                base.geometry_unchanged(graph, Some(&self.key), &mut self.trial.near_scratch)
            }) {
                #[cfg(feature = "diagnostic-traces")]
                crate::internal::call_counts::count!(GlobalSessionBaseReuse);
                base.score
            } else {
                let topology = base.map_or_else(
                    || Arc::new(LengthTopology::new(graph, &graph.graph_node_order_cow())),
                    |base| Arc::clone(&base.topology),
                );
                // Rebuild the geometry in the previous base's storage,
                // as Go does with its tracked geometry slice.
                let captured_geometry = self
                    .base
                    .take()
                    .map_or_else(BaseGeometry::default, |base| base.captured_geometry);
                let base = Base::capture(graph, topology, captured_geometry);
                let total = base.score;
                self.base = Some(Box::new(base));
                #[cfg(feature = "diagnostic-traces")]
                crate::internal::call_counts::count!(GlobalSessionBuild);
                total
            }
        } else {
            let base = base?;
            base.plan_trial(graph, Some(&self.key), &mut self.trial);
            let symmetry = base.units.as_ref().expect("scoring session symmetry units");
            self.symmetry_trial.clear();
            self.symmetry_trial.extend(
                symmetry
                    .values
                    .iter()
                    .zip(&self.trial.dirty_units)
                    .map(|(value, &dirty)| {
                        value.as_ref().filter(|_| !dirty).map(|unit| unit.value)
                    }),
            );
            let (sum, memo) = with_symmetry_evaluation(
                SymmetryEvaluation::Trial(std::mem::take(&mut self.symmetry_trial)),
                || {
                    graph.with_session_symmetry_workspace(|workspace| {
                        self.trial
                            .evaluate(graph, base, |node| {
                                self.trial.symmetry(
                                    graph,
                                    symmetry_unit(node, true),
                                    symmetry,
                                    workspace,
                                )
                            })
                            .fold(0.0, |sum, (_, _, term)| sum + term)
                    })
                },
            );
            let SymmetryEvaluation::Trial(memo) = memo else {
                unreachable!()
            };
            self.symmetry_trial = memo;
            #[cfg(feature = "diagnostic-traces")]
            crate::internal::call_counts::count!(GlobalSessionTrial);
            graph.swap_session_add_crossings(sum)
        };
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_INCREMENTAL_EDGE_LENGTH") {
            let old = cached
                .unwrap_or_else(|| graph.global_sized_edge_length_after_tree_restoration(true));
            assert_eq!(
                computed.to_bits(),
                old.to_bits(),
                "incremental whole-graph score (base: {rebase})"
            );
            crate::internal::call_counts::count!(GlobalSessionVerified);
        }
        if cached.is_none() {
            graph.cost_cache.store_edge_length(state, computed);
        }
        Some(cached.unwrap_or(computed))
    }
}

struct Base {
    nodes: Vec<NodeId>,
    scores: Vec<TermScore>,
    #[cfg(feature = "diagnostic-traces")]
    terms: Vec<Term>,
    #[cfg(feature = "diagnostic-traces")]
    geometry: Vec<Geometry>,
    edges: Vec<EdgeId>,
    arrangements: Vec<ClusterArrangement>,
    captured_geometry: BaseGeometry,
    score: f64,
    costs: [u64; 3],
    cell_size: u64,
    materialized_containers: bool,
    always_dirty: Vec<Dirty>,
    topology: Arc<LengthTopology>,
    length_by_slot: DependencyIndex,
    retained_terms: Vec<usize>,
    abductions_generation: u64,
    routes: ScanIndex,
    #[cfg(feature = "diagnostic-traces")]
    symmetry_by_slot: DependencyIndex,
    #[cfg(feature = "diagnostic-traces")]
    symmetry_scans: ScanIndex,
    units: Option<SymmetryUnits>,
}

#[derive(Default)]
struct BaseGeometry {
    slots: Vec<SlotGeometry>,
    near_boxes: Vec<Vec<NearBox>>,
}

pub(super) struct Term {
    pub(super) length: f64,
    pub(super) symmetry: f64,
    pub(super) value: f64,
    pub(super) routes: RouteReads,
    #[cfg(feature = "diagnostic-traces")]
    pub(super) reads: SymmetryReads,
}

struct TermScore {
    length: f64,
    symmetry: f64,
    value: f64,
}

impl Term {
    fn score(&self) -> TermScore {
        TermScore {
            length: self.length,
            symmetry: self.symmetry,
            value: self.value,
        }
    }
}

#[cfg(feature = "diagnostic-traces")]
#[derive(Default)]
struct Stats {
    bases: u64,
    bases_reused: u64,
    route_prefixes: usize,
    route_memberships: usize,
    route_reached: usize,
    retained_terms: usize,
    retained_indexed: usize,
    retained_reused: u64,
    trials: u64,
    cost_fallback: u64,
    topology_changed: u64,
    terms: u64,
    moved: u64,
    changed: u64,
    direct: u64,
    bounds: u64,
    changed_not_direct: u64,
    near_dirty: u64,
    symmetry_neighbor_dirty: u64,
    symmetry_obstruction_dirty: u64,
    missed: u64,
    family: u64,
    family_bounds: u64,
    family_missed: u64,
    predicted_trials: u64,
    predicted_terms: u64,
    length_reused: u64,
    symmetry_reused: u64,
    terms_reused: u64,
    length_missed: u64,
    symmetry_missed: u64,
    prediction_missed: u64,
}

thread_local! {
    #[cfg(feature = "diagnostic-traces")]
    static STATE: RefCell<(Option<Base>, Stats)> = RefCell::new((None, Stats::default()));
    static SYMMETRY_READS: RefCell<Option<SymmetryReads>> = const { RefCell::new(None) };
    static ROUTE_READS: RefCell<Option<RouteReads>> = const { RefCell::new(None) };
    static SYMMETRY_EVALUATION: RefCell<Option<SymmetryEvaluation>> = const { RefCell::new(None) };
}

struct SymmetryUnit {
    value: f64,
    reads: SymmetryReads,
}

struct SymmetryUnits {
    values: Vec<Option<SymmetryUnit>>,
    reverse: DependencyIndex,
    by_slot: DependencyIndex,
    always_dirty: Vec<usize>,
    scans: ScanIndex,
}

enum SymmetryEvaluation {
    Build(Vec<Option<SymmetryUnit>>),
    Trial(Vec<Option<f64>>),
}

fn with_symmetry_evaluation<T>(
    evaluation: SymmetryEvaluation,
    score: impl FnOnce() -> T,
) -> (T, SymmetryEvaluation) {
    struct ResetSymmetryEvaluation;
    impl Drop for ResetSymmetryEvaluation {
        fn drop(&mut self) {
            SYMMETRY_EVALUATION.with(|state| state.borrow_mut().take());
            SYMMETRY_READS.with(|reads| reads.borrow_mut().take());
        }
    }
    SYMMETRY_EVALUATION.with(|state| assert!(state.replace(Some(evaluation)).is_none()));
    let _reset = ResetSymmetryEvaluation;
    let score = score();
    let evaluation = SYMMETRY_EVALUATION.with(|state| state.borrow_mut().take().unwrap());
    (score, evaluation)
}

fn symmetry_unit(node: NodeId, check_neighbors: bool) -> usize {
    2 * node.0 as usize + usize::from(check_neighbors)
}

/// Go indexes each live node's symmetry separately for the two values of
/// checkNeighbors. Projected originals still execute inside their caller's
/// current unit, since they do not have an independently tracked live slot.
pub(super) fn score_symmetry_unit(
    node: NodeId,
    check_neighbors: bool,
    evaluate: impl FnOnce() -> Result<f64, super::limits::Error>,
) -> Result<f64, super::limits::Error> {
    let unit = symmetry_unit(node, check_neighbors);
    let (active, building, cached) =
        SYMMETRY_EVALUATION.with(|state| match state.borrow().as_ref() {
            Some(SymmetryEvaluation::Build(values)) => {
                (true, true, values[unit].as_ref().map(|entry| entry.value))
            }
            Some(SymmetryEvaluation::Trial(values)) => (true, false, values[unit]),
            None => (false, false, None),
        });
    let parent = if building {
        SYMMETRY_READS.with(|reads| {
            let mut reads = reads.borrow_mut();
            if let Some(parent) = reads.as_mut() {
                parent.units.push(unit);
            }
            cached
                .is_none()
                .then(|| reads.replace(SymmetryReads::default()))
        })
    } else {
        None
    };
    if let Some(value) = cached {
        return Ok(value);
    }
    let result = evaluate();
    if let Some(parent) = parent {
        let reads = SYMMETRY_READS.with(|reads| reads.replace(parent).unwrap());
        if let Ok(value) = result {
            SYMMETRY_EVALUATION.with(|state| {
                if let Some(SymmetryEvaluation::Build(values)) = state.borrow_mut().as_mut() {
                    values[unit] = Some(SymmetryUnit { value, reads });
                }
            });
        }
    } else if active && let Ok(value) = result {
        SYMMETRY_EVALUATION.with(|state| {
            if let Some(SymmetryEvaluation::Trial(values)) = state.borrow_mut().as_mut() {
                values[unit] = Some(value);
            }
        });
    }
    result
}

type BoxBits = Option<[u64; 4]>;

fn box_bits(position: Option<Point>, size: Size) -> BoxBits {
    position.map(|point| {
        [
            point.x.to_bits(),
            point.y.to_bits(),
            size.width.to_bits(),
            size.height.to_bits(),
        ]
    })
}

#[derive(Default)]
pub(super) struct SymmetryReads {
    #[cfg(feature = "diagnostic-traces")]
    neighbors: Vec<(i64, BoxBits)>,
    #[cfg(feature = "diagnostic-traces")]
    obstructions: Vec<(i64, BoxBits)>,
    owners: Vec<NodeId>,
    units: Vec<usize>,
    scans: Vec<(Option<NodeId>, SymmetryObstructionBounds)>,
    unresolved: bool,
}

pub(super) enum SymmetryRead {
    Neighbor(Option<NodeId>),
    #[cfg(feature = "diagnostic-traces")]
    Obstruction,
}

#[derive(Default)]
pub(super) struct RouteReads {
    scans: Vec<RouteScan>,
    scopes: Vec<(Option<NodeId>, usize)>,
    length_slots: Vec<NodeId>,
    retained: bool,
    unresolved: bool,
}

struct RouteScan {
    bounds: SymmetryObstructionBounds,
    scope_start: usize,
}

/// A term inherits the inputs of every symmetry call it makes recursively.
/// Capture those inputs for the serial verifier, on its scoring thread.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn capture_symmetry_reads<T>(score: impl FnOnce() -> T) -> (T, SymmetryReads) {
    capture_reads(&SYMMETRY_READS, score)
}

pub(super) fn capture_route_reads<T>(score: impl FnOnce() -> T) -> (T, RouteReads) {
    capture_reads(&ROUTE_READS, score)
}

fn capture_reads<T, Reads: Default + 'static>(
    storage: &'static LocalKey<RefCell<Option<Reads>>>,
    score: impl FnOnce() -> T,
) -> (T, Reads) {
    struct Capture<Reads: 'static>(&'static LocalKey<RefCell<Option<Reads>>>);
    impl<Reads> Drop for Capture<Reads> {
        fn drop(&mut self) {
            self.0.with(|reads| reads.borrow_mut().take());
        }
    }

    storage.with(|reads| {
        let mut reads = reads.borrow_mut();
        assert!(reads.is_none(), "nested swap dependency capture");
        *reads = Some(Reads::default());
    });
    let _capture = Capture(storage);
    let score = score();
    let reads = storage.with(|reads| reads.borrow_mut().take().unwrap());
    (score, reads)
}

pub(super) fn record_route_scan(bounds: SymmetryObstructionBounds) {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.scans.push(RouteScan {
                bounds,
                scope_start: reads.scopes.len(),
            });
        }
    });
}

pub(super) fn record_route_scope(scope: Option<NodeId>, len: usize) {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.scopes.push((scope, len));
        }
    });
}

pub(super) fn limit_route_scan(set_index: usize, reached: usize) {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            let index = reads.scans.last().unwrap().scope_start + set_index;
            reads.scopes.truncate(index + 1);
            reads.scopes[index].1 = reached;
        }
    });
}

pub(super) fn record_unresolved_length_read() {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.unresolved = true;
        }
    });
}

/// Record the slots of a resolved retained endpoint for the current term.
/// The resolver is called only during a base dependency capture.
pub(super) fn record_retained_length_read(resolve: impl FnOnce() -> Option<[NodeId; 2]>) {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.retained = true;
            match resolve() {
                Some(slots) => reads.length_slots.extend(slots),
                None => reads.unresolved = true,
            }
        }
    });
}

/// Cluster arrangement inspects the other connections to the same vessel.
pub(super) fn record_length_slot(slot: NodeId) {
    ROUTE_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.length_slots.push(slot);
        }
    });
}

/// Linked scans read the sibling list for the same scope on both sides of
/// the swap. External list entries have no stable slot in this arena.
pub(super) fn record_symmetry_scan(
    scope: Option<NodeId>,
    bounds: SymmetryObstructionBounds,
    external: bool,
) {
    SYMMETRY_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            reads.unresolved |= external;
            if !external {
                reads.scans.push((scope, bounds));
            }
        }
    });
}

pub(super) fn record_symmetry_box(
    read: SymmetryRead,
    identity: i64,
    position: Option<Point>,
    size: Size,
) {
    SYMMETRY_READS.with(|reads| {
        if let Some(reads) = reads.borrow_mut().as_mut() {
            match read {
                SymmetryRead::Neighbor(owner) => {
                    reads.owners.extend(owner);
                    reads.unresolved |= owner.is_none();
                }
                #[cfg(feature = "diagnostic-traces")]
                SymmetryRead::Obstruction => {}
            }
            #[cfg(feature = "diagnostic-traces")]
            {
                let boxes = match read {
                    SymmetryRead::Neighbor(_) => &mut reads.neighbors,
                    SymmetryRead::Obstruction => &mut reads.obstructions,
                };
                boxes.push((identity, box_bits(position, size)));
            }
            #[cfg(not(feature = "diagnostic-traces"))]
            let _ = (identity, position, size);
        }
    });
}

#[derive(Clone, Copy)]
struct SlotGeometry {
    active: (Option<Point>, Size),
    bound_position: Option<Point>,
    raw: (Option<Point>, Size),
    herd: Option<(Orientation, u64)>,
}

impl SlotGeometry {
    fn capture(graph: &ArenaGraph, node: NodeId, key: Option<&GlobalLengthKeyView>) -> Self {
        let record = &graph.nodes[node.0 as usize];
        let cached = key.and_then(|key| key.active_box(node));
        let positions_are_bound = key.is_some_and(GlobalLengthKeyView::positions_are_bound);
        let bound_position = match cached {
            Some((position, _)) if positions_are_bound => Some(position),
            _ => graph.position(node),
        };
        let active = match cached {
            Some((position, size)) => (Some(position), size),
            None if positions_are_bound => (bound_position, record.rect.size),
            None => (
                graph.active_node_position(node),
                graph.active_node_size(node),
            ),
        };
        let result = Self {
            active,
            bound_position,
            raw: (record.position, record.rect.size),
            herd: graph
                .herd_assignment_snapshot(node)
                .map(|herd| (herd.orientation, herd.value.to_bits())),
        };
        #[cfg(feature = "diagnostic-traces")]
        if key.is_some_and(GlobalLengthKeyView::verify_geometry) {
            assert!(
                result.same_bits(&Self::capture(graph, node, None)),
                "whole-graph scoring view geometry for {node:?}"
            );
            crate::internal::call_counts::count!(ScoringViewGlobalGeometryVerified);
        }
        result
    }

    fn same_bits(&self, other: &Self) -> bool {
        let point_bits = |position: Option<Point>| position.map(|p| (p.x.to_bits(), p.y.to_bits()));
        let size_bits = |size: Size| (size.width.to_bits(), size.height.to_bits());
        point_bits(self.active.0) == point_bits(other.active.0)
            && size_bits(self.active.1) == size_bits(other.active.1)
            && point_bits(self.bound_position) == point_bits(other.bound_position)
            && point_bits(self.raw.0) == point_bits(other.raw.0)
            && size_bits(self.raw.1) == size_bits(other.raw.1)
            && self.herd == other.herd
    }

    fn intersects(&self, bounds: SymmetryObstructionBounds) -> bool {
        // The projected symmetry scan can pair a sibling's bound position
        // with its active vessel size.
        [
            self.active,
            (self.bound_position, self.raw.1),
            self.raw,
            (self.bound_position, self.active.1),
        ]
        .into_iter()
        .any(|(position, size)| position.is_some() && !bounds.excludes(position, size))
    }
}

#[cfg(feature = "diagnostic-traces")]
type Geometry = (Option<Point>, Size, Option<(Orientation, u64)>);

#[cfg(feature = "diagnostic-traces")]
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

#[derive(PartialEq, Eq)]
struct NearBox {
    key: NodeId,
    geometry: BoxBits,
}

impl NearBox {
    fn new(key: NodeId, position: Option<Point>, size: Size) -> Self {
        Self {
            key,
            geometry: box_bits(position, size),
        }
    }
}

/// Follow the Near reads of the global sized scorer. A canonical key may
/// name a retained member outside Graph.Nodes. Only an allocated cluster
/// vessel key uses its active carrier box.
fn collect_near_boxes(graph: &ArenaGraph, node: NodeId, boxes: &mut Vec<NearBox>) {
    let vessel = graph
        .active_cluster_index(node)
        .filter(|&index| graph.clusters[index].members.first() == Some(&node))
        .and_then(|index| graph.topology_vessel_node(TopologyVessel::Cluster(index)))
        .or_else(|| {
            graph
                .active_sequence_index(node)
                .filter(|&index| graph.sequences[index].members.first() == Some(&node))
                .and_then(|index| graph.topology_vessel_node(TopologyVessel::Sequence(index)))
        });
    if let Some(owner) = vessel.or_else(|| graph.topology_node_owner(node).map(|_| node)) {
        let map = graph
            .owner_node_near_map_ref(owner)
            .expect("resolved Nears owner");
        boxes.reserve(map.len());
        map.try_for_each_key(true, |_, key| {
            if let Some(key) = key {
                let carrier = graph
                    .active_cluster_index(key)
                    .filter(|&index| {
                        graph.topology_vessel_node(TopologyVessel::Cluster(index)) == Some(key)
                    })
                    .map(|index| graph.clusters[index].members[0]);
                boxes.push(match carrier {
                    Some(carrier) => NearBox::new(
                        key,
                        graph.active_node_position(carrier),
                        graph.active_node_size(carrier),
                    ),
                    None => NearBox::new(
                        key,
                        graph.position(key),
                        graph.nodes[key.0 as usize].rect.size,
                    ),
                });
            }
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
    } else {
        let members = graph.active_aggregate_leaf_members(node);
        let entries = std::iter::once(node)
            .chain(members.into_iter().flatten())
            .flat_map(|member| graph.nodes[member.0 as usize].nears.keys())
            .map(|near| graph.active_aggregate_owner(near))
            .filter(|&near| near != node)
            .map(|key| {
                NearBox::new(
                    key,
                    graph
                        .position(key)
                        .and_then(|_| graph.active_node_position(key)),
                    graph.active_node_size(key),
                )
            });
        boxes.extend(entries);
    }
    boxes.sort_unstable_by_key(|entry| entry.key);
    boxes.dedup();
}

#[cfg(feature = "diagnostic-traces")]
fn near_boxes(graph: &ArenaGraph, node: NodeId) -> Vec<NearBox> {
    let mut boxes = Vec::new();
    collect_near_boxes(graph, node, &mut boxes);
    boxes
}

// Go reuses the Near slice when walking the session's dependencies. Keep the
// allocation after each comparison and rebuild the geometry on every read.
fn same_near_boxes(
    graph: &ArenaGraph,
    node: NodeId,
    before: &[NearBox],
    scratch: &mut Vec<NearBox>,
) -> bool {
    collect_near_boxes(graph, node, scratch);
    let same = scratch.as_slice() == before;
    scratch.clear();
    same
}

#[cfg(feature = "diagnostic-traces")]
fn terms_checked(graph: &ArenaGraph, score: f64, base: bool) -> (Vec<NodeId>, Vec<Term>) {
    let (nodes, terms, total) = graph.global_sized_edge_length_session_terms(true, base);
    let what = if base { "base" } else { "trial" };
    assert!(
        total.to_bits() == score.to_bits(),
        "swap session verify: {what} total 0x{:016x} differs from the score 0x{:016x}",
        total.to_bits(),
        score.to_bits()
    );
    (nodes, terms)
}

/// The swap pass measured its base state (`current_global`).
#[cfg(feature = "diagnostic-traces")]
pub(super) fn base(graph: &ArenaGraph, score: f64) {
    let reusable = STATE.with(|state| {
        let mut state = state.borrow_mut();
        let (base, stats) = &mut *state;
        stats.bases += 1;
        let mut near_scratch = Vec::new();
        let reusable = base.as_ref().is_some_and(|base| {
            base.matches_scoring_state(graph)
                && base.score.to_bits() == score.to_bits()
                && base.geometry_unchanged(graph, None, &mut near_scratch)
        });
        stats.bases_reused += u64::from(reusable);
        reusable
    });
    if reusable {
        return;
    }
    let (nodes, terms) = terms_checked(graph, score, true);
    let topology = Arc::new(LengthTopology::new(graph, &nodes));
    let base = Base::new(
        graph,
        nodes,
        terms,
        score,
        topology,
        None,
        BaseGeometry::default(),
    );
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.1.route_prefixes += base
            .routes
            .scans_by_scope
            .iter()
            .map(Vec::len)
            .sum::<usize>();
        state.1.route_memberships += base.routes.members_by_slot.items.len();
        state.1.route_reached += base
            .routes
            .scans_by_scope
            .iter()
            .flatten()
            .map(|scan| scan.reached)
            .sum::<usize>();
        state.1.retained_terms += base
            .terms
            .iter()
            .filter(|term| term.routes.retained)
            .count();
        state.1.retained_indexed += base.retained_terms.len();
        state.0 = Some(base);
    });
}

/// An accepted transaction publishes a new base. Rejected trials restore the
/// same topology, so their next base can keep the term and scan index.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn invalidate_base() {
    STATE.with(|state| state.borrow_mut().0 = None);
}

impl Base {
    fn capture(
        graph: &ArenaGraph,
        topology: Arc<LengthTopology>,
        captured_geometry: BaseGeometry,
    ) -> Self {
        let nodes = graph.graph_node_order_cow().into_owned();
        let lengths = graph.swap_session_capture_lengths(&nodes);
        let (terms, evaluation) = with_symmetry_evaluation(
            SymmetryEvaluation::Build((0..2 * graph.nodes.len()).map(|_| None).collect()),
            || {
                graph.with_session_symmetry_workspace(|workspace| {
                    nodes
                        .iter()
                        .copied()
                        .zip(lengths)
                        .map(|(node, (length, routes))| {
                            let symmetry = graph.sized_symmetry_in_session(node, true, workspace);
                            Term {
                                length,
                                symmetry,
                                routes,
                                #[cfg(feature = "diagnostic-traces")]
                                reads: SymmetryReads::default(),
                                value: graph.swap_session_term_value(node, length, symmetry),
                            }
                        })
                        .collect::<Vec<_>>()
                })
            },
        );
        let SymmetryEvaluation::Build(values) = evaluation else {
            unreachable!()
        };
        let units = SymmetryUnits::new(graph, values);
        let total = terms.iter().fold(0.0, |sum, term| sum + term.value);
        Self::new(
            graph,
            nodes,
            terms,
            graph.swap_session_add_crossings(total),
            topology,
            Some(units),
            captured_geometry,
        )
    }

    fn new(
        graph: &ArenaGraph,
        nodes: Vec<NodeId>,
        terms: Vec<Term>,
        score: f64,
        topology: Arc<LengthTopology>,
        units: Option<SymmetryUnits>,
        mut captured_geometry: BaseGeometry,
    ) -> Self {
        #[cfg(feature = "diagnostic-traces")]
        let geometry = geometry(graph, &nodes);
        captured_geometry
            .near_boxes
            .resize_with(nodes.len(), Vec::new);
        for (&node, boxes) in nodes.iter().zip(&mut captured_geometry.near_boxes) {
            boxes.clear();
            collect_near_boxes(graph, node, boxes);
        }
        let mut always_dirty = vec![Dirty::default(); nodes.len()];
        let mut length_by_slot = DependencyPairs::new(graph.nodes.len());
        let mut retained_terms = Vec::new();
        let mut scans_by_scope = BTreeMap::<_, Vec<_>>::new();
        for (index, term) in terms.iter().enumerate() {
            if term.routes.unresolved || topology.untracked[index] {
                always_dirty[index].length = true;
                continue;
            }
            if term.routes.retained {
                retained_terms.push(index);
            }
            for &slot in &term.routes.length_slots {
                if !length_by_slot.record(slot.0 as usize, index) {
                    always_dirty[index].length = true;
                }
            }
            let scans = &term.routes.scans;
            let scopes = &term.routes.scopes;
            for (index_in_term, scan) in scans.iter().enumerate() {
                let end = scans
                    .get(index_in_term + 1)
                    .map_or(scopes.len(), |next| next.scope_start);
                for &(scope, reached) in &scopes[scan.scope_start..end] {
                    if reached == 0 {
                        continue;
                    }
                    scans_by_scope
                        .entry(scope)
                        .or_default()
                        .push(ScanDependency {
                            term: index,
                            reached,
                            bounds: scan.bounds,
                        });
                }
            }
        }
        let routes = ScanIndex::new(graph.nodes.len(), scans_by_scope, |scope| {
            graph.obstruction_container_node_order_with_materialized(scope, true)
        });
        #[cfg(feature = "diagnostic-traces")]
        let (symmetry_by_slot, symmetry_scans) = {
            let symmetry_slots = if units.is_none() {
                graph.nodes.len()
            } else {
                0
            };
            let mut symmetry_by_slot = DependencyPairs::new(symmetry_slots);
            let mut symmetry_by_scope = BTreeMap::<_, Vec<_>>::new();
            if units.is_none() {
                for (index, term) in terms.iter().enumerate() {
                    always_dirty[index].symmetry = term.reads.unresolved;
                    for &owner in &term.reads.owners {
                        if !symmetry_by_slot.record(owner.0 as usize, index) {
                            always_dirty[index].symmetry = true;
                        }
                    }
                    for &(scope, bounds) in &term.reads.scans {
                        symmetry_by_scope
                            .entry(scope)
                            .or_default()
                            .push(ScanDependency {
                                term: index,
                                reached: 0,
                                bounds,
                            });
                    }
                }
            }
            let scans = ScanIndex::new(symmetry_slots, symmetry_by_scope, |scope| {
                graph.container_node_order(scope)
            });
            (symmetry_by_slot.finish(), scans)
        };
        // Trials read only the numeric terms. The indexes now own the captured
        // dependencies, so release builds can drop the recording buffers.
        #[cfg(not(feature = "diagnostic-traces"))]
        let scores = terms.into_iter().map(|term| term.score()).collect();
        #[cfg(feature = "diagnostic-traces")]
        let scores = terms.iter().map(Term::score).collect();
        Self {
            nodes,
            scores,
            #[cfg(feature = "diagnostic-traces")]
            terms: if units.is_none() { terms } else { Vec::new() },
            #[cfg(feature = "diagnostic-traces")]
            geometry,
            edges: graph.edge_order.read(),
            arrangements: graph
                .clusters
                .iter()
                .map(|cluster| cluster.arrangement)
                .collect(),
            captured_geometry: {
                captured_geometry.slots.clear();
                captured_geometry.slots.extend(
                    (0..graph.nodes.len())
                        .map(|index| SlotGeometry::capture(graph, NodeId(index as u32), None)),
                );
                captured_geometry
            },
            score,
            costs: cost_bits(graph),
            cell_size: graph.cell_size.to_bits(),
            materialized_containers: graph.materialized_ordinary_container_scoring(),
            always_dirty,
            topology,
            length_by_slot: length_by_slot.finish(),
            retained_terms,
            abductions_generation: graph.sized_edge_abductions.generation(),
            routes,
            #[cfg(feature = "diagnostic-traces")]
            symmetry_by_slot,
            #[cfg(feature = "diagnostic-traces")]
            symmetry_scans,
            units,
        }
    }

    fn geometry_unchanged(
        &self,
        graph: &ArenaGraph,
        key: Option<&GlobalLengthKeyView>,
        near_scratch: &mut Vec<NearBox>,
    ) -> bool {
        ((self.retained_terms.is_empty()
            && self
                .units
                .as_ref()
                .is_none_or(|units| units.always_dirty.is_empty()))
            || self.abductions_generation == graph.sized_edge_abductions.generation())
            && self
                .captured_geometry
                .slots
                .iter()
                .enumerate()
                .all(|(index, before)| {
                    before.same_bits(&SlotGeometry::capture(graph, NodeId(index as u32), key))
                })
            && self
                .nodes
                .iter()
                .zip(&self.captured_geometry.near_boxes)
                .all(|(&node, before)| {
                    before.is_empty() || same_near_boxes(graph, node, before, near_scratch)
                })
    }

    fn matches_scoring_state(&self, graph: &ArenaGraph) -> bool {
        graph.graph_node_order_cow().as_ref() == self.nodes
            && graph.nodes.len() == self.captured_geometry.slots.len()
            && graph
                .edge_order
                .with_header(|edges| edges.iter_slots().eq(self.edges.iter().copied().map(Some)))
            && graph
                .clusters
                .iter()
                .map(|cluster| cluster.arrangement)
                .eq(self.arrangements.iter().copied())
            && graph.raw_turn_cost() != 0.0
            && graph.raw_crossing_cost() != 0.0
            && cost_bits(graph) == self.costs
            && graph.cell_size.to_bits() == self.cell_size
            && graph.materialized_ordinary_container_scoring() == self.materialized_containers
    }
}

impl SymmetryUnits {
    fn new(graph: &ArenaGraph, values: Vec<Option<SymmetryUnit>>) -> Self {
        let mut reverse = DependencyPairs::new(values.len());
        let mut by_slot = DependencyPairs::new(graph.nodes.len());
        let mut scans = BTreeMap::<_, Vec<_>>::new();
        let mut always_dirty = Vec::new();
        for (unit, entry) in values.iter().enumerate() {
            let Some(entry) = entry else { continue };
            let mut untracked = entry.reads.unresolved;
            for &child in &entry.reads.units {
                assert!(reverse.record(child, unit), "tracked symmetry unit");
            }
            for &owner in &entry.reads.owners {
                if !by_slot.record(owner.0 as usize, unit) {
                    untracked = true;
                }
            }
            if untracked {
                always_dirty.push(unit);
            }
            for &(scope, bounds) in &entry.reads.scans {
                scans.entry(scope).or_default().push(ScanDependency {
                    term: unit,
                    reached: 0,
                    bounds,
                });
            }
        }
        let scans = ScanIndex::new(graph.nodes.len(), scans, |scope| {
            graph.container_node_order(scope)
        });
        Self {
            values,
            reverse: reverse.finish(),
            by_slot: by_slot.finish(),
            always_dirty,
            scans,
        }
    }
}

struct ScanDependency {
    term: usize,
    reached: usize,
    bounds: SymmetryObstructionBounds,
}

#[derive(Clone, Copy, Default)]
struct ScanMembership {
    scope: usize,
    position: usize,
}

/// Share each ordered child list across its route scans. A scan can stop
/// early, so only positions inside its recorded prefix can invalidate it.
struct ScanIndex {
    members_by_slot: DependencyIndex<ScanMembership>,
    scans_by_scope: Vec<Vec<ScanDependency>>,
}

impl ScanIndex {
    fn new(
        slots: usize,
        scans_by_scope: BTreeMap<Option<NodeId>, Vec<ScanDependency>>,
        children: impl Fn(Option<NodeId>) -> Vec<NodeId>,
    ) -> Self {
        let mut scans = Vec::with_capacity(scans_by_scope.len());
        let mut memberships = Vec::new();
        for (scope, mut scope_scans) in scans_by_scope {
            let children = children(scope);
            for scan in &mut scope_scans {
                if scan.reached == 0 {
                    scan.reached = children.len();
                }
            }
            let max_reached = scope_scans.iter().map(|scan| scan.reached).max().unwrap();
            for (position, &node) in children[..max_reached].iter().enumerate() {
                memberships.push((
                    node.0 as usize,
                    ScanMembership {
                        scope: scans.len(),
                        position,
                    },
                ));
            }
            scans.push(scope_scans);
        }
        Self {
            members_by_slot: DependencyIndex::from_pairs(vec![0; slots + 1], memberships),
            scans_by_scope: scans,
        }
    }
}

struct LengthTopology {
    by_slot: DependencyIndex,
    untracked: Vec<bool>,
}

impl LengthTopology {
    fn new(graph: &ArenaGraph, nodes: &[NodeId]) -> Self {
        let mut by_slot = DependencyPairs::new(graph.nodes.len());
        let mut untracked = Vec::with_capacity(nodes.len());
        let mut scratch = Vec::new();
        for (term, &node) in nodes.iter().enumerate() {
            let tracked = length_dependencies(graph, node, &mut scratch).is_some();
            untracked.push(!tracked);
            if tracked {
                for &slot in &scratch {
                    by_slot.record(slot.0 as usize, term);
                }
            }
        }
        Self {
            by_slot: by_slot.finish(),
            untracked,
        }
    }
}

/// Like Go's sessionCSR, the reverse index stores each key's dependents
/// contiguously in the order they were recorded.
struct DependencyIndex<T = usize> {
    offsets: Vec<usize>,
    items: Vec<T>,
}

impl<T> DependencyIndex<T> {
    fn for_key(&self, key: usize) -> &[T] {
        &self.items[self.offsets[key]..self.offsets[key + 1]]
    }
}

impl<T: Copy + Default> DependencyIndex<T> {
    /// The last offset is reserved for the end of the final row.
    fn from_pairs(mut offsets: Vec<usize>, pairs: Vec<(usize, T)>) -> Self {
        for &(key, _) in &pairs {
            offsets[key] += 1;
        }
        let mut end = 0;
        for offset in &mut offsets {
            end += *offset;
            *offset = end;
        }
        // Filling backwards turns the cumulative ends into start offsets
        // without changing the order of items within a row.
        let mut items = vec![T::default(); pairs.len()];
        for (key, item) in pairs.into_iter().rev() {
            offsets[key] -= 1;
            items[offsets[key]] = item;
        }
        Self { offsets, items }
    }
}

struct DependencyPairs {
    pairs: Vec<(usize, usize)>,
    last_dependent: Vec<usize>,
}

impl DependencyPairs {
    fn new(keys: usize) -> Self {
        let mut last_dependent = Vec::with_capacity(keys + 1);
        last_dependent.resize(keys, usize::MAX);
        Self {
            pairs: Vec::new(),
            last_dependent,
        }
    }

    /// The caller records all keys for one dependent before moving to the next.
    fn record(&mut self, key: usize, dependent: usize) -> bool {
        let Some(last) = self.last_dependent.get_mut(key) else {
            return false;
        };
        if *last != dependent {
            self.pairs.push((key, dependent));
            *last = dependent;
        }
        true
    }

    fn finish(self) -> DependencyIndex {
        let Self {
            pairs,
            last_dependent: mut offsets,
        } = self;
        // Reuse the deduplication slots for the row offsets.
        offsets.fill(0);
        offsets.push(0);
        DependencyIndex::from_pairs(offsets, pairs)
    }
}

/// Go's revNel includes the scoring node, incident endpoints, Nears, and
/// CommonUncleSiblings. The Near keys are checked with their own box resolver.
/// Aggregate receivers and table terms can read geometry through their
/// canonical owners and far table neighbors, respectively.
fn length_dependencies(
    graph: &ArenaGraph,
    node: NodeId,
    dependencies: &mut Vec<NodeId>,
) -> Option<()> {
    dependencies.clear();
    if graph.active_node_is_aggregate(node)
        || graph.nodes[node.0 as usize].shape == ShapeKind::SqlTable
    {
        return None;
    }
    dependencies.push(node);
    for &edge in graph.scoring_edge_ids(node).iter() {
        dependencies.push(graph.active_adjacent(node, edge));
        let edge = &graph.edge_records[edge.0 as usize];
        if edge.is_between_table_columns() {
            return None;
        }
        dependencies.extend([edge.from, edge.to]);
    }
    if let Some(siblings) = graph.common_uncle_siblings.get(&node) {
        dependencies.extend(siblings);
    }
    if let Some(owner) = graph.topology_node_owner(node) {
        dependencies.extend(
            graph
                .owner_common_uncle_values(owner, node)
                .ok()?
                .into_iter()
                .flatten()
                .flatten(),
        );
    }
    dependencies
        .iter()
        .all(|slot| (slot.0 as usize) < graph.nodes.len())
        .then_some(())
}

#[derive(Clone, Copy, Default)]
struct Dirty {
    length: bool,
    symmetry: bool,
}

#[derive(Default)]
pub(super) struct TrialPlan {
    terms: Vec<Dirty>,
    dirty_units: Vec<bool>,
    directly_dirty_units: Vec<bool>,
    work: Vec<usize>,
    near_scratch: Vec<NearBox>,
}

/// Build before either scoring path runs. The transaction keeps node and
/// edge membership fixed. A moved slot can affect a scan if either box lies
/// within the base scan bounds, including a box the old scan filtered out.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn plan_trial(graph: &ArenaGraph) -> Option<TrialPlan> {
    STATE.with(|state| {
        let state = state.borrow();
        let base = state.0.as_ref()?;
        if !base.matches_scoring_state(graph) {
            return None;
        }
        let mut plan = TrialPlan::default();
        base.plan_trial(graph, None, &mut plan);
        Some(plan)
    })
}

impl Base {
    fn plan_trial(
        &self,
        graph: &ArenaGraph,
        key: Option<&GlobalLengthKeyView>,
        plan: &mut TrialPlan,
    ) {
        plan.terms.clone_from(&self.always_dirty);
        if let Some(units) = &self.units {
            plan.dirty_units.clear();
            plan.dirty_units.resize(units.values.len(), false);
            plan.directly_dirty_units.clear();
            plan.directly_dirty_units.resize(units.values.len(), false);
            plan.work.clear();
            for &unit in &units.always_dirty {
                plan.mark_direct_unit(unit);
            }
        }
        if self.abductions_generation != graph.sized_edge_abductions.generation() {
            for &term in &self.retained_terms {
                plan.terms[term].length = true;
            }
        }
        for (slot, before) in self.captured_geometry.slots.iter().enumerate() {
            let after = SlotGeometry::capture(graph, NodeId(slot as u32), key);
            if before.same_bits(&after) {
                continue;
            }
            for &term in self
                .topology
                .by_slot
                .for_key(slot)
                .iter()
                .chain(self.length_by_slot.for_key(slot))
            {
                plan.terms[term].length = true;
            }
            for &ScanMembership { scope, position } in self.routes.members_by_slot.for_key(slot) {
                for scan in &self.routes.scans_by_scope[scope] {
                    if !plan.terms[scan.term].length
                        && position < scan.reached
                        && [before.active, after.active]
                            .into_iter()
                            .any(|(position, size)| {
                                position.is_some() && !scan.bounds.excludes(position, size)
                            })
                    {
                        plan.terms[scan.term].length = true;
                    }
                }
            }
            if let Some(units) = &self.units {
                for &unit in units.by_slot.for_key(slot) {
                    plan.mark_direct_unit(unit);
                }
                for &ScanMembership { scope, .. } in units.scans.members_by_slot.for_key(slot) {
                    for scan in &units.scans.scans_by_scope[scope] {
                        if !plan.directly_dirty_units[scan.term]
                            && (before.intersects(scan.bounds) || after.intersects(scan.bounds))
                        {
                            plan.mark_direct_unit(scan.term);
                        }
                    }
                }
            } else {
                #[cfg(feature = "diagnostic-traces")]
                {
                    for &term in self.symmetry_by_slot.for_key(slot) {
                        plan.terms[term].symmetry = true;
                    }
                    for &ScanMembership { scope, .. } in
                        self.symmetry_scans.members_by_slot.for_key(slot)
                    {
                        for scan in &self.symmetry_scans.scans_by_scope[scope] {
                            if !plan.terms[scan.term].symmetry
                                && (before.intersects(scan.bounds) || after.intersects(scan.bounds))
                            {
                                plan.terms[scan.term].symmetry = true;
                            }
                        }
                    }
                }
            }
        }
        if let Some(units) = &self.units {
            let mut index = 0;
            while let Some(&unit) = plan.work.get(index) {
                for &parent in units.reverse.for_key(unit) {
                    plan.mark_unit(parent);
                }
                index += 1;
            }
            for (&node, term) in self.nodes.iter().zip(&mut plan.terms) {
                term.symmetry = plan.dirty_units[symmetry_unit(node, true)];
            }
        }
        for ((dirty, &node), near) in plan
            .terms
            .iter_mut()
            .zip(&self.nodes)
            .zip(&self.captured_geometry.near_boxes)
        {
            if !dirty.length
                && !near.is_empty()
                && !same_near_boxes(graph, node, near, &mut plan.near_scratch)
            {
                dirty.length = true;
            }
        }
    }
}

impl TrialPlan {
    fn mark_direct_unit(&mut self, unit: usize) {
        self.directly_dirty_units[unit] = true;
        self.mark_unit(unit);
    }

    fn mark_unit(&mut self, unit: usize) {
        if !self.dirty_units[unit] {
            self.dirty_units[unit] = true;
            self.work.push(unit);
        }
    }

    fn symmetry(
        &self,
        graph: &ArenaGraph,
        unit: usize,
        units: &SymmetryUnits,
        workspace: &mut SymmetryWorkspace,
    ) -> f64 {
        // Go's depsUnchanged checks the base bits of each changed dependency
        // before evaluating a parent whose own inputs stayed fixed. A
        // container's child keeps the caller's checkNeighbors flag, while
        // recursion through an adjacent node clears it.
        if !self.directly_dirty_units[unit]
            && let Some(base) = &units.values[unit]
            && base.reads.units.iter().copied().all(|child| {
                !self.dirty_units[child]
                    || self.symmetry(graph, child, units, workspace).to_bits()
                        == units.values[child].as_ref().unwrap().value.to_bits()
            })
        {
            return base.value;
        }
        graph.sized_symmetry_in_session(
            NodeId((unit / 2) as u32),
            !unit.is_multiple_of(2),
            workspace,
        )
    }

    fn evaluate(
        &self,
        graph: &ArenaGraph,
        base: &Base,
        mut score_symmetry: impl FnMut(NodeId) -> f64,
    ) -> impl Iterator<Item = (f64, f64, f64)> {
        base.nodes
            .iter()
            .copied()
            .zip(&base.scores)
            .zip(&self.terms)
            .map(move |((node, term), dirty)| {
                if !dirty.length && !dirty.symmetry {
                    return (term.length, term.symmetry, term.value);
                }
                let length = if dirty.length {
                    graph.swap_session_node_length(node, true, base.materialized_containers)
                } else {
                    term.length
                };
                let symmetry = if dirty.symmetry {
                    score_symmetry(node)
                } else {
                    term.symmetry
                };
                let value = if !dirty.length && symmetry.to_bits() == term.symmetry.to_bits() {
                    term.value
                } else {
                    graph.swap_session_term_value(node, length, symmetry)
                };
                (length, symmetry, value)
            })
    }
}

fn cost_bits(graph: &ArenaGraph) -> [u64; 3] {
    let costs = graph.raw_routing_costs();
    [costs.0.to_bits(), costs.1.to_bits(), costs.2.to_bits()]
}

#[cfg(feature = "diagnostic-traces")]
type Box2 = (f64, f64, f64, f64);

#[cfg(feature = "diagnostic-traces")]
fn box_of(position: Option<Point>, size: Size) -> Option<Box2> {
    let position = position?;
    Some((
        position.x,
        position.y,
        position.x + size.width,
        position.y + size.height,
    ))
}

#[cfg(feature = "diagnostic-traces")]
fn union(a: Box2, b: Box2) -> Box2 {
    (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3))
}

/// The scoring paths' bounds filter: entirely on one side of the bounds.
#[cfg(feature = "diagnostic-traces")]
fn excluded(bounds: Box2, other: Box2) -> bool {
    other.2 < bounds.0 || other.0 > bounds.2 || other.3 < bounds.1 || other.1 > bounds.3
}

/// A trial's global score was computed.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn trial(graph: &ArenaGraph, score: f64, plan: Option<TrialPlan>) {
    let (nodes, terms) = terms_checked(graph, score, false);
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
        if let Some(plan) = plan {
            verify_prediction(graph, score, base, &terms, &plan, stats);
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
            let before = base.terms[index].value;
            let after = terms[index].value;
            let before_symmetry = &base.terms[index].reads;
            let after_symmetry = &terms[index].reads;
            let changed = before.to_bits() != after.to_bits();
            let near_changed = near_boxes(graph, node) != base.captured_geometry.near_boxes[index];
            let symmetry_neighbors_changed = before_symmetry.neighbors != after_symmetry.neighbors;
            let symmetry_obstructions_changed =
                before_symmetry.obstructions != after_symmetry.obstructions;
            stats.near_dirty += u64::from(near_changed);
            stats.symmetry_neighbor_dirty += u64::from(symmetry_neighbors_changed);
            stats.symmetry_obstruction_dirty += u64::from(symmetry_obstructions_changed);
            let reads_changed =
                near_changed || symmetry_neighbors_changed || symmetry_obstructions_changed;
            let mut direct = moved_flag[index] || reads_changed;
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
            let mut family_direct = reads_changed;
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
                        before.to_bits(),
                        after.to_bits()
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
                        before.to_bits(),
                        after.to_bits()
                    );
                }
            }
        }
    });
}

#[cfg(feature = "diagnostic-traces")]
fn verify_prediction(
    graph: &ArenaGraph,
    score: f64,
    base: &Base,
    full: &[Term],
    plan: &TrialPlan,
    stats: &mut Stats,
) {
    stats.predicted_trials += 1;
    let predicted = plan.evaluate(graph, base, |node| graph.sized_symmetry(node, true));
    let mut sum = 0.0;
    for (index, (((length, symmetry, value), full), dirty)) in
        predicted.zip(full).zip(&plan.terms).enumerate()
    {
        stats.predicted_terms += 1;
        stats.length_reused += u64::from(!dirty.length);
        stats.retained_reused += u64::from(!dirty.length && base.terms[index].routes.retained);
        stats.symmetry_reused += u64::from(!dirty.symmetry);
        stats.terms_reused += u64::from(!dirty.length && !dirty.symmetry);
        let length_missed = length.to_bits() != full.length.to_bits();
        let symmetry_missed = symmetry.to_bits() != full.symmetry.to_bits();
        stats.length_missed += u64::from(length_missed);
        stats.symmetry_missed += u64::from(symmetry_missed);
        if (length_missed || symmetry_missed) && stats.length_missed + stats.symmetry_missed <= 20 {
            eprintln!(
                "SWAP_SESSION_PREDICT_MISS node={} length={length_missed} symmetry={symmetry_missed} dirty_length={} dirty_symmetry={}",
                graph.nodes[base.nodes[index].0 as usize].tala_id, dirty.length, dirty.symmetry,
            );
        }
        sum += value;
    }
    let predicted_score = graph.swap_session_add_crossings(sum);
    stats.prediction_missed += u64::from(predicted_score.to_bits() != score.to_bits());
}

/// End of a swap pass: print the cumulative counts.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn report() {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.0 = None;
        let stats = &state.1;
        eprintln!(
            "SWAP_SESSION_VERIFY bases={} trials={} cost_fallback={} topology_changed={} terms={} moved={} changed={} direct={} bounds={} changed_not_direct={} missed={} family={} family_bounds={} family_missed={} near_dirty={} symmetry_neighbor_dirty={} symmetry_obstruction_dirty={}",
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
            stats.family_missed,
            stats.near_dirty,
            stats.symmetry_neighbor_dirty,
            stats.symmetry_obstruction_dirty,
        );
        eprintln!(
            "SWAP_SESSION_INDEX bases={} bases_reused={} route_prefixes={} route_memberships={} route_reached={}",
            stats.bases,
            stats.bases_reused,
            stats.route_prefixes,
            stats.route_memberships,
            stats.route_reached,
        );
        eprintln!(
            "SWAP_SESSION_RETAINED terms={} indexed={} reused={}",
            stats.retained_terms, stats.retained_indexed, stats.retained_reused,
        );
        eprintln!(
            "SWAP_SESSION_PREDICT trials={} terms={} length_reused={} symmetry_reused={} terms_reused={} length_missed={} symmetry_missed={} total_missed={}",
            stats.predicted_trials,
            stats.predicted_terms,
            stats.length_reused,
            stats.symmetry_reused,
            stats.terms_reused,
            stats.length_missed,
            stats.symmetry_missed,
            stats.prediction_missed,
        );
    });
}
