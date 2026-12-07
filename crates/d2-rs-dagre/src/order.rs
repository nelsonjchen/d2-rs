// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Derived from Dagro v0.2.1 / Dagre ordering, distributed under the MIT License.
// Copyright (c) 2012-2014 Chris Pettitt
// Copyright (c) 2026 Dagro contributors
// The applicable MIT permission notice is in the repository root's THIRD_PARTY_NOTICES.md.

//! Compound ordering translated from Dagro's order*.go and typed_order.go.
//!
//! Layer graphs retain their child insertion order across sweeps. A compound
//! is sorted recursively and expanded only after sibling conflicts have been
//! resolved, so its border pair encloses every descendant on the layer.

use super::BkNeighbors;
#[cfg(feature = "diagnostic-traces")]
use super::diagnostics;
use d2_rs_core::id_hash::{IdHashMap, IdHashSet};
use d2_rs_core::stable_sort::StableSort;
use d2_rs_core::{Graph, NodeId};
use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

#[derive(Clone, Debug, Default)]
pub(super) struct Entry {
    nodes: Vec<NodeId>,
    index: usize,
    barycenter: Option<f64>,
    weight: f64,
}

impl Entry {
    /// A barycenter entry for one layer-graph node at child position `index`.
    pub(super) fn leaf(node: NodeId, index: usize, barycenter: Option<f64>, weight: f64) -> Self {
        Self {
            nodes: vec![node],
            index,
            barycenter,
            weight,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct OrderResult {
    pub(super) nodes: Vec<NodeId>,
    barycenter: Option<f64>,
    weight: f64,
    pub(super) used_bias: bool,
}

// The maps are lookup-only: the sweeps read one node's children, incoming
// edges or border pair, and never range over a map.
#[derive(Default)]
struct LayerGraph {
    children: IdHashMap<Option<NodeId>, Vec<NodeId>>,
    parents: LayerParents,
    incoming: IdHashMap<NodeId, Vec<(NodeId, f64)>>,
    borders: IdHashMap<NodeId, (NodeId, NodeId)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum OrderGap {
    #[error(
        "dagro: layout failed: dagre fails on this input: it sets {0:?} on a node missing from a layer"
    )]
    MissingPosition(&'static str),
    #[error("not possible to find intersection inside of the rectangle")]
    Intersection,
}

// Layer topology is fixed during Dagro's ordering sweeps. Resolve Graph.Parent
// links to compact slots once so an ancestor walk does not look up every link
// again for every leaf and sweep. Synthetic NodeIds can be sparse.
#[derive(Default)]
struct LayerParents {
    indices: IdHashMap<NodeId, usize>,
    links: Vec<(NodeId, Option<NonZeroUsize>)>,
}

impl LayerParents {
    fn slot(&mut self, node: NodeId) -> usize {
        *self.indices.entry(node).or_insert_with(|| {
            let index = self.links.len();
            self.links.push((node, None));
            index
        })
    }

    fn insert(&mut self, node: NodeId, parent: Option<NodeId>) {
        let index = self.slot(node);
        // One-based links keep None in one word alongside the node ID.
        let parent = parent.map(|id| {
            NonZeroUsize::new(self.slot(id) + 1).expect("parent slot fits an allocated vector")
        });
        self.links[index].1 = parent;
    }

    fn parent(&self, node: NodeId) -> Option<usize> {
        self.indices
            .get(&node)
            .and_then(|&index| self.links[index].1)
            .map(|index| index.get() - 1)
    }
}

/// Apply Dagro's recursive compound sweeps to the initialized leaf layers.
/// `dummy_meta` contains ordinary `dummy="edge"` nodes only; Dagro's
/// `sortSubgraph` excludes `edge-label` nodes from reversed-edge pairing.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
pub(super) fn order_compounds(
    graph: &Graph,
    layers: &mut [Vec<NodeId>],
    ranks: &BTreeMap<NodeId, usize>,
    edges: &[(NodeId, NodeId)],
    all_nodes: &[NodeId],
    owners: &BTreeMap<NodeId, NodeId>,
    side: &BTreeMap<NodeId, bool>,
    dummy_meta: &BTreeMap<NodeId, (NodeId, NodeId, bool)>,
    intersection_fails: impl FnOnce(&IdHashSet<NodeId>) -> bool,
) -> Result<(), OrderGap> {
    if layers.is_empty() {
        return Ok(());
    }
    #[cfg(feature = "diagnostic-traces")]
    let capture_noop_sweeps = std::env::var_os("DAGRE_ORDER_TRACE").is_some();
    #[cfg(not(feature = "diagnostic-traces"))]
    let capture_noop_sweeps = false;
    if layers.len() < 2 && !capture_noop_sweeps {
        return Ok(());
    }
    #[cfg(feature = "diagnostic-traces")]
    {
        diagnostics::compound_order_nodes(all_nodes, graph);
        diagnostics::compound_order_layers("init", -1, None, layers, all_nodes);
    }
    let compounds = owners.values().copied().collect::<BTreeSet<_>>();
    let parent_of = |id: NodeId| {
        if let Some(owner) = owners.get(&id) {
            return Some(*owner);
        }
        let mut parent = graph.node(id).and_then(|node| node.parent);
        while let Some(id) = parent {
            if compounds.contains(&id) {
                return Some(id);
            }
            parent = graph.node(id).and_then(|node| node.parent);
        }
        None
    };
    // Graph.Parent is immutable during ordering. Resolve it once for every
    // registered or ranked node, including compounds that span many layers.
    let mut parents =
        IdHashMap::with_capacity_and_hasher(all_nodes.len() + compounds.len(), Default::default());
    for &id in all_nodes.iter().chain(ranks.keys()).chain(compounds.iter()) {
        parents.entry(id).or_insert_with(|| parent_of(id));
    }
    let parent_of = |id: NodeId| parents.get(&id).copied().flatten();
    let mut intervals = BTreeMap::<NodeId, (usize, usize)>::new();
    for (&id, &rank) in ranks {
        if let Some(id) = parent_of(id) {
            intervals
                .entry(id)
                .and_modify(|range| {
                    range.0 = range.0.min(rank);
                    range.1 = range.1.max(rank);
                })
                .or_insert((rank, rank));
        }
    }
    // Dagro buildLayerNodeBuckets reads each compound's inclusive minRank /
    // maxRank. Fold descendant ranges into their parents from the leaves up,
    // rather than walking every ranked node's entire ancestor chain. Min/max
    // are associative, so each compound link only needs to be visited once.
    let mut pending = compounds
        .iter()
        .map(|&id| (id, 0usize))
        .collect::<IdHashMap<_, _>>();
    for &id in &compounds {
        if let Some(parent) = parent_of(id) {
            *pending.get_mut(&parent).expect("parent is a compound") += 1;
        }
    }
    let mut ready = compounds
        .iter()
        .copied()
        .filter(|id| pending[id] == 0)
        .collect::<Vec<_>>();
    while let Some(id) = ready.pop() {
        if let Some(parent) = parent_of(id) {
            if let Some((min, max)) = intervals.get(&id).copied() {
                intervals
                    .entry(parent)
                    .and_modify(|range| {
                        range.0 = range.0.min(min);
                        range.1 = range.1.max(max);
                    })
                    .or_insert((min, max));
            }
            let remaining = pending.get_mut(&parent).expect("parent is a compound");
            *remaining -= 1;
            if *remaining == 0 {
                ready.push(parent);
            }
        }
    }
    drop(pending);
    // D2's ObjectMapper assigns original objects decimal IDs in registration
    // order. Thus `all_nodes` (original IDs, then generated nodes in creation
    // order) already matches Graphlib's JavaScript property-key enumeration.
    // Authored external_id strings do not participate in this ordering.
    // Dagro order.go buildLayerNodeBuckets visits nodes once in registration
    // order and appends each to its rank and inclusive compound interval.
    let mut layer_nodes = vec![Vec::new(); layers.len()];
    for &id in all_nodes {
        let node_rank = ranks.get(&id).copied();
        if let Some(rank) = node_rank.and_then(|rank| layer_nodes.get_mut(rank)) {
            rank.push(id);
        }
        if let Some(&(min, max)) = intervals.get(&id) {
            for rank in min..=max.min(layers.len() - 1) {
                if Some(rank) != node_rank {
                    layer_nodes[rank].push(id);
                }
            }
        }
    }
    // buildLayerGraphNodes reads InEdges/OutEdges for each node. These
    // lookup-only indexes retain the full edge list's encounter order.
    let predecessors = BkNeighbors::predecessors(edges);
    let successors = BkNeighbors::successors(edges);
    let build = |rank: usize, down: bool| {
        let mut layer = LayerGraph::default();
        let incident = if down { &predecessors } else { &successors };
        for &id in &layer_nodes[rank] {
            let parent = parent_of(id);
            layer.parents.insert(id, parent);
            layer.children.entry(parent).or_default().push(id);
            for &neighbor in incident.get(id) {
                // buildLayerGraph collapses parallel edges in encounter
                // order, accumulating their weights on the first edge.
                let incoming = layer.incoming.entry(id).or_default();
                if let Some((_, weight)) = incoming.iter_mut().find(|(node, _)| *node == neighbor) {
                    *weight += 1.0;
                } else {
                    incoming.push((neighbor, 1.0));
                }
            }
        }
        for &id in &layer_nodes[rank] {
            if !compounds.contains(&id) {
                continue;
            }
            let children = layer
                .children
                .get(&Some(id))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let left = children
                .iter()
                .copied()
                .find(|id| side.get(id) == Some(&true));
            let right = children
                .iter()
                .copied()
                .find(|id| side.get(id) == Some(&false));
            if let (Some(left), Some(right)) = (left, right) {
                layer.borders.insert(id, (left, right));
            }
        }
        layer
    };
    let down = (1..layers.len())
        .map(|rank| build(rank, true))
        .collect::<Vec<_>>();
    let up = (0..layers.len() - 1)
        .rev()
        .map(|rank| build(rank, false))
        .collect::<Vec<_>>();
    drop(parents);
    let sweeps = CompoundSweeps {
        up,
        down,
        ranked: all_nodes
            .iter()
            .filter_map(|id| ranks.get(id).map(|&rank| (rank, *id)))
            .collect(),
        successors,
        dummy_meta,
        #[cfg(feature = "diagnostic-traces")]
        all_nodes,
    };
    let best = match sweeps.run(layers, false) {
        Ok((best, true)) => best,
        Ok((best, false)) => {
            let placed = best.iter().flatten().flatten().copied().collect();
            if intersection_fails(&placed) {
                sweeps.repair(layers, OrderGap::Intersection)?
            } else {
                best
            }
        }
        Err(original) => sweeps.repair(layers, original)?,
    };
    for (layer, ordered) in layers.iter_mut().zip(best) {
        layer.clear();
        layer.extend(ordered.into_iter().flatten());
    }
    Ok(())
}

type LayerMatrix = Vec<Vec<Option<NodeId>>>;

struct CompoundSweeps<'a> {
    up: Vec<LayerGraph>,
    down: Vec<LayerGraph>,
    ranked: Vec<(usize, NodeId)>,
    successors: BkNeighbors,
    dummy_meta: &'a BTreeMap<NodeId, (NodeId, NodeId, bool)>,
    #[cfg(feature = "diagnostic-traces")]
    all_nodes: &'a [NodeId],
}

impl CompoundSweeps<'_> {
    fn repair(&self, init: &[Vec<NodeId>], original: OrderGap) -> Result<LayerMatrix, OrderGap> {
        match self.run(init, true) {
            Ok((best, true)) => Ok(best),
            _ => Err(original),
        }
    }

    fn fill_matrix(&self, positions: &IdHashMap<NodeId, usize>, matrix: &mut LayerMatrix) {
        for layer in matrix.iter_mut() {
            layer.clear();
        }
        for &(rank, id) in &self.ranked {
            let Some(&position) = positions.get(&id) else {
                continue;
            };
            let layer = &mut matrix[rank];
            if layer.len() <= position {
                layer.resize(position + 1, None);
            }
            // The later node in Dagro's registration order owns a shared position.
            layer[position] = Some(id);
        }
    }

    fn run(&self, init: &[Vec<NodeId>], takeover: bool) -> Result<(LayerMatrix, bool), OrderGap> {
        let mut positions =
            IdHashMap::with_capacity_and_hasher(self.ranked.len(), Default::default());
        for layer in init {
            positions.extend(layer.iter().enumerate().map(|(index, id)| (*id, index)));
        }
        let mut best = vec![Vec::new(); init.len()];
        let mut matrix = vec![Vec::new(); init.len()];
        let mut constraints = SubgraphConstraints::default();
        let mut best_crossings = usize::MAX;
        let mut last_best = 0;
        let mut iteration = 0;
        while last_best < 4 {
            let layer_graphs = if iteration % 2 == 1 {
                &self.down
            } else {
                &self.up
            };
            let switch_bias = iteration % 4 >= 2;
            let mut bias_right = true;
            constraints.clear();
            for layer in layer_graphs {
                let sorted = sort_subgraph(
                    layer,
                    None,
                    &constraints,
                    &positions,
                    bias_right,
                    self.dummy_meta,
                    takeover,
                );
                if switch_bias && sorted.used_bias {
                    bias_right = !bias_right;
                }
                positions.extend(
                    sorted
                        .nodes
                        .iter()
                        .enumerate()
                        .map(|(index, id)| (*id, index)),
                );
                add_subgraph_constraints(layer, &mut constraints, &sorted.nodes);
            }
            self.fill_matrix(&positions, &mut matrix);
            let crossings = count_crossings(&matrix, &self.successors, |id| *id, true);
            #[cfg(feature = "diagnostic-traces")]
            diagnostics::compound_order_layers(
                if takeover { "retry" } else { "sweep" },
                iteration as isize,
                Some(crossings),
                &matrix,
                self.all_nodes,
            );
            if crossings < best_crossings {
                last_best = 0;
            }
            if crossings <= best_crossings {
                best_crossings = crossings;
                best.clone_from_slice(&matrix);
            }
            iteration += 1;
            last_best += 1;
        }
        if best.iter().flatten().any(Option::is_none) {
            // assignOrder is the first consumer of the best matrix.
            return Err(OrderGap::MissingPosition("order"));
        }
        #[cfg(feature = "diagnostic-traces")]
        diagnostics::compound_order_layers("best", -1, Some(best_crossings), &best, self.all_nodes);
        if best.iter().map(Vec::len).sum::<usize>() == positions.len() {
            return Ok((best, true));
        }
        // A node overwritten in the matrix still carries its stale position.
        for layer in &best {
            positions.extend(
                layer
                    .iter()
                    .enumerate()
                    .filter_map(|(index, id)| Some(((*id)?, index))),
            );
        }
        self.fill_matrix(&positions, &mut matrix);
        if matrix.iter().flatten().any(Option::is_none) {
            // insertSelfEdges reads the rebuilt matrix after assignOrder.
            return Err(OrderGap::MissingPosition("rank"));
        }
        let complete = matrix.iter().map(Vec::len).sum::<usize>() == positions.len();
        Ok((matrix, complete))
    }
}

fn barycenter(layer: &LayerGraph, node: NodeId, positions: &IdHashMap<NodeId, usize>) -> Entry {
    let mut entry = Entry {
        nodes: vec![node],
        index: 0,
        barycenter: None,
        weight: 0.0,
    };
    if let Some(incoming) = layer.incoming.get(&node).filter(|edges| !edges.is_empty()) {
        let mut sum = 0.0;
        for &(source, weight) in incoming {
            sum += weight * positions.get(&source).copied().unwrap_or(0) as f64;
            entry.weight += weight;
        }
        entry.barycenter = Some(sum / entry.weight);
    }
    entry
}

fn sort_subgraph<C: ConstraintGraph + ?Sized>(
    layer: &LayerGraph,
    parent: Option<NodeId>,
    constraints: &C,
    positions: &IdHashMap<NodeId, usize>,
    bias_right: bool,
    dummy_meta: &BTreeMap<NodeId, (NodeId, NodeId, bool)>,
    takeover: bool,
) -> OrderResult {
    let borders = parent.and_then(|id| layer.borders.get(&id)).copied();
    let movable = layer
        .children
        .get(&parent)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let mut subgraphs = IdHashMap::default();
    let mut entries = Vec::with_capacity(movable.len());
    for &node in movable {
        if borders.is_some_and(|(left, right)| node == left || node == right) {
            continue;
        }
        let mut entry = barycenter(layer, node, positions);
        entry.index = entries.len();
        if layer
            .children
            .get(&Some(node))
            .is_some_and(|children| !children.is_empty())
        {
            let result = sort_subgraph(
                layer,
                Some(node),
                constraints,
                positions,
                bias_right,
                dummy_meta,
                takeover,
            );
            if let Some(other) = result.barycenter {
                if let Some(current) = entry.barycenter {
                    entry.barycenter = Some(
                        (current * entry.weight + other * result.weight)
                            / (entry.weight + result.weight),
                    );
                    entry.weight += result.weight;
                } else {
                    entry.barycenter = Some(other);
                    entry.weight = result.weight;
                }
            }
            subgraphs.insert(node, result);
        }
        entries.push(entry);
    }
    let mut entries = resolve_conflicts(entries, constraints, takeover);
    for entry in &mut entries {
        if subgraphs.is_empty() {
            break;
        }
        entry.nodes = entry
            .nodes
            .drain(..)
            .flat_map(|node| {
                subgraphs
                    .remove(&node)
                    .map(|result| result.nodes)
                    .unwrap_or_else(|| vec![node])
            })
            .collect();
    }
    let (pairs, used_bias) = pair_reversed_dummies(&mut entries, dummy_meta);
    let mut result = sort_entries(entries, pairs, bias_right);
    result.used_bias = used_bias;
    if let Some((left, right)) = borders {
        result.nodes.insert(0, left);
        result.nodes.push(right);
        if let Some(&(left_pred, _)) = layer.incoming.get(&left).and_then(|edges| edges.first()) {
            let right_pred = layer
                .incoming
                .get(&right)
                .and_then(|edges| edges.first())
                .map(|&(id, _)| id);
            let sum = result.barycenter.unwrap_or(0.0) * result.weight
                + positions.get(&left_pred).copied().unwrap_or(0) as f64
                + right_pred
                    .and_then(|id| positions.get(&id))
                    .copied()
                    .unwrap_or(0) as f64;
            result.barycenter = Some(sum / (result.weight + 2.0));
            result.weight += 2.0;
        }
    }
    result
}

/// Dagro sortSubgraph for a layer graph whose root children are all leaves,
/// as in a graph without compounds. addSubgraphConstraints then never records
/// a constraint, so resolveConflicts only reverses the entries (its source
/// stack pops the last entry first) and no subgraph is expanded. `entries`
/// are in layer-graph child order, with `index` set to that position.
pub(super) fn sort_leaf_layer(
    mut entries: Vec<Entry>,
    bias_right: bool,
    dummy_meta: &BTreeMap<NodeId, (NodeId, NodeId, bool)>,
) -> OrderResult {
    entries.reverse();
    let (pairs, used_bias) = pair_reversed_dummies(&mut entries, dummy_meta);
    let mut result = sort_entries(entries, pairs, bias_right);
    result.used_bias = used_bias;
    result
}

/// Dagro sortSubgraph's pairwise scan over the conflict-resolved entries
/// (order_sort_subgraph.go, the `reversedPairs` loop). Two entries with the
/// same truthy barycenter either form a forward/reversed pair of ordinary
/// `dummy="edge"` nodes with equal edgeObj endpoints, in which case the
/// reversed entry is removed and returned with its forward partner's node, or
/// they mark the sort as tie-biased. The partner is chosen per entry pair, so
/// an edge-label dummy between them never blocks a later ordinary partner.
///
/// Entries with different barycenters never interact, and a removed entry is
/// always the reversed one while every pair key is a forward node. Running
/// the scan per equal-barycenter group, in entry order, therefore gives the
/// same removals, bias and per-key pair order as the full quadratic scan.
fn pair_reversed_dummies(
    entries: &mut Vec<Entry>,
    dummy_meta: &BTreeMap<NodeId, (NodeId, NodeId, bool)>,
) -> (Vec<(NodeId, Entry)>, bool) {
    let mut ties = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| {
            entry
                .barycenter
                .filter(|&value| truthy_number(value))
                .map(|value| (value, index))
        })
        .collect::<Vec<_>>();
    if ties.len() < 2 {
        return (Vec::new(), false);
    }
    ties.sort_unstable_by(|left, right| left.0.total_cmp(&right.0).then(left.1.cmp(&right.1)));
    let mut paired = Vec::<(NodeId, usize)>::new();
    let mut used_bias = false;
    let mut group = Vec::new();
    for tie in ties.chunk_by(|left, right| left.0 == right.0) {
        if tie.len() < 2 {
            continue;
        }
        group.clear();
        group.extend(tie.iter().map(|&(_, index)| index));
        let mut i = 0;
        while i < group.len() {
            let mut j = i + 1;
            let mut removed_i = false;
            while j < group.len() {
                let left_node = entries[group[i]].nodes.first().copied();
                let right_node = entries[group[j]].nodes.first().copied();
                let left_meta = left_node.and_then(|id| dummy_meta.get(&id));
                let right_meta = right_node.and_then(|id| dummy_meta.get(&id));
                if let (Some(&(ls, lt, lr)), Some(&(rs, rt, rr))) = (left_meta, right_meta)
                    && ls == rs
                    && lt == rt
                    && lr != rr
                {
                    if lr {
                        paired.push((right_node.expect("dummy has an ID"), group.remove(i)));
                        removed_i = true;
                        break;
                    }
                    paired.push((left_node.expect("dummy has an ID"), group.remove(j)));
                } else {
                    used_bias = true;
                    j += 1;
                }
            }
            if !removed_i {
                i += 1;
            }
        }
    }
    if paired.is_empty() {
        return (Vec::new(), used_bias);
    }
    let mut slots = std::mem::take(entries)
        .into_iter()
        .map(Some)
        .collect::<Vec<_>>();
    let pairs = paired
        .into_iter()
        .map(|(key, index)| (key, slots[index].take().expect("entry is paired once")))
        .collect();
    *entries = slots.into_iter().flatten().collect();
    (pairs, used_bias)
}

