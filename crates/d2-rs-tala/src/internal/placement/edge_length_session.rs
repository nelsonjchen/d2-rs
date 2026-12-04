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
use std::cell::{Cell, RefCell};
use std::ops::Range;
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
    symmetry_trial: TrialSymmetryMemo,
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
                let base = Base::capture(graph, topology, self.base.take());
                let units = base.units.as_ref().expect("scoring session symmetry units");
                self.symmetry_trial.rebase(&units.values);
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
            self.symmetry_trial.begin_trial(&self.trial.work);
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
    #[cfg(feature = "diagnostic-traces")]
    terms: Vec<Term>,
    #[cfg(feature = "diagnostic-traces")]
    geometry: Vec<Geometry>,
    edges: Vec<EdgeId>,
    arrangements: Vec<ClusterArrangement>,
    storage: BaseStorage,
    score: f64,
    costs: [u64; 3],
    cell_size: u64,
    materialized_containers: bool,
    always_dirty_lengths: Vec<usize>,
    topology: Arc<LengthTopology>,
    retained_terms: Vec<usize>,
    abductions_generation: u64,
    #[cfg(feature = "diagnostic-traces")]
    symmetry_by_slot: DependencyIndex,
    #[cfg(feature = "diagnostic-traces")]
    symmetry_scans: ScanIndex,
    #[cfg(feature = "diagnostic-traces")]
    always_dirty_symmetry: Vec<bool>,
    units: Option<SymmetryUnits>,
}

#[derive(Default)]
struct BaseStorage {
    slots: Vec<SlotGeometry>,
    near_geometry: NearGeometry,
    scores: Vec<TermScore>,
    length_by_slot: DependencyIndex,
    routes: ScanIndex,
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

#[derive(Default)]
struct SymmetryUnits {
    values: Vec<Option<f64>>,
    forward: DependencyIndex,
    reverse: DependencyIndex,
    by_slot: DependencyIndex,
    always_dirty: Vec<usize>,
    scans: ScanIndex,
}

enum SymmetryEvaluation {
    Build(SymmetryBuild),
    Trial(TrialSymmetryMemo),
}

struct SymmetryBuild {
    units: Vec<Option<SymmetryUnit>>,
    dependencies: Vec<(usize, usize)>,
    current: Option<usize>,
}

impl SymmetryBuild {
    fn new(units: usize) -> Self {
        Self {
            units: (0..units).map(|_| None).collect(),
            dependencies: Vec::new(),
            current: None,
        }
    }
}

/// As in Go's EdgeLengthSession, a trial marks only dirty units and keeps
/// newly evaluated values separate from the base.
#[derive(Default)]
struct TrialSymmetryMemo {
    entries: Vec<TrialSymmetryEntry>,
    stamp: u32,
}

#[derive(Default)]
struct TrialSymmetryEntry {
    base: Option<f64>,
    value: f64,
    dirty_at: u32,
    evaluated_at: u32,
}

impl TrialSymmetryMemo {
    fn rebase(&mut self, values: &[Option<f64>]) {
        self.stamp = 0;
        self.entries.clear();
        self.entries
            .extend(values.iter().map(|&base| TrialSymmetryEntry {
                base,
                ..TrialSymmetryEntry::default()
            }));
    }

    fn begin_trial(&mut self, dirty_units: &[usize]) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            for entry in &mut self.entries {
                entry.dirty_at = 0;
                entry.evaluated_at = 0;
            }
            self.stamp = 1;
        }
        for &unit in dirty_units {
            self.entries[unit].dirty_at = self.stamp;
        }
    }

    fn get(&self, unit: usize) -> Option<f64> {
        let entry = &self.entries[unit];
        if entry.evaluated_at == self.stamp {
            Some(entry.value)
        } else if entry.dirty_at != self.stamp {
            entry.base
        } else {
            None
        }
    }

    fn store(&mut self, unit: usize, value: f64) {
        let entry = &mut self.entries[unit];
        entry.value = value;
        entry.evaluated_at = self.stamp;
    }
}

