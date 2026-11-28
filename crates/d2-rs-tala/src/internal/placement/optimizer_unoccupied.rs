// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// optimizer_unoccupied.go: the closest-unoccupied walk with counted units.
//
// While one search runs under a context whose polls cannot mutate the sized
// owner, nothing moves, so whether a rounded proposal is occupied and the
// units its stepped check charges are a pure function of the proposal. The
// counted walk visits the same rings, ring points and offsets with the same
// float sequences and checked-offset semantics as `closest_distance_value`,
// answers each rounded proposal once from a scan table of the graph members,
// and charges the stepped walk's units with one `add`. A rejected charge
// leaves the guard unchanged, so on a rejection (or wherever the walk meets
// a path it does not model) the offsets it inserted are removed and the
// stepped walk runs from the identical state.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScanKind {
    Placed,
    Own,
    Unplaced,
}

/// One graph member as does_overlap's full scan sees it while the searched
/// node is tried at other points.
#[derive(Clone, Debug)]
struct ScanEntry {
    kind: ScanKind,
    node: NodeId,
    position: Point,
    size: crate::Size,
    right: f64,
    bottom: f64,
    reach_right: f64,
    reach_bottom: f64,
    // Bit o is set when delta[o] holds the spacing for orientation o. The
    // spacing depends on the proposal only through that orientation.
    known: u16,
    delta: [f64; 9],
}

#[derive(Debug, Default)]
pub(super) struct UnoccupiedScratch {
    entries: Vec<ScanEntry>,
    // Rounded proposal -> (occupied, units of its stepped check).
    memo: std::collections::HashMap<(u64, u64), (bool, u64), CellKeyBuild>,
    inserted: Vec<(u64, u64)>,
}

struct CountedWalk<'a> {
    index: &'a OptimizerSpatialIndex,
    owner: &'a ArenaGraph,
    scratch: &'a mut UnoccupiedScratch,
    checked: &'a mut Option<CheckedOffsets>,
    node: NodeId,
    size: crate::Size,
    edge_units: u64,
    node_count: usize,
    p: Point,
    cell: f64,
    origin: Option<Point>,
    minimize: bool,
    units: u64,
}