fn truthy_number(value: f64) -> bool {
    value != 0.0 && !value.is_nan()
}

struct Conflict {
    entry: Entry,
    indegree: usize,
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
    absorbed: Vec<usize>,
    merged: bool,
}

fn absorb(entries: &mut [Conflict], target: usize, source: usize) -> bool {
    let source_bary = entries[source].entry.barycenter;
    let conflicts = match (source_bary, entries[target].entry.barycenter) {
        (Some(source), Some(target)) => source >= target,
        _ => true,
    };
    if entries[source].merged || !conflicts {
        return false;
    }
    let source_entry = &mut entries[source];
    source_entry.merged = true;
    let source_index = source_entry.entry.index;
    let source_weight = source_entry.entry.weight;
    let mut nodes = std::mem::take(&mut source_entry.entry.nodes);
    let target = &mut entries[target].entry;
    let mut sum = 0.0;
    let mut weight = 0.0;
    if truthy_number(target.weight) {
        sum += target.barycenter.unwrap_or(f64::NAN) * target.weight;
        weight += target.weight;
    }
    if truthy_number(source_weight) {
        sum += source_bary.unwrap_or(f64::NAN) * source_weight;
        weight += source_weight;
    }
    nodes.append(&mut target.nodes);
    target.nodes = nodes;
    target.barycenter = Some(sum / weight);
    target.weight = weight;
    target.index = target.index.min(source_index);
    true
}