#[cfg(test)]
#[test]
fn trial_symmetry_memo_expires_trial_values() {
    let mut memo = TrialSymmetryMemo::default();
    memo.rebase(&[Some(1.0), Some(2.0), None]);

    memo.begin_trial(&[0]);
    assert_eq!(memo.get(0), None);
    assert_eq!(memo.get(1), Some(2.0));
    assert_eq!(memo.get(2), None);
    memo.store(0, 3.0);
    memo.store(2, 4.0);
    assert_eq!(memo.get(0), Some(3.0));
    assert_eq!(memo.get(2), Some(4.0));

    memo.begin_trial(&[1]);
    assert_eq!(memo.get(0), Some(1.0));
    assert_eq!(memo.get(1), None);
    assert_eq!(memo.get(2), None);

    // After rollover, stamp 1 must not see the first trial's overrides.
    memo.stamp = u32::MAX;
    memo.begin_trial(&[]);
    assert_eq!(memo.get(0), Some(1.0));
    assert_eq!(memo.get(2), None);

    memo.rebase(&[None, Some(5.0)]);
    memo.begin_trial(&[]);
    assert_eq!(memo.get(0), None);
    assert_eq!(memo.get(1), Some(5.0));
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
    let (active, cached, build_parent) =
        SYMMETRY_EVALUATION.with(|state| match state.borrow_mut().as_mut() {
            Some(SymmetryEvaluation::Build(build)) => {
                if let Some(parent) = build.current {
                    build.dependencies.push((parent, unit));
                }
                let cached = build.units[unit].as_ref().map(|entry| entry.value);
                let parent = cached.is_none().then(|| build.current.replace(unit));
                (true, cached, parent)
            }
            Some(SymmetryEvaluation::Trial(memo)) => (true, memo.get(unit), None),
            None => (false, None, None),
        });
    if let Some(value) = cached {
        return Ok(value);
    }
    if let Some(parent) = build_parent {
        let parent_reads =
            SYMMETRY_READS.with(|reads| reads.replace(Some(SymmetryReads::default())));
        let result = evaluate();
        let reads = SYMMETRY_READS.with(|reads| reads.replace(parent_reads).unwrap());
        SYMMETRY_EVALUATION.with(|state| {
            if let Some(SymmetryEvaluation::Build(build)) = state.borrow_mut().as_mut() {
                build.current = parent;
                if let Ok(value) = result {
                    build.units[unit] = Some(SymmetryUnit { value, reads });
                }
            }
        });
        return result;
    }
    let result = evaluate();
    if active && let Ok(value) = result {
        SYMMETRY_EVALUATION.with(|state| {
            if let Some(SymmetryEvaluation::Trial(memo)) = state.borrow_mut().as_mut() {
                memo.store(unit, value);
            }
        });
    }
    result
}

#[test]
fn symmetry_build_records_nested_and_cached_reads_in_order() {
    let (_, evaluation) =
        with_symmetry_evaluation(SymmetryEvaluation::Build(SymmetryBuild::new(6)), || {
            score_symmetry_unit(NodeId(0), true, || {
                score_symmetry_unit(NodeId(1), false, || {
                    score_symmetry_unit(NodeId(2), false, || Ok(1.0))
                })?;
                score_symmetry_unit(NodeId(2), false, || panic!("cached child"))?;
                score_symmetry_unit(NodeId(1), false, || panic!("cached child"))
            })
            .unwrap()
        });
    let SymmetryEvaluation::Build(build) = evaluation else {
        unreachable!()
    };
    assert_eq!(build.current, None);
    let mut forward = DependencyIndex::default();
    forward.rebuild(6, build.dependencies);
    assert_eq!(forward.for_key(1), &[2, 4, 2]);
    assert_eq!(forward.for_key(2), &[4]);
    assert!(forward.for_key(4).is_empty());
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
    boxes: SlotBoxes,
    herd: Option<(Orientation, u64)>,
}

impl SlotGeometry {
    fn capture(graph: &ArenaGraph, node: NodeId) -> Self {
        Self {
            boxes: SlotBoxes::read(graph, node, None),
            herd: Self::herd_bits(graph, node),
        }
    }

    fn herd_bits(graph: &ArenaGraph, node: NodeId) -> Option<(Orientation, u64)> {
        graph
            .herd_fence_snapshot(node)
            .map(|(orientation, value)| (orientation, value.to_bits()))
    }

    fn changed_boxes(
        &self,
        graph: &ArenaGraph,
        node: NodeId,
        key: Option<&GlobalLengthKeyView>,
    ) -> Option<SlotBoxes> {
        let live = SlotBoxes::read(graph, node, key);
        // Like Go's sessionGeom.matches, any box change already invalidates
        // the slot, so only matching boxes require a herd read. The scan
        // planner needs the live boxes for an invalidated slot.
        (!self.boxes.same_bits(&live) || self.herd != Self::herd_bits(graph, node)).then_some(live)
    }
}

