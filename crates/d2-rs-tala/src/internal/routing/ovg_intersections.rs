// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Ordinary OVG intersections: pinned ovg.go and ovg_resource.go.
use super::ovg_groups::group;
use super::ovg_ports::{PortBuild, PortList};
use super::route_search_guard::OvgBuildBudget;
use super::{ArenaGraph, NodeId, Point, Rect};
use crate::internal::owner_groups::OwnerGroupKind::{Cluster, Sequence};
#[cfg(not(target_arch = "wasm32"))]
use crate::internal::snapshot::{routing_helper_scope, routing_parallelism, seed_parallelism};
use d2_rs_core::stable_sort::StableSort;
use std::collections::{BTreeMap, BTreeSet};
pub(super) type Budget<'a, 'b> = &'a OvgBuildBudget<'b>;
pub(super) fn check(budget: Budget<'_, '_>) -> Result<(), ()> {
    budget.check()
}
// Keep the constant one-unit charge in each scan. An outlined adapter would
// restore the per-step call even when reserve_work's ordinary path inlines.
#[inline(always)]
pub(super) fn step(budget: Budget<'_, '_>) -> Result<(), ()> {
    // ovgBuildGuard.step, whose ordinary units stay pending for the stage
    // aggregate until the build adds them.
    budget.step()
}
pub(super) fn rect(graph: &ArenaGraph, node: NodeId) -> Rect {
    Rect {
        origin: graph
            .position(node)
            .expect("runtime error: invalid memory address or nil pointer dereference"),
        size: graph.nodes[node.0 as usize].rect.size,
    }
}

// Go float keys coalesce signed zeros and never find a NaN, including the
// exact NaN that was inserted. Retain unreachable entries for map iteration.
pub(super) struct AxisMap<T> {
    /// Finite-key values in first-insertion slots. `order` is the Go key
    /// (bit-pattern) traversal order the tree map gave; `index` answers the
    /// per-candidate lookups without a tree walk.
    slots: Vec<(f64, T)>,
    order: BTreeMap<u64, usize>,
    index: crate::internal::FloatKeyHashMap<u64, usize>,
    nan: Vec<(f64, T)>,
}
impl<T> Default for AxisMap<T> {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            order: BTreeMap::new(),
            index: Default::default(),
            nan: Vec::new(),
        }
    }
}
impl<T: Default> AxisMap<T> {
    pub(super) fn entry(&mut self, value: f64) -> &mut T {
        if value.is_nan() {
            self.nan.push((value, T::default()));
            return &mut self.nan.last_mut().unwrap().1;
        }
        let key = super::go_float_map_key(value);
        let slot = match self.index.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => *entry.get(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let slot = self.slots.len();
                self.slots.push((value, T::default()));
                entry.insert(slot);
                self.order.insert(key, slot);
                slot
            }
        };
        let entry = &mut self.slots[slot];
        entry.0 = value; // Map assignment retains the latest signed-zero key.
        &mut entry.1
    }
    pub(super) fn get(&self, value: f64) -> Option<&T> {
        if value.is_nan() {
            None
        } else {
            self.index
                .get(&super::go_float_map_key(value))
                .map(|&slot| &self.slots[slot].1)
        }
    }
    pub(super) fn entries(&self) -> impl Iterator<Item = &(f64, T)> {
        self.order
            .values()
            .map(|&slot| &self.slots[slot])
            .chain(self.nan.iter())
    }
    fn entries_mut(&mut self) -> impl Iterator<Item = &mut (f64, T)> {
        let mut slots = self.slots.iter_mut().map(Some).collect::<Vec<_>>();
        let ordered = self
            .order
            .values()
            .map(|&slot| slots[slot].take().expect("one axis slot per key"))
            .collect::<Vec<_>>();
        ordered.into_iter().chain(self.nan.iter_mut())
    }
    pub(super) fn len(&self) -> usize {
        self.slots.len() + self.nan.len()
    }
}
fn sort(values: &mut [f64]) {
    values.stable_sort_by(|a, b| {
        if a.is_nan() {
            if b.is_nan() {
                std::cmp::Ordering::Equal
            } else {
                std::cmp::Ordering::Less
            }
        } else if b.is_nan() {
            std::cmp::Ordering::Greater
        } else {
            a.partial_cmp(b).unwrap()
        }
    });
}

fn fixed_ancestor(graph: &ArenaGraph, node: NodeId, budget: Budget<'_, '_>) -> Result<bool, ()> {
    let mut current = Some(node);
    while let Some(node) = current {
        step(budget)?;
        let owner = &graph.nodes[node.0 as usize];
        if owner.fixed_top_left.is_some() {
            return Ok(true);
        }
        match crate::internal::owner_placement::owner_owning_container(graph, node) {
            Ok(parent) => {
                current = parent;
                continue;
            }
            Err(crate::internal::shared_topology::OwnerTopologyError::UnboundVessel(_)) => {}
            Err(error) => panic!("routing owning container: {error:?}"),
        }
        current = if let Some(cluster) = owner
            .cluster
            .filter(|&i| graph.cluster_is_active(&graph.clusters[i]))
        {
            let group = &graph.clusters[cluster];
            if let Some(vessel) = graph
                .nodes
                .iter()
                .find(|n| n.tala_id == group.vessel_tala_id)
            {
                vessel.container
            } else if let Some(container) = graph
                .serialized_cluster_containers_by_tala
                .get(&group.vessel_tala_id)
            {
                container.and_then(|id| {
                    graph
                        .nodes
                        .iter()
                        .find(|n| n.tala_id == id)
                        .map(|n| n.input_id)
                })
            } else {
                group
                    .members
                    .first()
                    .and_then(|id| graph.nodes[id.0 as usize].container)
            }
        } else if let Some(sequence) = owner
            .sequence
            .filter(|&i| graph.sequence_is_active(&graph.sequences[i]))
        {
            graph.sequences[sequence].container
        } else {
            owner.container
        };
    }
    Ok(false)
}
pub(super) fn descendant(
    graph: &ArenaGraph,
    node: Option<NodeId>,
    ancestor: NodeId,
    budget: Budget<'_, '_>,
) -> Result<bool, ()> {
    descendant_optional(graph, node, Some(ancestor), budget)
}
pub(super) fn descendant_optional(
    graph: &ArenaGraph,
    mut node: Option<NodeId>,
    ancestor: Option<NodeId>,
    budget: Budget<'_, '_>,
) -> Result<bool, ()> {
    loop {
        step(budget)?;
        if node == ancestor {
            return Ok(true);
        }
        let Some(id) = node else {
            return Ok(ancestor.is_none());
        };
        let n = &graph.nodes[id.0 as usize];
        node = if let Some(container) = n.container {
            Some(container)
        } else if let Some(cluster) = group(graph, id, Cluster) {
            cluster.vessel(graph)
        } else if let Some(sequence) = group(graph, id, Sequence) {
            sequence.vessel(graph)
        } else {
            return Ok(ancestor.is_none());
        };
    }
}