// Check the incoming edges of a merged entry in reverse arrival order, then
// the incoming edges of the entries that it previously absorbed.
fn take_in(
    entries: &mut [Conflict],
    target: usize,
    source: usize,
    stack: &mut Vec<(usize, usize)>,
) {
    if !absorb(entries, target, source) {
        return;
    }
    entries[target].absorbed.push(source);
    stack.push((source, 0));
    while let Some((entry, next)) = stack.last_mut() {
        let incoming = &entries[*entry].incoming;
        let absorbed = &entries[*entry].absorbed;
        let step = *next;
        *next += 1;
        if step < incoming.len() {
            let predecessor = incoming[incoming.len() - step - 1];
            if absorb(entries, target, predecessor) {
                entries[target].absorbed.push(predecessor);
                stack.push((predecessor, 0));
            }
        } else if let Some(&previous) = absorbed.get(step - incoming.len()) {
            stack.push((previous, 0));
        } else {
            stack.pop();
        }
    }
}

/// The constraint graph `cg` that sortSubgraph's resolveConflicts reads:
/// its edges in insertion order, and for one source the targets in that
/// order.
trait ConstraintGraph {
    fn is_empty(&self) -> bool;
    fn targets_of(&self, source: NodeId, targets: &mut Vec<NodeId>);
}

