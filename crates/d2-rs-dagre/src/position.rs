// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//
// Derived from Dagro v0.4.1 / Dagre positioning, distributed under the MIT License.
// Copyright (c) 2012-2014 Chris Pettitt
// Copyright (c) 2026 Dagro contributors
// The applicable MIT permission notice is in the repository root's THIRD_PARTY_NOTICES.md.

//! Brandes–Köpf positioning, following the indexed sweeps in Dagro's typed_position.go.

#[cfg(feature = "diagnostic-traces")]
use super::diagnostics;
use super::{BkModel, diagnostic_env_enabled, trace_enabled};
use d2_rs_core::NodeId;
use d2_rs_core::id_hash::IdHashMap;
use std::collections::BTreeMap;

struct PositionNode {
    #[cfg(feature = "diagnostic-traces")]
    id: NodeId,
    rank: Option<usize>,
    half_span: f64,
    half_spacing: f64,
    translation_half_span: Option<f64>,
    original: bool,
    border_side: Option<bool>,
    predecessors: Vec<usize>,
    successors: Vec<usize>,
    conflicts: Vec<usize>,
}

pub(super) fn coordinates(model: &BkModel, node_sep: f64, edge_sep: f64) -> BTreeMap<NodeId, f64> {
    if trace_enabled() {
        eprintln!("BK_LAYERS {:?}", model.layers);
        eprintln!("BK_EDGES {:?}", model.edges);
        eprintln!("BK_RANKS {:?}", model.ranks);
        eprintln!("BK_DUMMIES {:?}", model.dummies);
        eprintln!("BK_CHAINS {:?}", model.chains);
    }
    // Dagro keeps indexed state for all four sweeps. Rust's synthetic IDs
    // descend from u32::MAX, so assign compact indexes to the positioned nodes.
    let mut ids = model.layers.iter().flatten().copied().collect::<Vec<_>>();
    ids.sort_unstable();
    ids.dedup();
    let indices = ids
        .iter()
        .enumerate()
        .map(|(index, &id)| (id, index))
        .collect::<IdHashMap<_, _>>();
    // Dagro's removeBorderNodes drops every border dummy before
    // translateGraph and gives each compound the extent of its last
    // left/right border pair, so a compound's leftmost point is its final
    // left border. Its other border dummies take no part in the translation.
    let compound_lefts = model
        .source_border_sides
        .values()
        .filter_map(|sides| sides.len().checked_sub(2).map(|index| sides[index]))
        .collect::<std::collections::BTreeSet<_>>();
    let mut nodes = ids
        .iter()
        .map(|&id| {
            let span = model.spans.get(&id).copied();
            let original = model.originals.contains(&id);
            let translation_span =
                model
                    .self_edge_label_cross_spans
                    .get(&id)
                    .copied()
                    .or_else(|| {
                        // translateGraph measures original nodes, label dummies,
                        // and container borders after restoring the self-edge labels.
                        span.filter(|&span| {
                            original || span > 0.0 || compound_lefts.contains(&id)
                        })
                    });
            PositionNode {
                #[cfg(feature = "diagnostic-traces")]
                id,
                rank: model.ranks.get(&id).copied(),
                half_span: span.unwrap_or_default() / 2.0,
                half_spacing: if model.dummies.contains(&id) {
                    edge_sep / 2.0
                } else {
                    node_sep / 2.0
                },
                translation_half_span: translation_span.map(|span| span / 2.0),
                original,
                border_side: model.source_border_side.get(&id).copied(),
                predecessors: Vec::new(),
                successors: Vec::new(),
                conflicts: Vec::new(),
            }
        })
        .collect::<Vec<_>>();
    for (source, target) in &model.edges {
        if let (Some(&source), Some(&target)) = (indices.get(source), indices.get(target)) {
            nodes[target].predecessors.push(source);
            nodes[source].successors.push(target);
        }
    }
    for (first, second) in &model.conflicts {
        if let (Some(&first), Some(&second)) = (indices.get(first), indices.get(second)) {
            nodes[first].conflicts.push(second);
            nodes[second].conflicts.push(first);
        }
    }
    let mut layers = model
        .layers
        .iter()
        .map(|layer| layer.iter().map(|id| indices[id]).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    let mut root = vec![0; nodes.len()];
    let mut align = vec![0; nodes.len()];
    let mut positions = vec![(0, 0); nodes.len()];
    let mut adjacent = Vec::new();
    let mut blocks = BlockGraph::new(nodes.len());
    let mut block_xs = vec![0.0; nodes.len()];
    let mut alignments = std::array::from_fn::<_, 4, _>(|_| vec![0.0; nodes.len()]);

    for (sweep, xs) in alignments.iter_mut().enumerate() {
        let down = sweep >= 2;
        let reverse = sweep % 2 == 1;
        if sweep == 2 {
            layers.reverse();
        }
        if sweep != 0 {
            for layer in &mut layers {
                layer.reverse();
            }
        }
        align_vertical(
            &nodes,
            &layers,
            down,
            &mut root,
            &mut align,
            &mut positions,
            &mut adjacent,
        );
        #[cfg(feature = "diagnostic-traces")]
        let alignment_name = ["ul", "ur", "dl", "dr"][sweep];
        #[cfg(feature = "diagnostic-traces")]
        if trace_enabled() || diagnostic_env_enabled("DAGRE_POS_TRACE") {
            let roots = ids
                .iter()
                .zip(&root)
                .map(|(&id, &root)| (id, ids[root]))
                .collect();
            if trace_enabled() {
                eprintln!("BK_ALIGN_RUST down={down} reverse={reverse} root={roots:?}");
            }
            diagnostics::bk_roots(alignment_name, &roots, &model.all_nodes);
        }
        block_xs.fill(0.0);
        blocks.compact(&nodes, &layers, &root, &mut block_xs, reverse, model);
        for (x, &block) in xs.iter_mut().zip(&root) {
            let value = block_xs[block];
            *x = if reverse { -value } else { value };
        }
        #[cfg(feature = "diagnostic-traces")]
        if diagnostic_env_enabled("DAGRE_POS_TRACE") {
            diagnostics::bk_positions(
                alignment_name,
                &ids.iter().copied().zip(xs.iter().copied()).collect(),
                &model.all_nodes,
            );
        }
    }
    if trace_enabled() {
        let maps = alignments.each_ref().map(|xs| {
            ids.iter()
                .copied()
                .zip(xs.iter().copied())
                .collect::<BTreeMap<_, _>>()
        });
        eprintln!("BK_XSS_RUST {maps:?}");
    }
    let centers = balance(&nodes, alignments);
    if trace_enabled() {
        eprintln!(
            "BK_RESULT_BEFORE {:?}",
            ids.iter()
                .copied()
                .zip(centers.iter().copied())
                .collect::<BTreeMap<_, _>>()
        );
    }
    let left = nodes
        .iter()
        .zip(&centers)
        .filter_map(|(node, &x)| Some(x - node.translation_half_span?))
        .fold(f64::INFINITY, f64::min);
    let result = ids
        .into_iter()
        .zip(
            centers
                .into_iter()
                .map(|x| if left.is_finite() { x - left } else { x }),
        )
        .collect::<BTreeMap<_, _>>();
    if trace_enabled() {
        eprintln!("BK_RESULT_AFTER {:?} left={}", result, left);
        for (&id, &value) in &result {
            if let Some(side) = model.source_border_side.get(&id) {
                eprintln!(
                    "BK_BORDER_RESULT {id:?} side={:?} x={value:.3} rank={:?}",
                    Some(side),
                    model.ranks.get(&id)
                );
            }
        }
    }
    result
}

fn align_vertical(
    nodes: &[PositionNode],
    layers: &[Vec<usize>],
    down: bool,
    root: &mut [usize],
    align: &mut [usize],
    positions: &mut [(usize, usize)],
    adjacent: &mut Vec<usize>,
) {
    for (layer_index, layer) in layers.iter().enumerate() {
        for (order, &node) in layer.iter().enumerate() {
            root[node] = node;
            align[node] = node;
            positions[node] = (layer_index, order);
        }
    }
    for (layer_index, layer) in layers.iter().enumerate().skip(1) {
        let previous_layer = layer_index - 1;
        let neighbor_rank = if down {
            layers.len() - layer_index
        } else {
            previous_layer
        };
        let mut previous_order = None;
        for &node in layer {
            let incident = if down {
                &nodes[node].successors
            } else {
                &nodes[node].predecessors
            };
            adjacent.clear();
            adjacent.extend(incident.iter().copied().filter(|&other| {
                nodes[other].rank == Some(neighbor_rank) && positions[other].0 == previous_layer
            }));
            adjacent.sort_by_key(|&other| positions[other].1);
            adjacent.dedup();
            if adjacent.is_empty() {
                continue;
            }
            let low = (adjacent.len() - 1) / 2;
            let high = adjacent.len() / 2;
            for &other in &adjacent[low..=high] {
                let order = positions[other].1;
                if align[node] == node
                    && previous_order.is_none_or(|previous| previous < order)
                    && !nodes[node].conflicts.contains(&other)
                {
                    root[node] = root[other];
                    align[other] = node;
                    align[node] = root[node];
                    previous_order = Some(order);
                }
            }
        }
    }
}

#[derive(Default)]
struct BlockNeighbors {
    incoming: Vec<usize>,
    outgoing: Vec<usize>,
}

struct BlockEdge {
    source: usize,
    target: usize,
    distance: f64,
}

struct BlockGraph {
    edges: Vec<BlockEdge>,
    neighbors: Vec<BlockNeighbors>,
    order: Vec<usize>,
    seen: Vec<bool>,
    stack: Vec<usize>,
}

impl BlockGraph {
    fn new(node_count: usize) -> Self {
        Self {
            edges: Vec::new(),
            neighbors: (0..node_count).map(|_| BlockNeighbors::default()).collect(),
            order: Vec::new(),
            seen: vec![false; node_count],
            stack: Vec::new(),
        }
    }

    fn compact(
        &mut self,
        nodes: &[PositionNode],
        layers: &[Vec<usize>],
        root: &[usize],
        xs: &mut [f64],
        reverse: bool,
        #[cfg_attr(not(feature = "diagnostic-traces"), allow(unused_variables))] model: &BkModel,
    ) {
        self.edges.clear();
        self.order.clear();
        self.seen.fill(false);
        for neighbors in &mut self.neighbors {
            neighbors.incoming.clear();
            neighbors.outgoing.clear();
        }
        // Graphlib enumerates numeric roots by ID, then dummy roots in the
        // order they first appear in this sweep. The compact indexes are in
        // ID order, so the original roots can be collected directly.
        for &block in root {
            self.seen[block] = true;
        }
        self.order.extend(
            nodes
                .iter()
                .enumerate()
                .filter_map(|(index, node)| (node.original && self.seen[index]).then_some(index)),
        );
        for (layer_index, layer) in layers.iter().enumerate() {
            for &index in layer {
                let block = root[index];
                if !nodes[block].original && self.seen[block] {
                    self.seen[block] = false;
                    self.order.push(block);
                }
            }
            for (pair_index, pair) in layer.windows(2).enumerate() {
                #[cfg(not(feature = "diagnostic-traces"))]
                let _ = (layer_index, pair_index);
                let left = root[pair[0]];
                let right = root[pair[1]];
                if left == right {
                    continue;
                }
                let a = &nodes[pair[0]];
                let b = &nodes[pair[1]];
                let distance = a.half_span + a.half_spacing + b.half_spacing + b.half_span;
                let separation = self.add_edge(left, right, distance);
                #[cfg(feature = "diagnostic-traces")]
                diagnostics::bk_separation(
                    model,
                    layer_index,
                    pair_index,
                    a.id,
                    b.id,
                    nodes[left].id,
                    nodes[right].id,
                    distance,
                    separation,
                );
                #[cfg(not(feature = "diagnostic-traces"))]
                let _ = separation;
            }
        }
        self.visit_blocks(xs, true, None, nodes);
        let fixed_border = (!diagnostic_env_enabled("DAGRE_NO_BORDER_FIX")).then_some(reverse);
        self.visit_blocks(xs, false, fixed_border, nodes);
    }

    fn add_edge(&mut self, source: usize, target: usize, distance: f64) -> f64 {
        for &index in &self.neighbors[source].outgoing {
            let edge = &mut self.edges[index];
            if edge.target == target {
                edge.distance = edge.distance.max(distance);
                return edge.distance;
            }
        }
        let index = self.edges.len();
        self.neighbors[source].outgoing.push(index);
        self.neighbors[target].incoming.push(index);
        self.edges.push(BlockEdge {
            source,
            target,
            distance,
        });
        distance
    }

    fn visit_blocks(
        &mut self,
        xs: &mut [f64],
        incoming: bool,
        fixed_border: Option<bool>,
        nodes: &[PositionNode],
    ) {
        self.stack.extend(&self.order);
        self.seen.fill(false);
        while let Some(node) = self.stack.pop() {
            let neighbors = &self.neighbors[node];
            if self.seen[node] {
                if incoming {
                    xs[node] = neighbors
                        .incoming
                        .iter()
                        .map(|&index| {
                            let edge = &self.edges[index];
                            xs[edge.source] + edge.distance
                        })
                        .fold(0.0, f64::max);
                } else if (fixed_border.is_none() || nodes[node].border_side != fixed_border)
                    && let Some(minimum) = neighbors
                        .outgoing
                        .iter()
                        .map(|&index| {
                            let edge = &self.edges[index];
                            xs[edge.target] - edge.distance
                        })
                        .reduce(f64::min)
                {
                    xs[node] = xs[node].max(minimum);
                }
            } else {
                self.seen[node] = true;
                self.stack.push(node);
                if incoming {
                    self.stack.extend(
                        neighbors
                            .incoming
                            .iter()
                            .map(|&index| self.edges[index].source),
                    );
                } else {
                    self.stack.extend(
                        neighbors
                            .outgoing
                            .iter()
                            .map(|&index| self.edges[index].target),
                    );
                }
            }
        }
    }
}

fn balance(nodes: &[PositionNode], mut alignments: [Vec<f64>; 4]) -> Vec<f64> {
    let mut smallest_index = 0;
    let mut smallest_width = f64::INFINITY;
    for (index, xs) in alignments.iter().enumerate() {
        let (minimum, maximum) = nodes.iter().zip(xs).fold(
            (f64::INFINITY, f64::NEG_INFINITY),
            |(minimum, maximum), (node, &x)| {
                (
                    minimum.min(x - node.half_span),
                    maximum.max(x + node.half_span),
                )
            },
        );
        let width = if minimum.is_infinite() {
            0.0
        } else {
            maximum - minimum
        };
        if width < smallest_width {
            smallest_width = width;
            smallest_index = index;
        }
    }
    let extremes = |xs: &[f64]| {
        let minimum = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let maximum = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if minimum.is_infinite() {
            (0.0, 0.0)
        } else {
            (minimum, maximum)
        }
    };
    let (target_min, target_max) = extremes(&alignments[smallest_index]);
    for (index, xs) in alignments.iter_mut().enumerate() {
        let (minimum, maximum) = extremes(xs);
        let delta = if index % 2 == 1 {
            target_max - maximum
        } else {
            target_min - minimum
        };
        if delta != 0.0 && !delta.is_nan() {
            for value in xs {
                *value += delta;
            }
        }
    }
    (0..nodes.len())
        .map(|index| {
            let mut values = alignments.each_ref().map(|xs| xs[index]);
            values.sort_by(|left, right| {
                left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal)
            });
            (values[1] + values[2]) / 2.0
        })
        .collect()
}