#[derive(Clone, Copy)]
struct SlotBoxes {
    active: (Option<Point>, Size),
    bound_position: Option<Point>,
    raw: (Option<Point>, Size),
}

impl SlotBoxes {
    fn read(graph: &ArenaGraph, node: NodeId, key: Option<&GlobalLengthKeyView>) -> Self {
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
        };
        #[cfg(feature = "diagnostic-traces")]
        if key.is_some_and(GlobalLengthKeyView::verify_geometry) {
            assert!(
                result.same_bits(&Self::read(graph, node, None)),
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
                    .herd_fence_snapshot(node)
                    .map(|(orientation, value)| (orientation, value.to_bits())),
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

#[derive(Default)]
struct NearGeometry {
    rows: Vec<(usize, Range<usize>)>,
    boxes: Vec<NearBox>,
}

impl NearGeometry {
    fn rebuild(&mut self, graph: &ArenaGraph, nodes: &[NodeId]) {
        self.rows.clear();
        self.boxes.clear();
        let mut scratch = Vec::new();
        for (term, &node) in nodes.iter().enumerate() {
            collect_near_boxes(graph, node, &mut scratch);
            if !scratch.is_empty() {
                let start = self.boxes.len();
                self.boxes.append(&mut scratch);
                self.rows.push((term, start..self.boxes.len()));
            }
        }
    }

    fn iter(&self) -> impl Iterator<Item = (usize, &[NearBox])> {
        self.rows
            .iter()
            .map(|(term, range)| (*term, &self.boxes[range.clone()]))
    }

    #[cfg(feature = "diagnostic-traces")]
    fn for_term(&self, term: usize) -> &[NearBox] {
        match self.rows.binary_search_by_key(&term, |(term, _)| *term) {
            Ok(index) => &self.boxes[self.rows[index].1.clone()],
            Err(_) => &[],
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
        BaseStorage::default(),
    );
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        state.1.route_prefixes += base.storage.routes.scans.len();
        state.1.route_memberships += base.storage.routes.members_by_slot.items.len();
        state.1.route_reached += base
            .storage
            .routes
            .scans
            .iter()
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
        previous: Option<Box<Self>>,
    ) -> Self {
        let nodes = graph.graph_node_order_cow().into_owned();
        let lengths = graph.swap_session_capture_lengths(&nodes);
        let (terms, evaluation) = with_symmetry_evaluation(
            SymmetryEvaluation::Build(SymmetryBuild::new(2 * graph.nodes.len())),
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
        let SymmetryEvaluation::Build(build) = evaluation else {
            unreachable!()
        };
        // The recordings for this base replace the previous rows, while
        // the buffers survive rebases just as they do in Go's session.
        let (storage, units) = previous
            .map(|base| (base.storage, base.units))
            .unwrap_or_default();
        let mut units = units.unwrap_or_default();
        units.rebuild(graph, build);
        let total = terms.iter().fold(0.0, |sum, term| sum + term.value);
        Self::new(
            graph,
            nodes,
            terms,
            graph.swap_session_add_crossings(total),
            topology,
            Some(units),
            storage,
        )
    }

    fn new(
        graph: &ArenaGraph,
        nodes: Vec<NodeId>,
        terms: Vec<Term>,
        score: f64,
        topology: Arc<LengthTopology>,
        units: Option<SymmetryUnits>,
        mut storage: BaseStorage,
    ) -> Self {
        #[cfg(feature = "diagnostic-traces")]
        let geometry = geometry(graph, &nodes);
        storage.near_geometry.rebuild(graph, &nodes);
        let mut always_dirty_lengths = Vec::new();
        let mut length_by_slot = DependencyPairs::new(graph.nodes.len(), storage.length_by_slot);
        let mut retained_terms = Vec::new();
        let mut scans = Vec::new();
        for (index, term) in terms.iter().enumerate() {
            if term.routes.unresolved || topology.untracked[index] {
                always_dirty_lengths.push(index);
                continue;
            }
            if term.routes.retained {
                retained_terms.push(index);
            }
            let mut resolved = true;
            for &slot in &term.routes.length_slots {
                resolved &= length_by_slot.record(slot.0 as usize, index);
            }
            if !resolved {
                always_dirty_lengths.push(index);
            }
            let route_scans = &term.routes.scans;
            let scopes = &term.routes.scopes;
            for (index_in_term, scan) in route_scans.iter().enumerate() {
                let end = route_scans
                    .get(index_in_term + 1)
                    .map_or(scopes.len(), |next| next.scope_start);
                for &(scope, reached) in &scopes[scan.scope_start..end] {
                    if reached == 0 {
                        continue;
                    }
                    scans.push((
                        scan_scope_key(scope),
                        ScanDependency {
                            term: index,
                            reached,
                            bounds: scan.bounds,
                        },
                    ));
                }
            }
        }
        storage.routes.rebuild(graph.nodes.len(), scans, |scope| {
            graph.obstruction_container_node_order_with_materialized(scope, true)
        });
        #[cfg(feature = "diagnostic-traces")]
        let (symmetry_by_slot, symmetry_scans, always_dirty_symmetry) = {
            let symmetry_slots = if units.is_none() {
                graph.nodes.len()
            } else {
                0
            };
            let mut symmetry_by_slot =
                DependencyPairs::new(symmetry_slots, DependencyIndex::default());
            let mut symmetry_scans = Vec::new();
            let mut always_dirty_symmetry = Vec::new();
            if units.is_none() {
                always_dirty_symmetry.resize(terms.len(), false);
                for (index, (term, dirty)) in
                    terms.iter().zip(&mut always_dirty_symmetry).enumerate()
                {
                    *dirty = term.reads.unresolved;
                    for &owner in &term.reads.owners {
                        if !symmetry_by_slot.record(owner.0 as usize, index) {
                            *dirty = true;
                        }
                    }
                    for &(scope, bounds) in &term.reads.scans {
                        symmetry_scans.push((
                            scan_scope_key(scope),
                            ScanDependency {
                                term: index,
                                reached: 0,
                                bounds,
                            },
                        ));
                    }
                }
            }
            let mut scans = ScanIndex::default();
            scans.rebuild(symmetry_slots, symmetry_scans, |scope| {
                graph.container_node_order(scope)
            });
            (symmetry_by_slot.finish(), scans, always_dirty_symmetry)
        };
        // Trials read only the numeric terms. The indexes now own the captured
        // dependencies, so release builds can drop the recording buffers.
        storage.scores.clear();
        storage.scores.extend(terms.iter().map(Term::score));
        storage.slots.clear();
        storage.slots.extend(
            (0..graph.nodes.len()).map(|index| SlotGeometry::capture(graph, NodeId(index as u32))),
        );
        storage.length_by_slot = length_by_slot.finish();
        Self {
            nodes,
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
            storage,
            score,
            costs: cost_bits(graph),
            cell_size: graph.cell_size.to_bits(),
            materialized_containers: graph.materialized_ordinary_container_scoring(),
            always_dirty_lengths,
            topology,
            retained_terms,
            abductions_generation: graph.sized_edge_abductions.generation(),
            #[cfg(feature = "diagnostic-traces")]
            symmetry_by_slot,
            #[cfg(feature = "diagnostic-traces")]
            symmetry_scans,
            #[cfg(feature = "diagnostic-traces")]
            always_dirty_symmetry,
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
                .storage
                .slots
                .iter()
                .enumerate()
                .all(|(index, before)| {
                    before
                        .changed_boxes(graph, NodeId(index as u32), key)
                        .is_none()
                })
            && self.storage.near_geometry.iter().all(|(term, before)| {
                same_near_boxes(graph, self.nodes[term], before, near_scratch)
            })
    }

    fn matches_scoring_state(&self, graph: &ArenaGraph) -> bool {
        graph.graph_node_order_cow().as_ref() == self.nodes
            && graph.nodes.len() == self.storage.slots.len()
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
    fn rebuild(&mut self, graph: &ArenaGraph, build: SymmetryBuild) {
        let unit_count = build.units.len();
        // Go records parent-child pairs in one buffer and indexes them in
        // both directions. Forward rows preserve the order of the reads.
        self.forward.rebuild(unit_count, build.dependencies);
        let mut reverse = DependencyPairs::new(unit_count, std::mem::take(&mut self.reverse));
        let mut by_slot =
            DependencyPairs::new(graph.nodes.len(), std::mem::take(&mut self.by_slot));
        let mut scans = Vec::new();
        self.always_dirty.clear();
        self.values.clear();
        self.values.reserve(unit_count);
        for (unit, entry) in build.units.into_iter().enumerate() {
            self.values.push(entry.as_ref().map(|entry| entry.value));
            let Some(entry) = entry else { continue };
            let mut untracked = entry.reads.unresolved;
            for &child in self.forward.for_key(unit) {
                assert!(reverse.record(child, unit), "tracked symmetry unit");
            }
            for &owner in &entry.reads.owners {
                if !by_slot.record(owner.0 as usize, unit) {
                    untracked = true;
                }
            }
            if untracked {
                self.always_dirty.push(unit);
            }
            for &(scope, bounds) in &entry.reads.scans {
                scans.push((
                    scan_scope_key(scope),
                    ScanDependency {
                        term: unit,
                        reached: 0,
                        bounds,
                    },
                ));
            }
        }
        self.scans.rebuild(graph.nodes.len(), scans, |scope| {
            graph.container_node_order(scope)
        });
        self.reverse = reverse.finish();
        self.by_slot = by_slot.finish();
    }
}

#[derive(Clone, Copy, Default)]
struct ScanDependency {
    term: usize,
    // A zero captured prefix means a full sibling scan for symmetry.
    reached: usize,
    bounds: SymmetryObstructionBounds,
}

fn scan_scope_key(scope: Option<NodeId>) -> usize {
    scope.map_or(0, |node| node.0 as usize + 1)
}

#[derive(Clone, Copy, Default)]
struct ScanMembership {
    scan_start: usize,
    scan_end: usize,
    position: usize,
}

/// Share each ordered child list across its route scans. A scan can stop
/// early, so only positions inside its recorded prefix can invalidate it.
#[derive(Default)]
struct ScanIndex {
    members_by_slot: DependencyIndex<ScanMembership>,
    scans: Vec<ScanDependency>,
}

impl ScanIndex {
    fn rebuild<Children: AsRef<[NodeId]>>(
        &mut self,
        slots: usize,
        scans: Vec<(usize, ScanDependency)>,
        children: impl Fn(Option<NodeId>) -> Children,
    ) {
        // Like Go's keyScans, each scope's scans occupy a contiguous row.
        // Slot keys and root key 0 retain the original scope order.
        let mut scans_by_scope = DependencyIndex {
            offsets: Vec::new(),
            items: std::mem::take(&mut self.scans),
        };
        scans_by_scope.rebuild(slots + 1, scans);
        let mut memberships = Vec::new();
        for (key, offsets) in scans_by_scope.offsets.windows(2).enumerate() {
            let scan_start = offsets[0];
            let scan_end = offsets[1];
            let scope_scans = &mut scans_by_scope.items[scan_start..scan_end];
            if scope_scans.is_empty() {
                continue;
            }
            let scope = key.checked_sub(1).map(|slot| NodeId(slot as u32));
            let children = children(scope);
            let children = children.as_ref();
            for scan in scope_scans.iter_mut() {
                if scan.reached == 0 {
                    scan.reached = children.len();
                }
            }
            let max_reached = scope_scans.iter().map(|scan| scan.reached).max().unwrap();
            for (position, &node) in children[..max_reached].iter().enumerate() {
                memberships.push((
                    node.0 as usize,
                    ScanMembership {
                        scan_start,
                        scan_end,
                        position,
                    },
                ));
            }
        }
        self.members_by_slot.rebuild(slots, memberships);
        self.scans = scans_by_scope.items;
    }

    fn scans_for_member(&self, member: ScanMembership) -> &[ScanDependency] {
        &self.scans[member.scan_start..member.scan_end]
    }
}

#[test]
fn scan_rows_preserve_order_and_reached_prefixes() {
    let nested = Some(NodeId(1));
    let scan = |scope, term, reached| {
        (
            scan_scope_key(scope),
            ScanDependency {
                term,
                reached,
                bounds: SymmetryObstructionBounds::default(),
            },
        )
    };
    let mut index = ScanIndex::default();
    index.rebuild(
        4,
        vec![scan(nested, 0, 0), scan(None, 0, 1), scan(None, 1, 2)],
        |scope| match scope {
            None => vec![NodeId(0), NodeId(0), NodeId(2)],
            Some(NodeId(1)) => vec![NodeId(3), NodeId(0)],
            _ => panic!("unrecorded scope"),
        },
    );
    let row = |member| {
        index
            .scans_for_member(member)
            .iter()
            .map(|scan| (scan.term, scan.reached))
            .collect::<Vec<_>>()
    };
    assert!(index.members_by_slot.for_key(2).is_empty());
    let memberships: Vec<_> = index
        .members_by_slot
        .for_key(0)
        .iter()
        .map(|&member| (member.position, row(member)))
        .collect();
    assert_eq!(
        memberships,
        [
            (0, vec![(0, 1), (1, 2)]),
            (1, vec![(0, 1), (1, 2)]),
            (1, vec![(0, 2)]),
        ],
    );
    index.rebuild(2, vec![scan(nested, 2, 0)], |scope| {
        assert_eq!(scope, nested);
        vec![NodeId(1)]
    });
    assert!(index.members_by_slot.for_key(0).is_empty());
    let member = index.members_by_slot.for_key(1)[0];
    assert_eq!(index.scans_for_member(member)[0].term, 2);
    assert_eq!(index.scans_for_member(member)[0].reached, 1);
}

struct LengthTopology {
    by_slot: DependencyIndex,
    untracked: Vec<bool>,
}

impl LengthTopology {
    fn new(graph: &ArenaGraph, nodes: &[NodeId]) -> Self {
        let mut by_slot = DependencyPairs::new(graph.nodes.len(), DependencyIndex::default());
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
#[derive(Default)]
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
    fn rebuild(&mut self, keys: usize, pairs: Vec<(usize, T)>) {
        self.offsets.clear();
        self.offsets.resize(keys + 1, 0);
        for &(key, _) in &pairs {
            self.offsets[key] += 1;
        }
        let mut end = 0;
        for offset in &mut self.offsets {
            end += *offset;
            *offset = end;
        }
        // Filling backwards turns the cumulative ends into start offsets
        // without changing the order of items within a row.
        self.items.resize(pairs.len(), T::default());
        for (key, item) in pairs.into_iter().rev() {
            self.offsets[key] -= 1;
            self.items[self.offsets[key]] = item;
        }
    }
}

struct DependencyPairs {
    pairs: Vec<(usize, usize)>,
    index: DependencyIndex,
}

impl DependencyPairs {
    fn new(keys: usize, mut index: DependencyIndex) -> Self {
        // Reuse the eventual row offsets to deduplicate pairs during capture.
        index.offsets.clear();
        index.offsets.reserve(keys + 1);
        index.offsets.resize(keys, usize::MAX);
        Self {
            pairs: Vec::new(),
            index,
        }
    }

    /// The caller records all keys for one dependent before moving to the next.
    fn record(&mut self, key: usize, dependent: usize) -> bool {
        let Some(last) = self.index.offsets.get_mut(key) else {
            return false;
        };
        if *last != dependent {
            self.pairs.push((key, dependent));
            *last = dependent;
        }
        true
    }

    fn finish(mut self) -> DependencyIndex {
        self.index.rebuild(self.index.offsets.len(), self.pairs);
        self.index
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

#[derive(Clone, Default)]
struct SymmetryMark {
    dirty_at: Cell<u8>,
    direct_at: u8,
}

#[derive(Default)]
pub(super) struct TrialPlan {
    length_marks: Vec<u8>,
    #[cfg(feature = "diagnostic-traces")]
    symmetry_dirty: Vec<bool>,
    unit_marks: Vec<SymmetryMark>,
    stamp: u8,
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
        plan.begin_trial(
            self.nodes.len(),
            self.units.as_ref().map_or(0, |units| units.values.len()),
        );
        for &term in &self.always_dirty_lengths {
            plan.mark_length(term);
        }
        #[cfg(feature = "diagnostic-traces")]
        plan.symmetry_dirty.clone_from(&self.always_dirty_symmetry);
        if let Some(units) = &self.units {
            for &unit in &units.always_dirty {
                plan.mark_direct_unit(unit);
            }
        }
        if self.abductions_generation != graph.sized_edge_abductions.generation() {
            for &term in &self.retained_terms {
                plan.mark_length(term);
            }
        }
        let routes = &self.storage.routes;
        for (slot, before) in self.storage.slots.iter().enumerate() {
            let Some(after) = before.changed_boxes(graph, NodeId(slot as u32), key) else {
                continue;
            };
            let before = &before.boxes;
            for &term in self
                .topology
                .by_slot
                .for_key(slot)
                .iter()
                .chain(self.storage.length_by_slot.for_key(slot))
            {
                plan.mark_length(term);
            }
            for &member in routes.members_by_slot.for_key(slot) {
                for scan in routes.scans_for_member(member) {
                    if !plan.length_is_dirty(scan.term)
                        && member.position < scan.reached
                        && [before.active, after.active]
                            .into_iter()
                            .any(|(position, size)| {
                                position.is_some() && !scan.bounds.excludes(position, size)
                            })
                    {
                        plan.mark_length(scan.term);
                    }
                }
            }
            if let Some(units) = &self.units {
                for &unit in units.by_slot.for_key(slot) {
                    plan.mark_direct_unit(unit);
                }
                for &member in units.scans.members_by_slot.for_key(slot) {
                    for scan in units.scans.scans_for_member(member) {
                        if plan.unit_marks[scan.term].direct_at != plan.stamp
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
                        plan.symmetry_dirty[term] = true;
                    }
                    for &member in self.symmetry_scans.members_by_slot.for_key(slot) {
                        for scan in self.symmetry_scans.scans_for_member(member) {
                            if !plan.symmetry_dirty[scan.term]
                                && (before.intersects(scan.bounds) || after.intersects(scan.bounds))
                            {
                                plan.symmetry_dirty[scan.term] = true;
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
        }
        for (term, near) in self.storage.near_geometry.iter() {
            if !plan.length_is_dirty(term)
                && !same_near_boxes(graph, self.nodes[term], near, &mut plan.near_scratch)
            {
                plan.mark_length(term);
            }
        }
    }
}

impl TrialPlan {
    fn begin_trial(&mut self, terms: usize, units: usize) {
        // Go shares one generation across the length and symmetry marks.
        self.length_marks.resize(terms, 0);
        self.unit_marks.resize(units, SymmetryMark::default());
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.length_marks.fill(0);
            self.unit_marks.fill(SymmetryMark::default());
            self.stamp = 1;
        }
        self.work.clear();
    }

    fn mark_length(&mut self, term: usize) {
        self.length_marks[term] = self.stamp;
    }

    fn length_is_dirty(&self, term: usize) -> bool {
        self.length_marks[term] == self.stamp
    }

    fn mark_direct_unit(&mut self, unit: usize) {
        self.unit_marks[unit].direct_at = self.stamp;
        self.mark_unit(unit);
    }

    fn mark_unit(&mut self, unit: usize) {
        let dirty_at = self.unit_marks[unit].dirty_at.get_mut();
        if *dirty_at != self.stamp {
            *dirty_at = self.stamp;
            self.work.push(unit);
        }
    }

    fn unit_is_dirty(&self, unit: usize) -> bool {
        self.unit_marks[unit].dirty_at.get() == self.stamp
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
        if self.unit_marks[unit].direct_at != self.stamp
            && let Some(base) = units.values[unit]
            && units.forward.for_key(unit).iter().copied().all(|child| {
                !self.unit_is_dirty(child)
                    || self.symmetry(graph, child, units, workspace).to_bits()
                        == units.values[child].unwrap().to_bits()
            })
        {
            // The planner can now skip this unit when processing another
            // parent. The scorer uses the same result through the trial memo.
            self.unit_marks[unit].dirty_at.set(0);
            SYMMETRY_EVALUATION.with(|state| {
                let mut state = state.borrow_mut();
                let Some(SymmetryEvaluation::Trial(memo)) = state.as_mut() else {
                    unreachable!("trial symmetry evaluation");
                };
                memo.store(unit, base);
            });
            return base;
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
            .zip(&base.storage.scores)
            .enumerate()
            .map(move |(index, (node, term))| {
                let length_dirty = self.length_is_dirty(index);
                #[cfg(feature = "diagnostic-traces")]
                let symmetry_dirty = if base.units.is_none() {
                    self.symmetry_dirty[index]
                } else {
                    self.unit_is_dirty(symmetry_unit(node, true))
                };
                #[cfg(not(feature = "diagnostic-traces"))]
                let symmetry_dirty = self.unit_is_dirty(symmetry_unit(node, true));
                if !length_dirty && !symmetry_dirty {
                    return (term.length, term.symmetry, term.value);
                }
                let length = if length_dirty {
                    graph.swap_session_node_length(node, true, base.materialized_containers)
                } else {
                    term.length
                };
                let symmetry = if symmetry_dirty {
                    score_symmetry(node)
                } else {
                    term.symmetry
                };
                let value = if !length_dirty && symmetry.to_bits() == term.symmetry.to_bits() {
                    term.value
                } else {
                    graph.swap_session_term_value(node, length, symmetry)
                };
                (length, symmetry, value)
            })
    }
}

#[test]
fn indirectly_dirty_symmetry_is_memoized_after_its_dependencies_match() {
    let graph = ArenaGraph::from_input(&crate::Graph::default());
    let mut workspace = SymmetryWorkspace::default();
    let mut units = SymmetryUnits {
        values: vec![Some(1.0), Some(2.0)],
        ..SymmetryUnits::default()
    };
    units.forward.rebuild(2, vec![(0, 1)]);

    let mut plan = TrialPlan::default();
    plan.begin_trial(0, 2);
    plan.mark_unit(0);
    plan.mark_unit(1);
    let mut memo = TrialSymmetryMemo::default();
    memo.rebase(&units.values);
    memo.begin_trial(&plan.work);

    with_symmetry_evaluation(SymmetryEvaluation::Trial(memo), || {
        assert_eq!(plan.symmetry(&graph, 0, &units, &mut workspace), 1.0);
        assert!(!plan.unit_is_dirty(0));
        assert!(!plan.unit_is_dirty(1));
        // The scorer must also see the result for the rest of this trial.
        let value = score_symmetry_unit(NodeId(0), false, || panic!("cached parent"));
        assert_eq!(value.unwrap(), 1.0);
    });
}

#[test]
fn trial_marks_expire_after_rollover() {
    let mut plan = TrialPlan::default();
    plan.begin_trial(3, 3);
    plan.mark_length(1);
    plan.mark_unit(1);
    plan.mark_direct_unit(1);
    assert_eq!(plan.work, [1]);
    assert!(plan.length_is_dirty(1));
    assert!(plan.unit_is_dirty(1));
    assert_eq!(plan.unit_marks[1].direct_at, plan.stamp);

    plan.begin_trial(2, 2);
    assert!(plan.work.is_empty());
    assert!(!plan.length_is_dirty(1));
    assert!(!plan.unit_is_dirty(1));
    assert_ne!(plan.unit_marks[1].direct_at, plan.stamp);
    plan.mark_direct_unit(0);
    assert_eq!(plan.work, [0]);

    plan.stamp = u8::MAX;
    plan.begin_trial(3, 3);
    assert_eq!(plan.stamp, 1);
    assert!((0..3).all(|term| !plan.length_is_dirty(term)));
    assert!((0..3).all(|unit| !plan.unit_is_dirty(unit)));
    assert!(plan.unit_marks.iter().all(|mark| mark.direct_at == 0));
    plan.mark_direct_unit(2);
    assert_eq!(plan.work, [2]);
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
            let near_changed = near_boxes(graph, node) != base.storage.near_geometry.for_term(index);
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
    for (index, ((length, symmetry, value), full)) in predicted.zip(full).enumerate() {
        let length_dirty = plan.length_is_dirty(index);
        let symmetry_dirty = plan.symmetry_dirty[index];
        stats.predicted_terms += 1;
        stats.length_reused += u64::from(!length_dirty);
        stats.retained_reused += u64::from(!length_dirty && base.terms[index].routes.retained);
        stats.symmetry_reused += u64::from(!symmetry_dirty);
        stats.terms_reused += u64::from(!length_dirty && !symmetry_dirty);
        let length_missed = length.to_bits() != full.length.to_bits();
        let symmetry_missed = symmetry.to_bits() != full.symmetry.to_bits();
        stats.length_missed += u64::from(length_missed);
        stats.symmetry_missed += u64::from(symmetry_missed);
        if (length_missed || symmetry_missed) && stats.length_missed + stats.symmetry_missed <= 20 {
            eprintln!(
                "SWAP_SESSION_PREDICT_MISS node={} length={length_missed} symmetry={symmetry_missed} dirty_length={length_dirty} dirty_symmetry={symmetry_dirty}",
                graph.nodes[base.nodes[index].0 as usize].tala_id,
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