impl ConstraintGraph for [(NodeId, NodeId)] {
    fn is_empty(&self) -> bool {
        <[_]>::is_empty(self)
    }
    fn targets_of(&self, source: NodeId, targets: &mut Vec<NodeId>) {
        targets.extend(
            self.iter()
                .filter(|(from, _)| *from == source)
                .map(|&(_, target)| target),
        );
    }
}

impl<const N: usize> ConstraintGraph for [(NodeId, NodeId); N] {
    fn is_empty(&self) -> bool {
        N == 0
    }
    fn targets_of(&self, source: NodeId, targets: &mut Vec<NodeId>) {
        self.as_slice().targets_of(source, targets);
    }
}

/// addSubgraphConstraints' `cg` for one sweep, indexed by source so each
/// subgraph reads only the constraints of its own entries instead of every
/// constraint the sweep has recorded so far.
#[derive(Default)]
struct SubgraphConstraints {
    edges: Vec<(NodeId, NodeId)>,
    present: IdHashSet<(NodeId, NodeId)>,
    by_source: IdHashMap<NodeId, Vec<NodeId>>,
}

impl SubgraphConstraints {
    fn clear(&mut self) {
        self.edges.clear();
        self.present.clear();
        self.by_source.clear();
    }

    /// cg.SetEdge: an existing edge keeps its place.
    fn insert(&mut self, source: NodeId, target: NodeId) {
        if self.present.insert((source, target)) {
            self.edges.push((source, target));
            self.by_source.entry(source).or_default().push(target);
        }
    }
}