impl CountedWalk<'_> {
    fn round(&self, v: f64) -> f64 {
        (v / self.cell).round() * self.cell
    }

    /// check_offset without the error: Some(skip), or None at the limit.
    fn offset(&mut self, x: f64, y: f64) -> Option<bool> {
        let Some(checked) = self.checked.as_mut() else {
            return Some(false);
        };
        let offset = key(Point { x, y });
        if checked.contains(&offset) {
            return Some(true);
        }
        if checked.len() >= 1_000_000 {
            return None;
        }
        checked.insert(offset);
        self.scratch.inserted.push(offset);
        Some(false)
    }

    /// does_overlap's full scan with exceptions [node], after is_occupied's
    /// step: the answer and the units the stepped check charges.
    fn scan(&mut self, p: Point) -> (bool, u64) {
        let (width, height) = (self.size.width, self.size.height);
        let right = p.x + width;
        let bottom = p.y + height;
        let mut units = 1u64;
        for entry in &mut self.scratch.entries {
            // The member step; then, for every other member, its exception.
            units += 1;
            match entry.kind {
                ScanKind::Own => continue,
                ScanKind::Unplaced => {
                    units += 1;
                    continue;
                }
                ScanKind::Placed => units += 1,
            }
            if p.x > entry.reach_right
                || right + 500. < entry.position.x
                || p.y > entry.reach_bottom
                || bottom + 500. < entry.position.y
            {
                continue;
            }
            units += self.edge_units;
            let orientation = self
                .owner
                .sized_box_orientation((p, self.size), (entry.position, entry.size))
                as usize;
            let bit = 1u16 << orientation;
            if entry.known & bit == 0 {
                entry.delta[orientation] =
                    owner_spacing_delta_at(self.owner, self.node, entry.node, p, Some(entry.position));
                entry.known |= bit;
            }
            let delta = entry.delta[orientation];
            if p.x < entry.right + delta
                && right + delta > entry.position.x
                && p.y < entry.bottom + delta
                && bottom + delta > entry.position.y
            {
                return (true, units);
            }
        }
        (false, units)
    }

    /// point_occupied for the offset (x, y). None where the stepped check
    /// takes a path this walk does not model.
    fn occupied(&mut self, x: f64, y: f64) -> Option<bool> {
        let proposed = Point {
            x: self.round(self.p.x + x),
            y: self.round(self.p.y + y),
        };
        if self
            .origin
            .is_some_and(|o| proposed.x < o.x || proposed.y < o.y)
        {
            return Some(true);
        }
        if !proposed.x.is_finite() || !proposed.y.is_finite() {
            return None;
        }
        let point_key = key(proposed);
        if let Some(&(occupied, units)) = self.scratch.memo.get(&point_key) {
            self.units += units;
            return Some(occupied);
        }
        let index = self.index;
        let occupant = index
            .occupied
            .get(&point_key)
            .filter(|e| e.generation == index.generation)
            .map(|e| e.graph_index < self.node_count);
        let answer = match occupant {
            Some(true) => (true, 1),
            // is_occupied would fail on a stale occupancy entry.
            Some(false) => return None,
            None => self.scan(proposed),
        };
        self.scratch.memo.insert(point_key, answer);
        self.units += answer.1;
        Some(answer.0)
    }

    /// find_unoccupied without the guard.
    fn find(&mut self, x: f64, y: f64) -> Option<bool> {
        self.units += 1;
        let skip = self.offset(x, y)?;
        if !skip && !self.occupied(x, y)? {
            return Some(true);
        }
        if !self.minimize {
            return Some(false);
        }
        let (width, height, cell) = (self.size.width, self.size.height, self.cell);
        let mut i = x - width;
        while i <= x {
            let mut j = y - height;
            while j <= y {
                self.units += 1;
                if i == x && j == y {
                    j += cell;
                    continue;
                }
                if self.offset(i, j)? {
                    j += cell;
                    continue;
                }
                if !self.occupied(i, j)? {
                    return Some(true);
                }
                j += cell;
            }
            i += cell;
        }
        Some(false)
    }

    /// closest_distance_value's rings: Some(Some(ring)) when found,
    /// Some(None) when no ring up to 100 has a placement.
    fn run(&mut self) -> Option<Option<u32>> {
        let (p, cell, origin) = (self.p, self.cell, self.origin);
        for current in 0..=100u32 {
            self.units += 1;
            let distance = f64::from(current) * cell;
            let mut x = distance;
            let mut y = 0.;
            while x >= -distance {
                self.units += 1;
                if y != 0. {
                    let candidate = Point {
                        x: self.round(p.x + x),
                        y: self.round(p.y - y),
                    };
                    if origin.is_none_or(|o| candidate.x >= o.x && candidate.y >= o.y)
                        && self.find(x, -y)?
                    {
                        return Some(Some(current));
                    }
                }
                let candidate = Point {
                    x: self.round(p.x + x),
                    y: self.round(p.y + y),
                };
                if origin.is_none_or(|o| candidate.x >= o.x && candidate.y >= o.y)
                    && self.find(x, y)?
                {
                    return Some(Some(current));
                }
                if x > 0. {
                    y += cell;
                } else {
                    y -= cell;
                }
                x -= cell;
            }
        }
        Some(None)
    }
}