#[derive(Clone, Debug)]
pub(super) struct FixedCache {
    graph: usize,
    nodes: Vec<NodeId>,
    overlaps: BTreeSet<NodeId>,
}
impl PortBuild {
    pub(super) fn fixed_overlaps(
        &mut self,
        graph: &ArenaGraph,
        nodes: &[NodeId],
        budget: Budget<'_, '_>,
    ) -> Result<BTreeSet<NodeId>, ()> {
        let identity = std::ptr::from_ref(graph) as usize;
        for entry in &self.fixed_cache {
            step(budget)?;
            let mut same = entry.nodes.len() == nodes.len();
            if same {
                for (a, b) in entry.nodes.iter().zip(nodes) {
                    step(budget)?;
                    if a != b {
                        same = false;
                        break;
                    }
                }
                if same {
                    check(budget)?;
                }
            } else {
                check(budget)?;
            }
            if entry.graph == identity && same {
                return Ok(entry.overlaps.clone());
            }
        }
        let mut fixed = Vec::new();
        for &node in nodes {
            step(budget)?;
            if fixed_ancestor(graph, node, budget)? {
                fixed.push(node);
            }
        }
        let mut overlaps = BTreeSet::new();
        for node in fixed {
            if overlaps.contains(&node) {
                continue;
            }
            for &other in nodes {
                step(budget)?;
                let a = descendant(graph, Some(node), other, budget)?;
                let b = descendant(graph, Some(other), node, budget)?;
                if node == other || a || b {
                    continue;
                }
                if rect(graph, node).overlaps(rect(graph, other)) {
                    overlaps.insert(node);
                    if fixed_ancestor(graph, other, budget)? {
                        overlaps.insert(other);
                    }
                    break;
                }
            }
        }
        self.fixed_cache.push(FixedCache {
            graph: identity,
            nodes: nodes.to_vec(),
            overlaps: overlaps.clone(),
        });
        Ok(overlaps)
    }

    pub(super) fn add_nodes_intersections(
        &mut self,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        let mut xs = AxisMap::<()>::default();
        let mut ys = AxisMap::<()>::default();
        for node in self.member_nodes() {
            step(budget)?;
            xs.entry(node.point().x);
            ys.entry(node.point().y);
        }
        self.add_intersections(graph, graph_nodes, xs, ys, budget)
    }

    pub(super) fn add_intersections(
        &mut self,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        xs: AxisMap<()>,
        ys: AxisMap<()>,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        check(budget)?;
        let count = xs
            .len()
            .checked_mul(ys.len())
            .and_then(|n| u64::try_from(n).ok())
            .ok_or(())?;
        budget.reserve_candidates(count)?;
        budget.reserve_work(count)?;
        let mut x_order = Vec::with_capacity(xs.len());
        for &(x, ()) in xs.entries() {
            check(budget)?;
            x_order.push(x);
        }
        budget.reserve_sort_work(x_order.len())?;
        sort(&mut x_order);
        let mut y_order = Vec::with_capacity(ys.len());
        for &(y, ()) in ys.entries() {
            check(budget)?;
            y_order.push(y);
        }
        budget.reserve_sort_work(y_order.len())?;
        sort(&mut y_order);
        let fixed = self.fixed_overlaps(graph, graph_nodes, budget)?;
        let index = PortIndex::new(self, graph, graph_nodes, &fixed, budget)?;
        let mut proximity = AxisMap::<Vec<NodeId>>::default();
        for &x in &x_order {
            step(budget)?;
            for &id in graph_nodes {
                step(budget)?;
                if graph.nodes[id.0 as usize].is_container {
                    continue;
                }
                let r = rect(graph, id);
                if r.origin.x - 20.0 <= x && r.right() + 20.0 >= x {
                    proximity.entry(x).push(id);
                }
            }
        }
        check(budget)?;
        if budget.counted_scans() {
            return self.add_intersection_candidates_counted(
                graph, &x_order, &y_order, &index, &proximity, budget,
            );
        }
        for x in x_order {
            check(budget)?;
            for &y in &y_order {
                check(budget)?;
                if index.too_close(x, y, budget)? {
                    continue;
                }
                step(budget)?;
                let point = Point { x, y };
                step(budget)?;
                let mut near = false;
                for &id in proximity.get(x).into_iter().flatten() {
                    step(budget)?;
                    let r = rect(graph, id);
                    if r.origin.x - 20.0 <= x
                        && x <= r.right() + 20.0
                        && r.origin.y - 20.0 <= y
                        && y <= r.bottom() + 20.0
                    {
                        near = true;
                        break;
                    }
                }
                if near {
                    continue;
                }
                if index.unobstructed(self, graph, point, 2, budget)? {
                    self.add_point(point, budget)?;
                }
            }
        }
        check(budget)
    }
}