impl ConstraintGraph for SubgraphConstraints {
    fn is_empty(&self) -> bool {
        self.edges.is_empty()
    }
    fn targets_of(&self, source: NodeId, targets: &mut Vec<NodeId>) {
        if let Some(found) = self.by_source.get(&source) {
            targets.extend_from_slice(found);
        }
    }
}

fn resolve_conflicts<C: ConstraintGraph + ?Sized>(
    mut entries: Vec<Entry>,
    constraints: &C,
    takeover: bool,
) -> Vec<Entry> {
    if constraints.is_empty() {
        entries.reverse();
        return entries;
    }
    let indices = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.nodes[0], index))
        .collect::<IdHashMap<_, _>>();
    let mut entries = entries
        .into_iter()
        .map(|entry| Conflict {
            entry,
            indegree: 0,
            incoming: Vec::new(),
            outgoing: Vec::new(),
            absorbed: Vec::new(),
            merged: false,
        })
        .collect::<Vec<_>>();
    // Each source's outgoing list keeps constraint insertion order; the
    // in-degrees are counts, so visiting sources by entry gives the same graph
    // as visiting every constraint.
    let mut targets = Vec::new();
    for source in 0..entries.len() {
        targets.clear();
        constraints.targets_of(entries[source].entry.nodes[0], &mut targets);
        for target in &targets {
            if let Some(&target) = indices.get(target) {
                entries[target].indegree += 1;
                entries[source].outgoing.push(target);
            }
        }
    }
    let mut sources = entries
        .iter()
        .enumerate()
        .filter_map(|(index, entry)| (entry.indegree == 0).then_some(index))
        .collect::<Vec<_>>();
    let mut visited = Vec::new();
    let mut stack = Vec::new();
    while let Some(index) = sources.pop() {
        visited.push(index);
        for position in (0..entries[index].incoming.len()).rev() {
            let source = entries[index].incoming[position];
            if takeover {
                take_in(&mut entries, index, source, &mut stack);
            } else {
                absorb(&mut entries, index, source);
            }
        }
        for target in std::mem::take(&mut entries[index].outgoing) {
            entries[target].incoming.push(index);
            entries[target].indegree -= 1;
            if entries[target].indegree == 0 {
                sources.push(target);
            }
        }
    }
    visited
        .into_iter()
        .filter_map(|index| {
            let conflict = &mut entries[index];
            (!conflict.merged).then(|| std::mem::take(&mut conflict.entry))
        })
        .collect()
}

fn sort_entries(entries: Vec<Entry>, pairs: Vec<(NodeId, Entry)>, bias_right: bool) -> OrderResult {
    let (mut sortable, mut unsortable): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|entry| entry.barycenter.is_some());
    unsortable.stable_sort_by_key(|entry| std::cmp::Reverse(entry.index));
    sortable.stable_sort_by(|left, right| {
        let left_bary = left.barycenter.unwrap_or(0.0);
        let right_bary = right.barycenter.unwrap_or(0.0);
        if left_bary < right_bary {
            std::cmp::Ordering::Less
        } else if left_bary > right_bary {
            std::cmp::Ordering::Greater
        } else if bias_right {
            right.index.cmp(&left.index)
        } else {
            left.index.cmp(&right.index)
        }
    });
    let mut inserted_after = BTreeMap::<NodeId, usize>::new();
    for (key, entry) in pairs {
        let after = sortable
            .iter()
            .position(|entry| entry.nodes.first() == Some(&key))
            .map_or(0, |index| index + 1);
        let count = inserted_after.entry(key).or_default();
        sortable.insert((after + *count).min(sortable.len()), entry);
        *count += 1;
    }
    let mut result = OrderResult::default();
    let mut expanded_index = 0;
    let consume = |nodes: &mut Vec<NodeId>, unsortable: &mut Vec<Entry>, index: &mut usize| {
        while unsortable.last().is_some_and(|entry| entry.index <= *index) {
            nodes.extend(unsortable.pop().expect("last exists").nodes);
            // Dagro advances once for an unsortable entry, irrespective of
            // the number of expanded descendants in that entry.
            *index += 1;
        }
    };
    consume(&mut result.nodes, &mut unsortable, &mut expanded_index);
    let mut sum = 0.0;
    for entry in sortable {
        expanded_index += entry.nodes.len();
        result.nodes.extend(entry.nodes);
        sum += entry.barycenter.unwrap_or(0.0) * entry.weight;
        result.weight += entry.weight;
        consume(&mut result.nodes, &mut unsortable, &mut expanded_index);
    }
    if truthy_number(result.weight) {
        result.barycenter = Some(sum / result.weight);
    }
    result
}

