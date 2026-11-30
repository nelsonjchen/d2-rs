// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Selected-seed port sizing and orientation from placement_axes.go.

use super::*;
use std::sync::Arc;

const SIDE_EDGE_SPACING: f64 = 40.0;
const MAX_GRAPH_SIZE: f64 = 30_000.0;

#[derive(Default)]
pub(super) struct PortSizing {
    lengths: BTreeMap<i64, f64>,
    gaps: BTreeMap<i64, f64>,
    affected: BTreeMap<i64, NodeId>,
}

impl PortSizing {
    fn measure(
        graph: &ArenaGraph,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Self, LayoutError> {
        let mut sizing = Self::default();
        for &id in graph.graph_node_order_cow().iter() {
            if let Some(error) = cancellation.and_then(CancellationToken::error) {
                return Err(error);
            }
            let node = &graph.nodes[id.0 as usize];
            if node.desired_height.is_some() == node.desired_width.is_some()
                || node.fixed_top_left.is_some()
                || node.is_container
                || node.is_invisible
                || !matches!(
                    node.shape,
                    ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::Text | ShapeKind::Code
                )
                || node.edges.len() < 2
            {
                continue;
            }
            let length = (node.edges.len() + 1) as f64 * SIDE_EDGE_SPACING;
            let free = if node.desired_height.is_some() {
                node.rect.size.width
            } else {
                node.rect.size.height
            };
            if length <= free || length > MAX_GRAPH_SIZE {
                continue;
            }
            let Some((gap, peer)) = parallel_port_gap(graph, id, true) else {
                continue;
            };
            if gap < SIDE_EDGE_SPACING {
                sizing.lengths.insert(node.tala_id, length);
                sizing.gaps.insert(node.tala_id, gap);
                sizing.affected.insert(node.tala_id, id);
                sizing
                    .affected
                    .insert(graph.nodes[peer.0 as usize].tala_id, peer);
            }
        }
        Ok(sizing)
    }

    // stages.go ReservePortLengths runs before ordinary prescaling, which
    // leaves the measured font and label dimensions of authored nodes alone.
    pub(super) fn reserve(&self, graph: &mut ArenaGraph) {
        for node in &mut graph.nodes {
            let Some(&length) = self.lengths.get(&node.tala_id) else {
                continue;
            };
            match (node.desired_width, node.desired_height) {
                (None, Some(_)) => node.rect.size.width = node.rect.size.width.max(length),
                (Some(_), None) => node.rect.size.height = node.rect.size.height.max(length),
                _ => {}
            }
        }
    }

    fn preserves_clearance(
        &self,
        before: &ArenaGraph,
        after: &ArenaGraph,
        context: &dyn limits::Context,
    ) -> Result<bool, limits::Error> {
        let mut guard =
            limits::WorkGuard::new(Some(context), "PortClearance", limits::MAX_ENGINE_EDGES)?;
        for &id in after.graph_node_order_cow().iter() {
            guard.finish()?;
            let node = &after.nodes[id.0 as usize];
            let Some(&prior) = self.affected.get(&node.tala_id) else {
                continue;
            };
            if !preserves_port_pairs(&mut guard, before, prior, after, id)? {
                return Ok(false);
            }
            if let Some(&prior_gap) = self.gaps.get(&node.tala_id)
                && parallel_port_gap(after, id, false).is_none_or(|(gap, _)| gap <= prior_gap)
            {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

pub(super) fn build_candidate(
    input: &Arc<Graph>,
    incumbent: &SeedCandidate<SeedLayout>,
    cancellation: Option<&CancellationToken>,
) -> Result<Option<SeedCandidate<SeedLayout>>, LayoutError> {
    let before = &incumbent.value.graph;
    let sizing = PortSizing::measure(before, cancellation)?;
    let turn_sources = incumbent.value.orientation.source_eligible;
    let distinct = incumbent.value.orientation.direction_eligible
        && !turn_sources
        && sizing.lengths.is_empty();
    if !turn_sources && !distinct && sizing.lengths.is_empty() {
        return Ok(None);
    }
    let before_flow = if distinct {
        Some(measure_direction_agreement(
            before,
            incumbent.seed,
            cancellation,
        )?)
    } else {
        None
    };
    let sizing = Arc::new(sizing);
    let worker_sizing = Arc::clone(&sizing);
    let input = Arc::clone(input);
    let worker_cancellation = cancellation.cloned();
    let mut candidate = race_seed_candidates_with_cancellation(
        &[incumbent.seed],
        1,
        cancellation.cloned(),
        move |_, seed| {
            layout_result_for_seed(
                &input,
                seed,
                worker_cancellation.as_ref(),
                SeedAttemptOptions {
                    port_sizing: (!worker_sizing.lengths.is_empty()).then_some(&worker_sizing),
                    orientation: Some(OrientationTrial {
                        turn_sources,
                        distinct_directions: distinct,
                        ..OrientationTrial::default()
                    }),
                    ..SeedAttemptOptions::default()
                },
            )
        },
    )?
    .winner;
    let after = &candidate.value.graph;
    if turn_sources
        && (!candidate.value.orientation.source_eligible
            || candidate.score.area > incumbent.score.area)
    {
        return Ok(None);
    }
    if let Some(before_flow) = before_flow {
        let after_flow = measure_direction_agreement(after, incumbent.seed, cancellation)?;
        if after_flow.distinct <= before_flow.distinct
            || after_flow.all < before_flow.all
            || candidate.score.area > incumbent.score.area
        {
            return Ok(None);
        }
    }
    let preserves_geometry = with_cancellation(cancellation, || {
        let context = gap_guard::ActiveContext::new();
        if !sizing.affected.is_empty() && !sizing.preserves_clearance(before, after, &context)? {
            return Ok(false);
        }
        let before = quality::inspect_owner(before, OwnerGraphId(0), &context)?;
        let after = quality::inspect_owner(after, OwnerGraphId(0), &context)?;
        Ok::<_, limits::Error>(
            after.node_overlaps <= before.node_overlaps
                && after.text_occlusions <= before.text_occlusions
                && after.route_obstructions <= before.route_obstructions
                && after.interior_crossings <= before.interior_crossings
                && after.crossings <= before.crossings,
        )
    })
    .map_err(|error| LayoutError::EngineValidation(error.to_string()))?;
    if !preserves_geometry {
        return Ok(None);
    }
    candidate.index = incumbent.index;
    Ok(Some(candidate))
}

#[derive(Default)]
struct DirectionAgreement {
    distinct: i32,
    all: i32,
}

// direction_agreement.go measures the centers in the completed drawing.
// Vote along each sibling pair's explicitly directed container axis.
fn measure_direction_agreement(
    graph: &ArenaGraph,
    seed: i64,
    cancellation: Option<&CancellationToken>,
) -> Result<DirectionAgreement, LayoutError> {
    let mut score = DirectionAgreement::default();
    let edges = graph.edge_order.header();
    if graph.scoring_directions.is_empty() || edges.len() < 3 {
        return Ok(score);
    }
    with_cancellation(cancellation, || {
        let context = gap_guard::ActiveContext::new();
        let mut guard = limits::WorkGuard::new(
            Some(&context),
            "DirectionAgreement",
            limits::MAX_ENGINE_EDGES,
        )?;
        let mut seen = BTreeSet::new();
        for id in edges.iter_slots().map(Option::unwrap) {
            guard.step()?;
            let edge = &graph.edge_records[id.0 as usize];
            if !graph.edge_is_directed(id) || edge.is_invisible() || edge.from == edge.to {
                continue;
            }
            let (from, to) = if edge.source_arrow {
                (edge.to, edge.from)
            } else {
                (edge.from, edge.to)
            };
            let a = &graph.nodes[from.0 as usize];
            let b = &graph.nodes[to.0 as usize];
            if a.container != b.container {
                continue;
            }
            let Some(direction) = graph.scoring_directions.get(&a.container) else {
                continue;
            };
            let a = a.rect.center();
            let b = b.rect.center();
            let (source, target) = match direction {
                Direction::Right => (a.x, b.x),
                Direction::Left => (b.x, a.x),
                Direction::Down => (a.y, b.y),
                Direction::Up => (b.y, a.y),
            };
            let vote = i32::from(target > source) - i32::from(target < source);
            score.all += vote;
            if seen.insert((from, to)) {
                score.distinct += vote;
            }
        }
        guard.finish()?;
        Ok(score)
    })
    .map_err(|error| {
        container_orientation::layout_error_for_work(
            error,
            seed,
            "DirectionAgreement",
            limits::MAX_ENGINE_EDGES,
        )
    })
}

fn parallel_port_gap(
    graph: &ArenaGraph,
    id: NodeId,
    free_faces_only: bool,
) -> Option<(f64, NodeId)> {
    let node = &graph.nodes[id.0 as usize];
    let incident = node.edges.header();
    if incident.len() < 2 {
        return None;
    }
    let origin = graph.position(id)?;
    let mut edges = incident.iter_slots().map(Option::unwrap);
    let first = edges.next()?;
    let peer = graph.adjacent(id, first);
    let mut faces: [Vec<f64>; 4] = Default::default();
    for index in std::iter::once(first).chain(edges) {
        let edge = &graph.edge_records[index.0 as usize];
        let count = edge.route.len();
        if edge.is_invisible()
            || edge.from == edge.to
            || graph.adjacent(id, index) != peer
            || count < 2
        {
            return None;
        }
        let port = edge.route.point(if edge.to == id { count - 1 } else { 0 });
        if !free_faces_only || node.desired_width.is_some() {
            if (port.x - origin.x).abs() < 1e-6 {
                faces[0].push(port.y);
            } else if (port.x - (origin.x + node.rect.size.width)).abs() < 1e-6 {
                faces[1].push(port.y);
            }
        }
        if !free_faces_only || node.desired_height.is_some() {
            if (port.y - origin.y).abs() < 1e-6 {
                faces[2].push(port.x);
            } else if (port.y - (origin.y + node.rect.size.height)).abs() < 1e-6 {
                faces[3].push(port.x);
            }
        }
    }
    let mut gap = SIDE_EDGE_SPACING;
    for coordinates in &mut faces {
        coordinates.sort_unstable_by(f64::total_cmp);
        for pair in coordinates.windows(2) {
            gap = gap.min(pair[1] - pair[0]);
        }
    }
    Some((gap, peer))
}

fn preserves_port_pairs(
    guard: &mut limits::WorkGuard<'_>,
    before: &ArenaGraph,
    prior: NodeId,
    after: &ArenaGraph,
    current: NodeId,
) -> Result<bool, limits::Error> {
    let old_edges = before.nodes[prior.0 as usize].edges.header();
    let new_edges = after.nodes[current.0 as usize].edges.header();
    guard.add((old_edges.len() + new_edges.len()) as i64)?;
    let old_by_id: BTreeMap<_, _> = old_edges
        .iter_slots()
        .map(|index| &before.edge_records[index.expect("incident edge").0 as usize])
        .map(|edge| (edge.tala_id, edge))
        .collect();
    let mut ends = Vec::with_capacity(new_edges.len());
    for index in new_edges.iter_slots().map(Option::unwrap) {
        let edge = &after.edge_records[index.0 as usize];
        if edge.is_invisible() {
            continue;
        }
        let Some(old) = old_by_id.get(&edge.tala_id) else {
            return Ok(false);
        };
        let (old_len, new_len) = (old.route.len(), edge.route.len());
        if old_len < 2 || new_len < 2 {
            return Ok(false);
        }
        if edge.from == current {
            ends.push((old.route.point(0), edge.route.point(0)));
        }
        if edge.to == current {
            ends.push((old.route.point(old_len - 1), edge.route.point(new_len - 1)));
        }
    }
    // A close pair on another face, including a loop endpoint, can still
    // lose clearance. Compare each pair to its own previous spacing.
    ends.sort_unstable_by(|(_, a), (_, b)| a.x.total_cmp(&b.x));
    for (index, &(old, new)) in ends.iter().enumerate() {
        for &(other_old, other_new) in &ends[index + 1..] {
            let dx = other_new.x - new.x;
            if dx >= SIDE_EDGE_SPACING {
                break;
            }
            guard.step()?;
            let next = squared_distance(dx, other_new.y - new.y);
            if next < SIDE_EDGE_SPACING * SIDE_EDGE_SPACING
                && next + 1e-8 < squared_distance(other_old.x - old.x, other_old.y - old.y)
            {
                return Ok(false);
            }
        }
    }
    guard.finish()?;
    Ok(true)
}

fn squared_distance(dx: f64, dy: f64) -> f64 {
    #[cfg(target_arch = "aarch64")]
    {
        dy.mul_add(dy, dx * dx)
    }
    #[cfg(not(target_arch = "aarch64"))]
    {
        dx * dx + dy * dy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_seed_resizes_only_the_free_dimension_for_parallel_ports() {
        // D2 v0.10.0, placement_axes.go: an authored width of 210 with two
        // parallel edges in a rightward graph leaves a free height of 120.
        let mut graph = Graph::with_direction(crate::Direction::Right);
        let mut node = crate::Node::new(
            "a",
            Size {
                width: 210.0,
                height: 61.0,
            },
        );
        node.fixed_width = true;
        node.font_size = Some(16);
        let a = graph.add_node(node);
        let b = graph.add_node(crate::Node::new(
            "b",
            Size {
                width: 120.0,
                height: 120.0,
            },
        ));
        let edges = [0, 1].map(|_| {
            graph.add_edge(crate::Edge {
                source: a,
                target: b,
            })
        });
        for edge in edges {
            graph.set_edge_arrows(
                edge,
                crate::EdgeArrows {
                    source: false,
                    target: true,
                },
            );
        }
        let result = crate::Engine
            .layout(
                &graph,
                &LayoutOptions {
                    seeds: vec![1],
                    max_concurrency: 1,
                },
            )
            .unwrap();

        assert_eq!(result.boxes[&a].size.width, 210.0);
        assert_eq!(result.boxes[&a].size.height, 120.0);
        assert_eq!(result.node_labels[&a].font_size, Some(16));
        let [first, second] = edges.map(|id| result.routes[&id][0]);
        assert_eq!(first.x, second.x);
        assert_eq!((first.y - second.y).abs(), SIDE_EDGE_SPACING);
    }
}