impl PortBuild {
    /// ovg_fastpath.go addIntersectionCandidates: the candidate loop above
    /// with counted steps. Per candidate it evaluates tooClose, pointNear and
    /// hasUnobstructedLineToPorts in the same order with the same early exits,
    /// charges the steps the stepped loop charges with one step_n (before the
    /// candidate is added, the first mutation), and adds the point through the
    /// same add_point. Only used without a caller context, where the stepped
    /// loop's polls have no effect besides noticing a cancellation and
    /// nothing moves a node or port during the sweep.
    fn add_intersection_candidates_counted(
        &mut self,
        graph: &ArenaGraph,
        x_order: &[f64],
        y_order: &[f64],
        index: &PortIndex,
        proximity: &AxisMap<Vec<NodeId>>,
        budget: Budget<'_, '_>,
    ) -> Result<(), ()> {
        fn values<T>(map: &AxisMap<Vec<T>>, value: f64) -> &[T] {
            map.get(value).map_or(&[][..], Vec::as_slice)
        }
        let view = PortView::new(index, self, graph);
        let rows = y_order
            .iter()
            .map(|&y| (values(&index.x_by_y, y), values(&index.owners_by_y, y)))
            .collect::<Vec<_>>();
        let column = |x: f64, near: &mut Vec<Rect>| {
            near.clear();
            near.extend(values(proximity, x).iter().map(|&id| rect(graph, id)));
            (values(&index.y_by_x, x), values(&index.owners_by_x, x))
        };
        // Sequence identity is snapshotted on the view, so workers share its
        // tables and do not keep a per-node cache.
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(results) =
            evaluate_candidates_parallel(x_order, y_order, &rows, &view.parts(), &column)
        {
            let added = results.iter().map(|result| (result & 1) as usize).sum();
            self.reserve_intersection_nodes(added);
            for (i, &x) in x_order.iter().enumerate() {
                for (j, &y) in y_order.iter().enumerate() {
                    let result = results[i * y_order.len() + j];
                    budget.step_n(result >> 1)?;
                    if result & 1 != 0 {
                        self.add_point(Point { x, y }, budget)?;
                    }
                }
            }
            return check(budget);
        }
        let mut near = Vec::new();
        for &x in x_order {
            let (column_ys, column_owners) = column(x, &mut near);
            for (&y, &row) in y_order.iter().zip(&rows) {
                let (add, units) =
                    evaluate_candidate(x, y, column_ys, column_owners, row, &near, &view.parts());
                budget.step_n(units)?;
                if add {
                    self.add_point(Point { x, y }, budget)?;
                }
            }
        }
        check(budget)
    }
}

/// Go's ovgParallelCandidateThreshold: the number of intersection candidates
/// from which their evaluation is spread over workers.
#[cfg(not(target_arch = "wasm32"))]
const PARALLEL_CANDIDATE_THRESHOLD: usize = 20_000;

#[cfg(test)]
thread_local! {
    /// Tests lower the threshold (Go tests lower ovgParallelCandidateThreshold)
    /// and count the sweeps that took the parallel path.
    static TEST_PARALLEL: std::cell::Cell<(Option<usize>, usize)> =
        const { std::cell::Cell::new((None, 0)) };
}

#[cfg(not(target_arch = "wasm32"))]
fn parallel_candidate_threshold() -> usize {
    #[cfg(test)]
    if let (Some(threshold), _) = TEST_PARALLEL.with(std::cell::Cell::get) {
        return threshold;
    }
    PARALLEL_CANDIDATE_THRESHOLD
}

/// evaluateIntersectionCandidatesParallel: every candidate evaluated into a
/// table indexed column-major (`units << 1 | added`), with workers claiming
/// columns. The evaluations only read the port index, the port view and the
/// graph, none of which the candidate loop changes; the caller then charges
/// and adds in candidate order exactly as the sequential loop does. None when
/// the sweep is below the threshold or an evaluation panicked, in which case
/// the sequential loop runs (and panics where the stepped loop would).
#[cfg(not(target_arch = "wasm32"))]
fn evaluate_candidates_parallel<'a, C>(
    x_order: &[f64],
    y_order: &[f64],
    rows: &[(&[f64], &[usize])],
    parts: &PortViewParts<'_>,
    column: &C,
) -> Option<Vec<u64>>
where
    C: Fn(f64, &mut Vec<Rect>) -> (&'a [f64], &'a [usize]) + Sync,
{
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    // Retain Go's 20,000-candidate cutoff and eight-participant cap
    // (ovg_fastpath.go:335–370), with the seed worker evaluating columns too.
    let limit = seed_parallelism().min(8).min(x_order.len());
    if limit <= 1 || x_order.len().saturating_mul(y_order.len()) < parallel_candidate_threshold() {
        return None;
    }
    let workers = limit.min(routing_parallelism());
    if workers <= 1 {
        return None;
    }
    let results = (0..x_order.len() * y_order.len())
        .map(|_| AtomicU64::new(0))
        .collect::<Vec<_>>();
    let next = AtomicUsize::new(0);
    let panicked = AtomicBool::new(false);
    let work = || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut near = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= x_order.len() || panicked.load(Ordering::Relaxed) {
                    return;
                }
                let x = x_order[i];
                let (column_ys, column_owners) = column(x, &mut near);
                let out = &results[i * y_order.len()..(i + 1) * y_order.len()];
                for ((slot, &y), &row) in out.iter().zip(y_order).zip(rows) {
                    let (add, units) =
                        evaluate_candidate(x, y, column_ys, column_owners, row, &near, parts);
                    slot.store(units << 1 | u64::from(add), Ordering::Relaxed);
                }
            }
        }));
        if outcome.is_err() {
            panicked.store(true, Ordering::Relaxed);
        }
    };
    routing_helper_scope(|scope| {
        for _ in 1..workers {
            scope.spawn(|_| work());
        }
        work();
    });
    if panicked.load(Ordering::Relaxed) {
        return None;
    }
    #[cfg(test)]
    TEST_PARALLEL.with(|cell| cell.set((cell.get().0, cell.get().1 + 1)));
    Some(results.into_iter().map(AtomicU64::into_inner).collect())
}