fn add_subgraph_constraints(
    layer: &LayerGraph,
    constraints: &mut SubgraphConstraints,
    nodes: &[NodeId],
) {
    // `None` denotes the artificial root of buildLayerGraph. Source rootPrev
    // only ever observes that same artificial root, so it cannot produce a
    // constraint. previous[None] represents source prev[artificial_root],
    // retaining the meaningful constraints between top-level compounds.
    // One extra slot represents the artificial root's None parent.
    let root = layer.parents.links.len();
    let mut previous = vec![None; root + 1];
    for &node in nodes {
        let mut child = layer.parents.parent(node);
        while let Some(index) = child {
            let (id, parent) = layer.parents.links[index];
            let parent = parent.map(|index| index.get() - 1);
            if let Some(previous_child) = previous[parent.unwrap_or(root)].replace(id)
                && previous_child != id
            {
                constraints.insert(previous_child, id);
                break;
            }
            child = parent;
        }
    }
}

pub(super) fn cross_count(layers: &[Vec<NodeId>], successors: &BkNeighbors) -> usize {
    count_crossings(layers, successors, |id| Some(*id), false)
}

fn count_crossings<T>(
    layers: &[Vec<T>],
    successors: &BkNeighbors,
    node: impl Fn(&T) -> Option<NodeId>,
    count_missing_targets: bool,
) -> usize {
    let mut total = 0;
    let mut south = IdHashMap::default();
    let mut ranked = Vec::new();
    let mut tree = Vec::new();
    for pair in layers.windows(2) {
        south.clear();
        south.extend(
            pair[1]
                .iter()
                .enumerate()
                .filter_map(|(i, id)| Some((node(id)?, i))),
        );
        // Dagro twoLayerCrossCount walks north nodes, then their OutEdges,
        // sorting each node's south positions. This is the same tuple order
        // as sorting all (north, south) pairs, without scanning every edge
        // for every pair of layers. Parallel segments remain separate.
        ranked.clear();
        for source in pair[0].iter().filter_map(&node) {
            let first = ranked.len();
            ranked.extend(successors.get(source).iter().filter_map(|id| {
                south
                    .get(id)
                    .copied()
                    .or(count_missing_targets.then_some(0))
            }));
            ranked[first..].sort_unstable();
        }
        tree.clear();
        tree.resize(pair[1].len().max(1) + 1, 0usize);
        for (seen, &target) in ranked.iter().enumerate() {
            let mut index = target + 1;
            let mut before = 0;
            while index > 0 {
                before += tree[index];
                index &= index - 1;
            }
            total += seen - before;
            let mut index = target + 1;
            while index < tree.len() {
                tree[index] += 1;
                index += index.isolate_lowest_one();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u32, index: usize, barycenter: Option<f64>) -> Entry {
        Entry {
            nodes: vec![NodeId(id)],
            index,
            barycenter,
            weight: if barycenter.is_some() { 1.0 } else { 0.0 },
        }
    }

    #[test]
    fn recursively_wraps_nested_compounds_with_borders() {
        let outer = NodeId(0);
        let inner = NodeId(1);
        let mut layer = LayerGraph::default();
        layer.children.insert(None, vec![outer]);
        layer
            .children
            .insert(Some(outer), vec![NodeId(2), inner, NodeId(3)]);
        layer
            .children
            .insert(Some(inner), vec![NodeId(4), NodeId(6), NodeId(5)]);
        layer.borders.insert(outer, (NodeId(2), NodeId(3)));
        layer.borders.insert(inner, (NodeId(4), NodeId(5)));
        let result = sort_subgraph(
            &layer,
            None,
            &[],
            &IdHashMap::default(),
            true,
            &BTreeMap::new(),
            false,
        );
        assert_eq!(result.nodes, [2, 4, 6, 5, 3].map(NodeId));
    }

    #[test]
    fn singleton_layer_keeps_the_upstream_no_op_sweep_result() {
        use d2_rs_core::{Node, Size};

        let mut graph = Graph::default();
        let node = graph.add_node(Node::new(
            "c",
            Size {
                width: 100.0,
                height: 100.0,
            },
        ));
        let mut layers = vec![vec![node]];
        let ranks = [(node, 0)].into();
        order_compounds(
            &graph,
            &mut layers,
            &ranks,
            &[],
            &[node],
            &BTreeMap::new(),
            &BTreeMap::new(),
            &BTreeMap::new(),
            |_| false,
        )
        .unwrap();
        assert_eq!(layers, [vec![node]]);
    }

    #[test]
    fn sibling_barycenters_override_insertion_order() {
        let entries = vec![
            entry(7, 0, Some(3.0)),
            entry(8, 1, None),
            entry(9, 2, Some(2.0)),
        ];
        assert_eq!(
            sort_entries(entries, vec![], false).nodes,
            [9, 8, 7].map(NodeId)
        );
    }

    #[test]
    fn constraints_merge_conflicting_barycenters() {
        let entries = vec![entry(7, 0, Some(3.0)), entry(8, 1, Some(2.0))];
        let merged = resolve_conflicts(entries, &[(NodeId(7), NodeId(8))], false);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].nodes, [7, 8].map(NodeId));
        assert_eq!(merged[0].barycenter, Some(2.5));
    }

    #[test]
    fn takeover_rechecks_predecessors_of_previously_absorbed_entries() {
        let entries = vec![
            entry(0, 0, Some(5.0)),
            entry(1, 1, Some(6.0)),
            entry(2, 2, Some(5.5)),
            entry(3, 3, Some(0.0)),
        ];
        let constraints = [
            (NodeId(0), NodeId(1)),
            (NodeId(1), NodeId(2)),
            (NodeId(2), NodeId(3)),
        ];
        let ordinary = resolve_conflicts(entries.clone(), &constraints, false);
        assert_eq!(
            sort_entries(ordinary, Vec::new(), false).nodes,
            [1, 2, 3, 0].map(NodeId),
        );
        let repaired = resolve_conflicts(entries, &constraints, true);
        assert_eq!(repaired.len(), 1);
        assert_eq!(repaired[0].nodes, [0, 1, 2, 3].map(NodeId));
    }

    #[test]
    fn layer_matrix_keeps_holes_and_prefers_later_registered_nodes() {
        let sweeps = CompoundSweeps {
            up: Vec::new(),
            down: Vec::new(),
            ranked: vec![(0, NodeId(3)), (0, NodeId(1)), (0, NodeId(2))],
            successors: BkNeighbors::successors(&[]),
            dummy_meta: &BTreeMap::new(),
            #[cfg(feature = "diagnostic-traces")]
            all_nodes: &[NodeId(3), NodeId(1), NodeId(2)],
        };
        let mut matrix = vec![Vec::new()];
        let mut positions = [(NodeId(3), 1), (NodeId(1), 1), (NodeId(2), 3)]
            .into_iter()
            .collect();
        sweeps.fill_matrix(&positions, &mut matrix);
        assert_eq!(matrix[0], [None, Some(NodeId(1)), None, Some(NodeId(2))]);

        positions.insert(NodeId(2), 0);
        sweeps.fill_matrix(&positions, &mut matrix);
        assert_eq!(matrix[0], [Some(NodeId(2)), Some(NodeId(1))]);
    }

    #[test]
    fn parallel_edges_contribute_multiplicative_crossings() {
        let layers = vec![vec![NodeId(0), NodeId(1)], vec![NodeId(2), NodeId(3)]];
        let edges = [
            (NodeId(0), NodeId(3)),
            (NodeId(0), NodeId(3)),
            (NodeId(1), NodeId(2)),
            (NodeId(1), NodeId(2)),
        ];
        assert_eq!(cross_count(&layers, &BkNeighbors::successors(&edges)), 4);
    }

    // From Dagro order_sort_subgraph_test.go: "aggregates subgraph statistics".
    #[test]
    fn aggregates_weighted_subgraph_statistics() {
        let mut layer = LayerGraph::default();
        layer.children.insert(None, vec![NodeId(5), NodeId(6)]);
        layer.incoming.insert(NodeId(5), vec![(NodeId(3), 1.0)]);
        layer
            .incoming
            .insert(NodeId(6), vec![(NodeId(1), 2.0), (NodeId(4), 1.0)]);
        let positions = (0..5).map(|id| (NodeId(id), id as usize)).collect();
        let result = sort_subgraph(
            &layer,
            None,
            &[],
            &positions,
            false,
            &BTreeMap::new(),
            false,
        );
        assert_eq!(result.nodes, [6, 5].map(NodeId));
        assert_eq!(result.barycenter, Some(2.25));
        assert_eq!(result.weight, 4.0);
    }

    // From Dagro order_sort_subgraph_test.go: "border predecessors determine
    // barycenter". Border predecessors each contribute one, independently of
    // the ordinary weighted child barycenter calculation.
    #[test]
    fn border_predecessors_determine_barycenter() {
        let mut layer = LayerGraph::default();
        layer
            .children
            .insert(Some(NodeId(4)), vec![NodeId(2), NodeId(3)]);
        layer.borders.insert(NodeId(4), (NodeId(2), NodeId(3)));
        layer.incoming.insert(NodeId(2), vec![(NodeId(0), 1.0)]);
        layer.incoming.insert(NodeId(3), vec![(NodeId(1), 1.0)]);
        let positions = [(NodeId(0), 0), (NodeId(1), 1)].into_iter().collect();
        let result = sort_subgraph(
            &layer,
            Some(NodeId(4)),
            &[],
            &positions,
            false,
            &BTreeMap::new(),
            false,
        );
        assert_eq!(result.nodes, [2, 3].map(NodeId));
        assert_eq!(result.barycenter, Some(0.5));
        assert_eq!(result.weight, 2.0);
    }

    // From Dagro order_resolve_conflicts_test.go: "missing barycenter always
    // conflicts", in both orientations of the constraint.
    #[test]
    fn missing_barycenter_merges_in_either_constraint_direction() {
        for (source, target) in [(NodeId(0), NodeId(1)), (NodeId(1), NodeId(0))] {
            let mut weighted = entry(1, 1, Some(1.0));
            weighted.weight = 2.0;
            let result = resolve_conflicts(
                vec![entry(0, 0, None), weighted],
                &[(source, target)],
                false,
            );
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].nodes, [source, target]);
            assert_eq!(result[0].barycenter, Some(1.0));
            assert_eq!(result[0].weight, 2.0);
            assert_eq!(result[0].index, 0);
        }
    }

    // mergeEntries sets HasBarycenter even for 0/0. Keeping NaN distinct from a
    // missing barycenter matters to its next constraint comparison.
    #[test]
    fn zero_weight_merge_keeps_nan_barycenter_present() {
        let result = resolve_conflicts(
            vec![entry(0, 0, None), entry(1, 1, None), entry(2, 2, Some(1.0))],
            &[(NodeId(0), NodeId(1)), (NodeId(1), NodeId(2))],
            false,
        );
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].nodes, [0, 1].map(NodeId));
        assert!(result[0].barycenter.is_some_and(f64::is_nan));
        assert_eq!(result[0].weight, 0.0);
        assert_eq!(result[1].nodes, [NodeId(2)]);
    }

    // From Dagro order_add_subgraph_constraints_test.go: "multiple levels".
    #[test]
    fn accumulates_sibling_constraints_at_each_ancestor_level() {
        let mut layer = LayerGraph::default();
        for (child, parent) in [
            (1, 9),
            (9, 8),
            (2, 8),
            (3, 10),
            (10, 8),
            (5, 11),
            (6, 12),
            (12, 11),
        ] {
            layer.parents.insert(NodeId(child), Some(NodeId(parent)));
        }
        let mut constraints = SubgraphConstraints::default();
        add_subgraph_constraints(
            &layer,
            &mut constraints,
            &[0, 1, 2, 3, 4, 5, 6, 7].map(NodeId),
        );
        assert_eq!(
            constraints.edges,
            [(NodeId(9), NodeId(10)), (NodeId(8), NodeId(11))]
        );
        // SetEdge updates existing constraints without changing their order.
        add_subgraph_constraints(
            &layer,
            &mut constraints,
            &[0, 1, 2, 3, 4, 5, 6, 7].map(NodeId),
        );
        assert_eq!(constraints.edges.len(), 2);
    }

    // From Dagro order_sort_subgraph_test.go: "preserves multiple reversed
    // partners for one forward dummy" (encounter order comes from conflicts).
    #[test]
    fn restores_every_reversed_parallel_partner() {
        let mut layer = LayerGraph::default();
        layer
            .children
            .insert(None, vec![NodeId(2), NodeId(3), NodeId(4)]);
        for id in [2, 3, 4] {
            layer.incoming.insert(NodeId(id), vec![(NodeId(1), 1.0)]);
        }
        let dummy_meta = [
            (NodeId(2), (NodeId(6), NodeId(7), false)),
            (NodeId(3), (NodeId(6), NodeId(7), true)),
            (NodeId(4), (NodeId(6), NodeId(7), true)),
        ]
        .into();
        let result = sort_subgraph(
            &layer,
            None,
            &[],
            &[(NodeId(1), 1)].into_iter().collect(),
            false,
            &dummy_meta,
            false,
        );
        assert_eq!(result.nodes, [2, 4, 3].map(NodeId));
        assert!(result.used_bias);
    }

    // The flat-layer entry point is sortSubgraph on a root with leaf children.
    // An edge-label dummy (absent from dummy_meta) between a forward dummy
    // and its reversed partner does not stop the pair from forming.
    #[test]
    fn leaf_layer_matches_sort_subgraph_across_edge_label_ties() {
        let [forward, label, reversed, other] = [3, 4, 5, 6].map(NodeId);
        let dummy_meta = [
            (forward, (NodeId(1), NodeId(2), false)),
            (reversed, (NodeId(1), NodeId(2), true)),
            (other, (NodeId(0), NodeId(2), false)),
        ]
        .into();
        let mut layer = LayerGraph::default();
        let children = vec![forward, label, reversed, other];
        layer.children.insert(None, children.clone());
        for (id, source) in [(forward, 1), (label, 1), (reversed, 1), (other, 0)] {
            layer.incoming.insert(id, vec![(NodeId(source), 1.0)]);
        }
        let positions = [(NodeId(0), 0), (NodeId(1), 1)].into_iter().collect();
        for bias_right in [true, false] {
            let expected = sort_subgraph(
                &layer,
                None,
                &[],
                &positions,
                bias_right,
                &dummy_meta,
                false,
            );
            let entries = children
                .iter()
                .enumerate()
                .map(|(index, &id)| {
                    let mut entry = barycenter(&layer, id, &positions);
                    entry.index = index;
                    entry
                })
                .collect();
            let actual = sort_leaf_layer(entries, bias_right, &dummy_meta);
            assert_eq!(actual.nodes, expected.nodes, "bias_right {bias_right}");
            assert_eq!(actual.used_bias, expected.used_bias);
            let tail = if bias_right {
                [other, label, forward, reversed]
            } else {
                [other, forward, reversed, label]
            };
            assert_eq!(actual.nodes, tail, "bias_right {bias_right}");
            assert!(actual.used_bias);
        }
    }

    #[test]
    fn edge_label_dummy_uses_tie_order_instead_of_reversed_pairing() {
        let mut layer = LayerGraph::default();
        let labeled_reverse = NodeId(2);
        let ordinary_forward = NodeId(3);
        layer
            .children
            .insert(None, vec![labeled_reverse, ordinary_forward]);
        for id in [labeled_reverse, ordinary_forward] {
            layer.incoming.insert(id, vec![(NodeId(1), 1.0)]);
        }
        let positions = [(NodeId(1), 1)].into_iter().collect();
        // normalizeEdge's edge-label kind is deliberately absent from this
        // map even though it has matching edgeObj endpoints and reversed=true.
        let mut dummy_meta = [(ordinary_forward, (NodeId(6), NodeId(7), false))].into();
        let labeled = sort_subgraph(&layer, None, &[], &positions, false, &dummy_meta, false);
        assert_eq!(labeled.nodes, [labeled_reverse, ordinary_forward]);
        assert!(labeled.used_bias);

        // With two ordinary edge dummies, upstream instead keeps the reverse
        // after its forward partner and does not count the pair as tie bias.
        dummy_meta.insert(labeled_reverse, (NodeId(6), NodeId(7), true));
        let ordinary = sort_subgraph(&layer, None, &[], &positions, false, &dummy_meta, false);
        assert_eq!(ordinary.nodes, [ordinary_forward, labeled_reverse]);
        assert!(!ordinary.used_bias);
    }

    // sortSubgraph's UsedBias checks JavaScript truthiness, while sortOrder
    // still orders present zero barycenters using its normal tie comparator.
    #[test]
    fn zero_barycenter_tie_does_not_switch_sweep_bias() {
        let mut layer = LayerGraph::default();
        layer.children.insert(None, vec![NodeId(1), NodeId(2)]);
        for id in [1, 2] {
            layer.incoming.insert(NodeId(id), vec![(NodeId(0), 1.0)]);
        }
        let result = sort_subgraph(
            &layer,
            None,
            &[],
            &[(NodeId(0), 0)].into_iter().collect(),
            true,
            &BTreeMap::new(),
            false,
        );
        assert_eq!(result.nodes, [2, 1].map(NodeId));
        assert_eq!(result.barycenter, Some(0.0));
        assert!(!result.used_bias);
    }

    #[test]
    fn expanded_unsortable_advances_cursor_once() {
        let mut expanded = entry(0, 0, None);
        expanded.nodes = [0, 1, 2].map(NodeId).to_vec();
        let result = sort_entries(
            vec![expanded, entry(4, 1, Some(2.0)), entry(5, 2, None)],
            vec![],
            false,
        );
        assert_eq!(result.nodes, [0, 1, 2, 4, 5].map(NodeId));
    }
}
