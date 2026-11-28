// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// transaction_prefilter.go Transaction.PlacementRejected for BinPack's
// score-ordered candidates. Included by binpack_commit.rs, whose post-state
// overlap pass (validate_with_context_options) it predicts.

/// The part of PlacementRejected that does not depend on the candidate:
/// which moving nodes can be predicted, their ancestors, and the boxes of
/// the nodes outside the group before the translation. A translated
/// coordinate allocation can be shared with a node outside the group, so
/// the snapshot only narrows the pairs; each pair is decided on live
/// geometry.
pub(in crate::internal) struct PackingPrefilter {
    // Moving nodes without descendants, groups or children: (index in the
    // group, ref, ancestors).
    movers: Vec<(usize, PackingNodeRef, Vec<PackingNodeRef>)>,
    // The finite nodes outside the group, in Graph.Nodes order, with their
    // top-left and size before the translation.
    others: Vec<(PackingNodeRef, Point, Size)>,
}

impl PackingPrefilter {
    /// None where no prediction is made: groups exist, the graph is over the
    /// commit's node limit, or an ancestry walk would fail.
    pub(in crate::internal) fn new(graph: &ArenaGraph, moving: &[PackingNodeRef]) -> Option<Self> {
        if !graph.clusters.is_empty() || !graph.sequences.is_empty() {
            return None;
        }
        let nodes = primary(graph);
        if nodes.len() > 10000 {
            return None;
        }
        let mut movers = Vec::new();
        for (k, &n) in moving.iter().enumerate() {
            let PackingNodeRef::Node(id) = n else {
                continue;
            };
            if graph.nodes[id.0 as usize].is_container
                || raw_group(graph, n, OwnerGroupKind::Cluster)
                || raw_group(graph, n, OwnerGroupKind::Sequence)
                || graph.containers.get(&Some(id)).is_some_and(|children| !children.is_empty())
                || !nodes.contains(&n)
            {
                continue;
            }
            // exceptions(n) for a node without descendants: its ancestors.
            let mut ancestors = Vec::new();
            if graph.packing_raw_container(n).is_some() {
                let mut current = parent(graph, n, false);
                while let Some(ancestor) = current {
                    if ancestor == n || ancestors.contains(&ancestor) || ancestors.len() >= 10000 {
                        return None;
                    }
                    ancestors.push(ancestor);
                    current = parent(graph, ancestor, false);
                }
            }
            movers.push((k, n, ancestors));
        }
        let others = nodes
            .into_iter()
            .filter(|n| !moving.contains(n) && finite(graph, *n))
            .filter_map(|n| {
                let (p, s, _) = graph.packing_bounds_geometry(n);
                p.map(|p| (n, p, s))
            })
            .collect();
        Some(Self { movers, others })
    }

    /// True when committing the translation of `moving` (already applied to
    /// `graph`; `original` holds their positions before it) is certain to
    /// fail the post-state overlap pass: a predictable moved node overlaps,
    /// with spacing, a node outside the group that the pass checks against
    /// it (finite boxes inside the 500-unit broad phase, not an ancestor,
    /// not an existing overlap pair). Without clusters and sequences the
    /// commit's only change is the translation. False means "commit to find
    /// out"; nothing is changed, and a skipped commit changes only the work
    /// charged to the budget.
    pub(in crate::internal) fn rejected(
        &self,
        graph: &ArenaGraph,
        original: &[Option<Point>],
        overlaps: &PairSet,
        context: &dyn limits::Context,
    ) -> bool {
        let mut spacing_guard = None;
        for (k, n, ancestors) in &self.movers {
            let n = *n;
            if !finite(graph, n) {
                continue;
            }
            let (Some(p), size, _) = graph.packing_bounds_geometry(n) else {
                continue;
            };
            if original.get(*k).copied().flatten() == Some(p) {
                // Not a changed node: its pairs need not be checked.
                continue;
            }
            let right = p.x + size.width;
            let bottom = p.y + size.height;
            for &(other, q, s) in &self.others {
                // The snapshot broad phase; the decision below is live.
                if p.x > q.x + s.width + 500.
                    || p.x + size.width + 500. < q.x
                    || p.y > q.y + s.height + 500.
                    || p.y + size.height + 500. < q.y
                    || !finite(graph, other)
                {
                    continue;
                }
                let (Some(q), s, _) = graph.packing_bounds_geometry(other) else {
                    continue;
                };
                if p.x > q.x + s.width + 500.
                    || p.x + size.width + 500. < q.x
                    || p.y > q.y + s.height + 500.
                    || p.y + size.height + 500. < q.y
                    || ancestors.contains(&other)
                    || overlaps.contains(&pair(graph, n, other))
                {
                    continue;
                }
                // delta's step charges go to a throwaway guard; only its
                // value is used.
                if spacing_guard.is_none() {
                    let Ok(guard) =
                        limits::WorkGuard::new(Some(context), "BinPack prefilter", i64::MAX)
                    else {
                        return false;
                    };
                    spacing_guard = Some(guard);
                }
                let Ok(d) = delta(graph, n, other, spacing_guard.as_mut().expect("spacing guard"))
                else {
                    return false;
                };
                if p.x < q.x + s.width + d && right + d > q.x && p.y < q.y + s.height + d && bottom + d > q.y {
                    return true;
                }
            }
        }
        false
    }
}