/// evaluateIntersectionCandidate: tooClose, pointNear and
/// hasUnobstructedLineToPorts for the candidate (x, y) in the stepped order
/// with the same early exits, without the guard. Returns whether the
/// candidate is added and the steps the stepped loop charges before adding
/// it.
fn evaluate_candidate(
    x: f64,
    y: f64,
    column_ys: &[f64],
    column_owners: &[usize],
    (row_xs, row_owners): (&[f64], &[usize]),
    near: &[Rect],
    view: &PortViewParts<'_>,
) -> (bool, u64) {
    // portIndex.tooClose
    let (mut close, mut units) = coordinate_within_counted(row_xs, x);
    if !close {
        let more;
        (close, more) = coordinate_within_counted(column_ys, y);
        units += more;
    }
    if close {
        return (false, units);
    }
    // The candidate inspection step, then the proximity scan.
    units += 2;
    for r in near {
        units += 1;
        if r.origin.x - 20.0 <= x
            && x <= r.right() + 20.0
            && r.origin.y - 20.0 <= y
            && y <= r.bottom() + 20.0
        {
            return (false, units);
        }
    }
    let (unobstructed, more) =
        view.unobstructed_counted(Point { x, y }, column_owners, row_owners, 2);
    (unobstructed, units + more)
}