impl UnoccupiedScratch {
    /// Snapshot the receiver's members for `node`. False where the stepped
    /// scan would stop with an error or take the indexed path.
    fn build(&mut self, owner: &ArenaGraph, receiver: OwnerGraphId, node: NodeId, count: usize) -> bool {
        self.entries.clear();
        self.memo.clear();
        self.inserted.clear();
        let Ok(header) = owner.owner_graph_members_read(receiver) else {
            return false;
        };
        if header.len() != count || header.len() > 10000 {
            return false;
        }
        for other in header.borrowed_slots() {
            let Some(other) = other else {
                return false;
            };
            let size = owner.nodes[other.0 as usize].rect.size;
            let (kind, position) = match owner.position(other) {
                _ if other == node => (ScanKind::Own, Point { x: 0., y: 0. }),
                None => (ScanKind::Unplaced, Point { x: 0., y: 0. }),
                Some(position) => (ScanKind::Placed, position),
            };
            let right = position.x + size.width;
            let bottom = position.y + size.height;
            self.entries.push(ScanEntry {
                kind,
                node: other,
                position,
                size,
                right,
                bottom,
                reach_right: right + 500.,
                reach_bottom: bottom + 500.,
                known: 0,
                delta: [0.; 9],
            });
        }
        true
    }
}

impl OptimizerSpatialIndex {
    /// The counted closest-unoccupied search, or None where the stepped
    /// search must run instead (from the identical guard and checked state).
    #[allow(clippy::too_many_arguments)]
    fn closest_distance_counted(
        &mut self,
        owner: &mut ArenaGraph,
        receiver: OwnerGraphId,
        node: Option<NodeId>,
        point: Option<&dyn SpatialPoint>,
        cell: f64,
        origin: Option<Point>,
        minimize: bool,
        checked: &mut Option<CheckedOffsets>,
        guard: &mut OptimizationWorkGuard<'_>,
    ) -> Option<Result<f64, OptimizationError>> {
        if !guard.context().stable_sized_owner() {
            return None;
        }
        let (Some(node), Some(point)) = (node, point) else {
            return None;
        };
        if owner.topology_node_owner(node) != Some(receiver)
            || owner.position(node).is_none()
            || !(cell > 0. && cell.is_finite())
            || checked.as_ref().is_some_and(|map| map.len() > 1_000_000)
            || self.graph != owner.topology_arena_id().map(|arena| (arena, receiver))
            || !self.occupancy_usable
            || self.spatial_usable
        {
            return None;
        }
        let mut scratch = std::mem::take(&mut self.unoccupied);
        let shared: &ArenaGraph = owner;
        let outcome = if scratch.build(shared, receiver, node, self.node_count) {
            let mut walk = CountedWalk {
                index: self,
                owner: shared,
                scratch: &mut scratch,
                checked: &mut *checked,
                node,
                size: shared.nodes[node.0 as usize].rect.size,
                edge_units: shared.owner_node_incident_count(node) as u64,
                node_count: self.node_count,
                p: point.get(),
                cell,
                origin,
                minimize,
                units: 0,
            };
            walk.run().map(|found| (found, walk.units))
        } else {
            None
        };
        let rollback = |scratch: &mut UnoccupiedScratch, checked: &mut Option<CheckedOffsets>| {
            if let Some(checked) = checked.as_mut() {
                for offset in &scratch.inserted {
                    checked.remove(offset);
                }
            }
        };
        let Some((found, units)) = outcome else {
            rollback(&mut scratch, checked);
            self.unoccupied = scratch;
            return None;
        };
        if units > 0 {
            #[cfg(feature = "diagnostic-traces")]
            let charged = guard.add_with_owner(units, owner);
            #[cfg(not(feature = "diagnostic-traces"))]
            let charged = guard.add(units);
            match charged {
                Ok(()) => {}
                Err(OptimizationError::ResourceLimit { .. }) => {
                    rollback(&mut scratch, checked);
                    self.unoccupied = scratch;
                    return None;
                }
                Err(error) => {
                    self.unoccupied = scratch;
                    return Some(Err(error));
                }
            }
        }
        self.unoccupied = scratch;
        Some(match found {
            Some(ring) => Ok(f64::from(ring)),
            None => Err(closest_distance_not_found(owner, node, point)),
        })
    }
}

#[cfg(test)]
mod unoccupied_tests {
    use super::*;
    use crate::internal::limits::{Context, ContextError};
    use std::cell::Cell;

    struct SearchContext {
        stable: bool,
        polls: Cell<usize>,
    }
    impl Context for SearchContext {
        fn stable_sized_owner(&self) -> bool {
            self.stable
        }
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<ContextError> {
            self.polls.set(self.polls.get() + 1);
            None
        }
    }

    fn crowded() -> ArenaGraph {
        let mut input = crate::Graph::default();
        for i in 0..12 {
            input.add_node(crate::Node::new(
                format!("n{i}"),
                crate::Size {
                    width: 20. + f64::from(i % 3) * 10.,
                    height: 20. + f64::from(i % 2) * 15.,
                },
            ));
        }
        for (source, target) in [(0, 1), (0, 2), (1, 3), (4, 5), (0, 6), (7, 8), (0, 1)] {
            input.add_edge(crate::Edge {
                source: NodeId(source),
                target: NodeId(target),
            });
        }
        let mut owner = ArenaGraph::from_input(&input);
        for i in 0..12u32 {
            owner.set_position(
                NodeId(i),
                Point {
                    x: f64::from(i % 4) * 45.,
                    y: f64::from(i / 4) * 40.,
                },
            );
        }
        owner
    }

    /// The counted walk returns the stepped walk's result, charges its
    /// units and leaves its checked offsets, also when the budget ends the
    /// search part-way (the counted charge is rejected and the stepped walk
    /// replays from the same state).
    #[test]
    fn counted_closest_distance_matches_the_stepped_search() {
        let mut failures = 0;
        for budget in [u64::MAX, 1, 40, 400, 2_000, 9_000] {
            for (node, origin, minimize, with_checked, median) in [
                (0, None, true, true, Point { x: 50., y: 40. }),
                (0, None, false, false, Point { x: 50., y: 40. }),
                (5, Some(Point { x: 0., y: 0. }), true, true, Point { x: 10., y: 10. }),
                (9, Some(Point { x: 40., y: 20. }), true, false, Point { x: 95., y: 81. }),
                (3, None, true, true, Point { x: -0., y: 77. }),
            ] {
                let outcomes = [false, true].map(|stable| {
                    let context = SearchContext {
                        stable,
                        polls: Cell::new(0),
                    };
                    let mut owner = crowded();
                    let mut index = OptimizerSpatialIndex::default();
                    let mut guard =
                        OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
                    index.rebuild(&mut owner, OwnerGraphId(0), &mut guard).unwrap();
                    guard.set_limit(guard.used().saturating_add(budget));
                    let mut checked = with_checked.then(CheckedOffsets::default);
                    if let Some(checked) = checked.as_mut() {
                        checked.insert(key(Point { x: 10., y: 0. }));
                    }
                    let result = index.closest_distance(
                        &mut owner,
                        OwnerGraphId(0),
                        Some(NodeId(node)),
                        Some(&median),
                        10.,
                        origin,
                        minimize,
                        &mut checked,
                        &mut guard,
                    );
                    let checked = checked.map(|checked| {
                        let mut keys = checked.into_iter().collect::<Vec<_>>();
                        keys.sort_unstable();
                        keys
                    });
                    ((format!("{result:?}"), guard.used(), checked), context.polls.get())
                });
                assert_eq!(outcomes[0].0, outcomes[1].0, "node {node} budget {budget}");
                if budget == u64::MAX {
                    // The counted walk ran: it skips the per-check polls.
                    assert!(outcomes[1].1 < outcomes[0].1);
                }
                failures += usize::from(outcomes[0].0.0.starts_with("Err"));
            }
        }
        assert!(failures >= 5, "budget failures exercised: {failures}");
    }
}