/// PortIndex::too_close's search without the guard: the same lower-bound
/// search and result, plus the steps it charges (one per iteration).
fn coordinate_within_counted(values: &[f64], coordinate: f64) -> (bool, u64) {
    let (mut low, mut high) = (0, values.len());
    let threshold = coordinate - 20.0;
    let mut units = 0;
    while low < high {
        units += 1;
        let mid = (low + high) / 2;
        if values[mid] < threshold {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    (
        low < values.len() && values[low] <= coordinate + 20.0,
        units,
    )
}

struct ViewOwner {
    /// Go's ovgPortViewOwner left/right/top/bottom: owner.TopLeft and size,
    /// read once when the view is built.
    left: f64,
    right: f64,
    top: f64,
    bottom: f64,
    id: NodeId,
    invisible: bool,
    /// Go's ovgPortViewOwner.sequence, snapshotted at construction.
    sequence: Option<super::ovg_groups::Group>,
    ports: std::ops::Range<usize>,
}

struct ViewPort {
    /// Go's ovgPortViewPort.x/y. Axis checks use these, not a point unwrap.
    x: f64,
    y: f64,
    /// Go's ovgPortViewPort.point, passed to the segment-box test.
    point: Point,
    /// Blocker lists (indexes into PortView::blockers) of the port's row and
    /// column; 0 is the absent list.
    horizontal: usize,
    vertical: usize,
}

struct ViewBlocker {
    id: NodeId,
    /// Go reads otherGNode.Sequence in the blocker loop. The sweep does not
    /// rebind groups, so the view stores that pointer identity once.
    sequence: Option<super::ovg_groups::Group>,
    segment_box: super::route_geometry::SegmentBox,
}

/// ovgPortView: resolves, once per sweep, the lookups that
/// PortIndex::unobstructed makes per candidate (each owner's ports in
/// ovg.Ports order with the blockers of both port axes, and the owner fields
/// the predicate reads). Valid while neither the ports nor the graph
/// geometry change, which holds during one counted sweep. Sequence identity
/// is part of that snapshot: Go stores owner.Sequence on the view and reads
/// the blocker's Sequence field, and neither changes during the sweep.
pub(super) struct PortView {
    owners: Vec<ViewOwner>,
    ports: Vec<ViewPort>,
    blockers: Vec<Vec<ViewBlocker>>,
}

impl PortView {
    pub(super) fn new(index: &PortIndex, build: &PortBuild, graph: &ArenaGraph) -> Self {
        let mut blockers = vec![Vec::new()];
        let mut horizontal_lists = crate::internal::FloatKeyHashMap::<u64, usize>::default();
        let mut vertical_lists = crate::internal::FloatKeyHashMap::<u64, usize>::default();
        let mut list = |map: &AxisMap<Vec<NodeId>>,
                        memo: &mut crate::internal::FloatKeyHashMap<u64, usize>,
                        value: f64|
         -> usize {
            if value.is_nan() {
                return 0;
            }
            *memo
                .entry(super::go_float_map_key(value))
                .or_insert_with(|| match map.get(value) {
                    None => 0,
                    Some(ids) => {
                        blockers.push(
                            ids.iter()
                                .map(|&id| ViewBlocker {
                                    id,
                                    sequence: group(graph, id, Sequence),
                                    segment_box: graph.position(id).map_or(
                                        super::route_geometry::SegmentBox::NEVER,
                                        |origin| {
                                            super::route_geometry::SegmentBox::new(Rect {
                                                origin,
                                                size: graph.nodes[id.0 as usize].rect.size,
                                            })
                                        },
                                    ),
                                })
                                .collect(),
                        );
                        blockers.len() - 1
                    }
                })
        };
        let mut owners = Vec::with_capacity(index.owners.len());
        let mut ports = Vec::new();
        for &owner in &index.owners {
            let start = ports.len();
            for node in build
                .ports
                .get(&owner)
                .map(PortList::nodes)
                .unwrap_or_default()
            {
                // Go reads port.X at view construction (ovg_node.go embeds
                // *geo.Point), so a nil port point panics here.
                let point = node
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .point_ref
                    .as_ref()
                    .expect("runtime error: invalid memory address or nil pointer dereference")
                    .get();
                ports.push(ViewPort {
                    x: point.x,
                    y: point.y,
                    point,
                    horizontal: list(&index.horizontal, &mut horizontal_lists, point.y),
                    vertical: list(&index.vertical, &mut vertical_lists, point.x),
                });
            }
            // Go reads owner.TopLeft.X at view construction and panics on nil.
            let position = graph
                .position(owner)
                .expect("runtime error: invalid memory address or nil pointer dereference");
            let size = graph.nodes[owner.0 as usize].rect.size;
            owners.push(ViewOwner {
                left: position.x,
                right: position.x + size.width,
                top: position.y,
                bottom: position.y + size.height,
                id: owner,
                invisible: graph.nodes[owner.0 as usize].is_invisible,
                sequence: group(graph, owner, Sequence),
                ports: start..ports.len(),
            });
        }
        let view = Self {
            owners,
            ports,
            blockers,
        };
        #[cfg(feature = "diagnostic-traces")]
        verify_resolved_port_view(graph, &view);
        view
    }

    /// The view's read-only tables, shareable between workers.
    pub(super) fn parts(&self) -> PortViewParts<'_> {
        PortViewParts {
            owners: &self.owners,
            ports: &self.ports,
            blockers: &self.blockers,
        }
    }

    /// PortIndex::unobstructed for `point` with aligned owner lists `by_x`
    /// and `by_y`, without the guard: the same owner merge, port order,
    /// filters, blocker order and early exits, plus the number of steps the
    /// stepped scan charges. Its polls are not counted; they charge nothing.
    pub(super) fn unobstructed_counted(
        &self,
        point: Point,
        by_x: &[usize],
        by_y: &[usize],
        required: usize,
    ) -> (bool, u64) {
        self.parts()
            .unobstructed_counted(point, by_x, by_y, required)
    }
}

/// `D2RS_VERIFY_PORT_VIEW=1` (diagnostic builds) re-reads owner edges and
/// sequence identity and asserts they match the view snapshot.
#[cfg(feature = "diagnostic-traces")]
fn verify_resolved_port_view(graph: &ArenaGraph, view: &PortView) {
    if !crate::internal::trace_env_enabled("D2RS_VERIFY_PORT_VIEW") {
        return;
    }
    let nil = "runtime error: invalid memory address or nil pointer dereference";
    for owner in &view.owners {
        let position = graph.position(owner.id).expect(nil);
        let size = graph.nodes[owner.id.0 as usize].rect.size;
        assert_eq!(
            owner.left.to_bits(),
            position.x.to_bits(),
            "D2RS_VERIFY_PORT_VIEW: owner left"
        );
        assert_eq!(
            owner.right.to_bits(),
            (position.x + size.width).to_bits(),
            "D2RS_VERIFY_PORT_VIEW: owner right"
        );
        assert_eq!(
            owner.top.to_bits(),
            position.y.to_bits(),
            "D2RS_VERIFY_PORT_VIEW: owner top"
        );
        assert_eq!(
            owner.bottom.to_bits(),
            (position.y + size.height).to_bits(),
            "D2RS_VERIFY_PORT_VIEW: owner bottom"
        );
        assert_eq!(
            owner.sequence,
            group(graph, owner.id, Sequence),
            "D2RS_VERIFY_PORT_VIEW: owner sequence"
        );
    }
    for list in &view.blockers {
        for blocker in list {
            assert_eq!(
                blocker.sequence,
                group(graph, blocker.id, Sequence),
                "D2RS_VERIFY_PORT_VIEW: blocker sequence"
            );
        }
    }
}

/// PortView's read-only tables.
pub(super) struct PortViewParts<'a> {
    owners: &'a [ViewOwner],
    ports: &'a [ViewPort],
    blockers: &'a [Vec<ViewBlocker>],
}

impl PortViewParts<'_> {
    /// PortView::unobstructed_counted. Axis checks and sequence identity use
    /// the snapshot fields, matching ovg_fastpath.go unobstructedCounted.
    fn unobstructed_counted(
        &self,
        point: Point,
        mut by_x: &[usize],
        mut by_y: &[usize],
        required: usize,
    ) -> (bool, u64) {
        let Self {
            owners,
            ports,
            blockers,
        } = self;
        let mut units = 0;
        let aligned = !by_x.is_empty() || !by_y.is_empty();
        let mut distinct = 0;
        let px = point.x;
        let py = point.y;
        loop {
            units += 1;
            if by_x.is_empty() && by_y.is_empty() {
                break;
            }
            let index = if by_y.is_empty() || (!by_x.is_empty() && by_x[0] < by_y[0]) {
                by_x[0]
            } else {
                by_y[0]
            };
            while by_x.first() == Some(&index) {
                units += 1;
                by_x = &by_x[1..];
            }
            while by_y.first() == Some(&index) {
                units += 1;
                by_y = &by_y[1..];
            }
            let owner = &owners[index];
            for port_view in &ports[owner.ports.clone()] {
                units += 1;
                if port_view.x != px && port_view.y != py {
                    continue;
                }
                if port_view.x == px && (port_view.x == owner.left || port_view.x == owner.right) {
                    continue;
                }
                if port_view.y == py && (port_view.y == owner.top || port_view.y == owner.bottom) {
                    continue;
                }
                let list = if port_view.x == px {
                    port_view.vertical
                } else {
                    port_view.horizontal
                };
                let mut direct = true;
                for blocker in &blockers[list] {
                    units += 1;
                    if owner.id == blocker.id || owner.invisible {
                        continue;
                    }
                    if owner.sequence.is_some() && owner.sequence == blocker.sequence {
                        continue;
                    }
                    if blocker.segment_box.intersects(port_view.point, point) {
                        direct = false;
                        break;
                    }
                }
                if direct {
                    distinct += 1;
                    if distinct == required {
                        return (true, units);
                    }
                    break;
                }
            }
        }
        (!aligned, units)
    }
}

#[derive(Default)]
pub(super) struct PortIndex {
    x_by_y: AxisMap<Vec<f64>>,
    y_by_x: AxisMap<Vec<f64>>,
    owners: Vec<NodeId>,
    owners_by_x: AxisMap<Vec<usize>>,
    owners_by_y: AxisMap<Vec<usize>>,
    vertical: AxisMap<Vec<NodeId>>,
    horizontal: AxisMap<Vec<NodeId>>,
}
impl PortIndex {
    /// The owner lists unobstructed() merges for `point`.
    pub(super) fn owners_at(&self, point: Point) -> (&[usize], &[usize]) {
        (
            self.owners_by_x.get(point.x).map_or(&[][..], Vec::as_slice),
            self.owners_by_y.get(point.y).map_or(&[][..], Vec::as_slice),
        )
    }
    pub(super) fn new(
        build: &PortBuild,
        graph: &ArenaGraph,
        graph_nodes: &[NodeId],
        fixed: &BTreeSet<NodeId>,
        budget: Budget<'_, '_>,
    ) -> Result<Self, ()> {
        let mut out = Self::default();
        for (&owner, ports) in build.ports.iter() {
            step(budget)?;
            let owner_index = out.owners.len();
            out.owners.push(owner);
            for &(index, _) in ports {
                step(budget)?;
                let Point { x, y } = build.nodes[index].point();
                out.x_by_y.entry(y).push(x);
                out.y_by_x.entry(x).push(y);
                out.owners_by_x.entry(x).push(owner_index);
                out.owners_by_y.entry(y).push(owner_index);
            }
        }
        for (_, values) in out.x_by_y.entries_mut().chain(out.y_by_x.entries_mut()) {
            budget.reserve_sort_work(values.len())?;
            sort(values);
        }
        for (owners, blockers, horizontal) in [
            (&out.owners_by_x, &mut out.vertical, false),
            (&out.owners_by_y, &mut out.horizontal, true),
        ] {
            for &(axis, _) in owners.entries() {
                step(budget)?;
                for &id in graph_nodes {
                    step(budget)?;
                    let n = &graph.nodes[id.0 as usize];
                    let Some(origin) = graph.position(id) else {
                        continue;
                    };
                    if n.is_container || fixed.contains(&id) {
                        continue;
                    }
                    let (start, end) = if horizontal {
                        (origin.y, origin.y + n.rect.size.height)
                    } else {
                        (origin.x, origin.x + n.rect.size.width)
                    };
                    // math.Min/Max propagate NaN; comparisons then reject it.
                    if !start.is_nan()
                        && !end.is_nan()
                        && start.min(end) <= axis
                        && axis <= start.max(end)
                    {
                        blockers.entry(axis).push(id);
                    }
                }
            }
        }
        Ok(out)
    }
    fn too_close(&self, x: f64, y: f64, budget: Budget<'_, '_>) -> Result<bool, ()> {
        fn within(values: &[f64], coordinate: f64, budget: Budget<'_, '_>) -> Result<bool, ()> {
            let (mut low, mut high) = (0, values.len());
            let threshold = coordinate - 20.0;
            while low < high {
                step(budget)?;
                let mid = (low + high) / 2;
                if values[mid] < threshold {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            let result = low < values.len() && values[low] <= coordinate + 20.0;
            check(budget)?;
            Ok(result)
        }
        if within(self.x_by_y.get(y).map_or(&[], Vec::as_slice), x, budget)? {
            return Ok(true);
        }
        within(self.y_by_x.get(x).map_or(&[], Vec::as_slice), y, budget)
    }
    pub(super) fn unobstructed(
        &self,
        build: &PortBuild,
        graph: &ArenaGraph,
        point: Point,
        required: usize,
        budget: Budget<'_, '_>,
    ) -> Result<bool, ()> {
        self.unobstructed_with_point(build, graph, || Some(point), required, budget)
    }

    fn unobstructed_with_point(
        &self,
        build: &PortBuild,
        graph: &ArenaGraph,
        get_point: impl Fn() -> Option<Point>,
        required: usize,
        budget: Budget<'_, '_>,
    ) -> Result<bool, ()> {
        check(budget)?;
        let point =
            get_point().expect("runtime error: invalid memory address or nil pointer dereference");
        let mut by_x = self.owners_by_x.get(point.x).map_or(&[][..], Vec::as_slice);
        let mut by_y = self.owners_by_y.get(point.y).map_or(&[][..], Vec::as_slice);
        let aligned = !by_x.is_empty() || !by_y.is_empty();
        let mut distinct = 0;
        loop {
            step(budget)?;
            if by_x.is_empty() && by_y.is_empty() {
                break;
            }
            let index = if by_y.is_empty() || (!by_x.is_empty() && by_x[0] < by_y[0]) {
                by_x[0]
            } else {
                by_y[0]
            };
            while by_x.first() == Some(&index) {
                step(budget)?;
                by_x = &by_x[1..];
            }
            while by_y.first() == Some(&index) {
                step(budget)?;
                by_y = &by_y[1..];
            }
            let owner = self.owners[index];
            let owner_node = &graph.nodes[owner.0 as usize];
            // Source map lookup yields a nil slice when this indexed owner
            // has since been removed. Keep the captured alignment inventory,
            // but walk the current entry (including an absent/empty one).
            let ports = build
                .ports
                .get(&owner)
                .map(PortList::nodes)
                .unwrap_or_default();
            for node in ports {
                step(budget)?;
                let port = node
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .point();
                let point = get_point()
                    .expect("runtime error: invalid memory address or nil pointer dereference");
                if port.x != point.x && port.y != point.y {
                    continue;
                }
                let r = rect(graph, owner);
                if port.x == point.x && (port.x == r.origin.x || port.x == r.right()) {
                    continue;
                }
                if port.y == point.y && (port.y == r.origin.y || port.y == r.bottom()) {
                    continue;
                }
                let blockers = if port.x == point.x {
                    self.vertical.get(port.x)
                } else {
                    self.horizontal.get(port.y)
                };
                let mut direct = true;
                for &other in blockers.into_iter().flatten() {
                    step(budget)?;
                    if owner == other || owner_node.is_invisible {
                        continue;
                    }
                    if let Some(sequence) = group(graph, owner, Sequence)
                        && Some(sequence) == group(graph, other, Sequence)
                    {
                        continue;
                    }
                    let Some(origin) = graph.position(other) else {
                        continue;
                    };
                    // Source passes portNode.Point after the blocker callback.
                    // The earlier alignment/boundary reads cannot substitute
                    // for this live reference. A late nil point is accepted by
                    // layoutgraph.segmentIntersectsBox and does not obstruct.
                    let live_port = node
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .point_ref
                        .as_ref()
                        .map(|p| p.get());
                    let live_query = get_point();
                    let blocked = match (live_port, live_query) {
                        (Some(live_port), Some(live_query)) => {
                            super::route_geometry::recovered_segment_intersects_box(
                                live_port,
                                live_query,
                                Rect {
                                    origin,
                                    size: graph.nodes[other.0 as usize].rect.size,
                                },
                            )
                        }
                        _ => false,
                    };
                    if blocked {
                        direct = false;
                        break;
                    }
                }
                if direct {
                    distinct += 1;
                    if distinct == required {
                        return Ok(true);
                    }
                    break;
                }
            }
        }
        check(budget)?;
        Ok(!aligned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::limits::{Context, ContextError};
    use std::cell::Cell;
    struct Caller {
        polls: Cell<u64>,
        cancel_at: u64,
    }
    impl Context for Caller {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<ContextError> {
            let poll = self.polls.get() + 1;
            self.polls.set(poll);
            (self.cancel_at != 0 && poll >= self.cancel_at).then_some(ContextError::Cancelled)
        }
    }
    fn graph(size: f64, origin: Point) -> ArenaGraph {
        let input = serde_json::json!({"nodes":[
            {"id":1,"width":size,"height":size,"topLeft":{"x":0,"y":0}},
            {"id":2,"width":size,"height":size,"topLeft":{"x":origin.x,"y":origin.y}}
        ],"edges":[{"id":11,"from":1,"to":2,"points":[]}],"containers":{"0":[1,2]}});
        ArenaGraph::from_input(
            &crate::graphjson::graphjson_to_graph(&serde_json::to_vec(&input).unwrap()).unwrap(),
        )
    }
    #[test]
    fn coincident_ports_charge_one_cartesian_candidate_and_no_extra_allocation() {
        // Independent pinned-source observer: 24 ports share one OVG node.
        let graph = graph(0.0, Point { x: 0.0, y: 0.0 });
        let caller = Caller {
            polls: Cell::new(0),
            cancel_at: 0,
        };
        let budget = OvgBuildBudget::with_context(&caller);
        budget.check().unwrap();
        let mut build = PortBuild::default();
        let nodes = graph.graph_node_order();
        build.add_ports(&graph, &nodes, &budget).unwrap();
        build
            .add_nodes_intersections(&graph, &nodes, &budget)
            .unwrap();
        assert_eq!(build.nodes.len(), 1);
        assert_eq!(budget.observed_resources(), [354, 1, 0, 1]);
        assert_eq!(caller.polls.get(), 132);
    }
    #[test]
    fn proximity_index_keeps_live_owner_positions_after_construction() {
        // A position changed by a caller callback must affect the geometry
        // query without changing which node identities the index retained.
        let mut graph = graph(40.0, Point { x: 200.0, y: 120.0 });
        graph.materialize_owner_node_point(NodeId(0)).unwrap();
        let point = graph
            .owner_node_point(NodeId(0))
            .unwrap()
            .shared_point()
            .unwrap();
        let nodes = graph.graph_node_order();
        let mut build = PortBuild::default();
        build
            .add_ports(
                &graph,
                &nodes,
                &super::super::route_search_guard::OvgBuildBudget::new(),
            )
            .unwrap();
        let index = PortIndex::new(
            &build,
            &graph,
            &nodes,
            &BTreeSet::new(),
            &super::super::route_search_guard::OvgBuildBudget::new(),
        )
        .unwrap();
        assert!(index.vertical.get(10.0).unwrap().contains(&NodeId(0)));
        assert!(
            !index
                .unobstructed(
                    &build,
                    &graph,
                    Point { x: 0.0, y: 130.0 },
                    2,
                    &super::super::route_search_guard::OvgBuildBudget::new()
                )
                .unwrap()
        );
        point.set(Point {
            x: 1000.0,
            y: 1000.0,
        });
        assert_eq!(rect(&graph, NodeId(0)).origin, point.get());
        // Alignment is against the original ports, while the boundary
        // rejection and clipping read the now-moved owner.
        assert!(
            index
                .unobstructed(
                    &build,
                    &graph,
                    Point { x: 0.0, y: 130.0 },
                    2,
                    &super::super::route_search_guard::OvgBuildBudget::new()
                )
                .unwrap()
        );
    }
    /// The counted candidate sweep charges exactly what the stepped sweep
    /// charges (work, nodes, candidates and the stage aggregate), adds the
    /// same points in the same order, and fails at the same unit with the
    /// same counts left behind, across both 1024-unit poll boundaries.
    #[test]
    fn counted_intersection_sweep_matches_the_stepped_sweep() {
        use super::super::route_search_guard::{MAX_OVG_WORK_UNITS, RouteStageWork};
        let mut nodes = Vec::new();
        let mut members = Vec::new();
        for (i, (x, y, w, h)) in [
            (0.0, 0.0, 40.0, 40.0),
            (200.0, 120.0, 40.0, 60.0),
            (90.0, 300.0, 80.0, 40.0),
            (320.0, 0.0, 40.0, 40.0),
            (100.0, 140.0, 60.0, 30.0),
            (320.0, 260.0, 20.0, 80.0),
        ]
        .into_iter()
        .enumerate()
        {
            nodes.push(serde_json::json!({"id":i+1,"width":w,"height":h,"topLeft":{"x":x,"y":y}}));
            members.push(i + 1);
        }
        let input = serde_json::json!({"nodes":nodes,"edges":[
            {"id":11,"from":1,"to":2,"points":[]},
            {"id":12,"from":3,"to":4,"points":[]},
            {"id":13,"from":5,"to":6,"points":[]},
            {"id":14,"from":1,"to":6,"points":[]}
        ],"containers":{"0":members}});
        let graph = ArenaGraph::from_input(
            &crate::graphjson::graphjson_to_graph(&serde_json::to_vec(&input).unwrap()).unwrap(),
        );
        let run = |counted: bool, work: u64, aggregate_used: u64, aggregate_limit: u64| {
            let token = d2_rs_core::CancellationToken::new();
            crate::internal::with_cancellation(Some(&token), || {
                let aggregate = RouteStageWork::new(aggregate_limit);
                aggregate.reserve(aggregate_used).unwrap();
                let budget = OvgBuildBudget::for_current_scope(Some(aggregate.clone()));
                let nodes = graph.graph_node_order();
                let mut build = PortBuild::default();
                build
                    .add_ports(&graph, &nodes, &OvgBuildBudget::new())
                    .unwrap();
                budget.set_work_for_test(work);
                if !counted {
                    budget.force_stepped_scans();
                }
                let result = build.add_nodes_intersections(&graph, &nodes, &budget);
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
        assert!(clean.4.len() > 24, "the sweep adds intersections");
        let total = clean.1[0];
        assert!(total > 3000, "the sweep crosses several poll boundaries");
        let mut cases = Vec::new();
        for work in [0, 1, 1000, 1023, 1024, 4095, 5000] {
            for aggregate_used in [0, 1, 511, 1023, 1024, 3000] {
                cases.push((work, aggregate_used, unlimited));
            }
        }
        // Failures part-way through the sweep, on the work limit and on
        // the aggregate limit, at and off a stride boundary.
        for offset in [total / 2, total / 3 + 1, 1] {
            cases.push((MAX_OVG_WORK_UNITS - offset, 0, unlimited));
            cases.push((7, 1000, 1000 + offset));
            cases.push((1024, 1024, 1024 + offset));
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
            // The same sweep with its candidates evaluated on workers.
            TEST_PARALLEL.with(|cell| cell.set((Some(0), cell.get().1)));
            let parallel = run(true, work, aggregate_used, aggregate_limit);
            TEST_PARALLEL.with(|cell| cell.set((None, cell.get().1)));
            assert_eq!(
                stepped, parallel,
                "parallel: work {work}, aggregate {aggregate_used}/{aggregate_limit}"
            );
        }
        assert_eq!(failures, 9, "every limit case fails part-way");
        #[cfg(not(target_arch = "wasm32"))]
        if routing_parallelism() > 1 {
            assert!(
                TEST_PARALLEL.with(std::cell::Cell::get).1 > 0,
                "a parallel sweep ran"
            );
        }
    }
    #[test]
    fn float_axis_maps_keep_nan_entries_unfindable_and_last_zero_sign() {
        let mut map = AxisMap::<Vec<usize>>::default();
        map.entry(-0.0).push(1);
        map.entry(0.0).push(2);
        map.entry(f64::NAN).push(3);
        map.entry(f64::NAN).push(4);
        assert_eq!(map.len(), 3);
        assert_eq!(map.get(-0.0).unwrap(), &[1, 2]);
        assert_eq!(map.entries().next().unwrap().0.to_bits(), 0);
        assert!(map.get(f64::NAN).is_none());
    }
    #[test]
    fn separated_and_negative_boxes_reserve_each_accepted_intersection_once() {
        // Four unmodified Go observer repetitions agree on these inventories.
        for (size, work, polls) in [(40.0, 2024, 2207), (-40.0, 1984, 2167)] {
            let graph = graph(size, Point { x: 200.0, y: 120.0 });
            let caller = Caller {
                polls: Cell::new(0),
                cancel_at: 0,
            };
            let budget = OvgBuildBudget::with_context(&caller);
            budget.check().unwrap();
            let mut build = PortBuild::default();
            let nodes = graph.graph_node_order();
            build.add_ports(&graph, &nodes, &budget).unwrap();
            assert_eq!(build.nodes.len(), 24);
            build
                .add_nodes_intersections(&graph, &nodes, &budget)
                .unwrap();
            assert_eq!(build.nodes.len(), 42);
            assert_eq!(budget.observed_resources(), [work, 42, 0, 100]);
            assert_eq!(caller.polls.get(), polls);
        }
    }
}
