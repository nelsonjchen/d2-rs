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

/// Go math.Round (round half away from zero) on the bits. It returns the
/// bits of `f64::round` for every input, including -0, NaN and infinities,
/// without the libm call that x86-64 baseline code makes for `round`.
#[inline]
pub(super) fn round_half_away(x: f64) -> f64 {
    let mut bits = x.to_bits();
    let exponent = (bits >> 52) & 0x7ff;
    if exponent < 1023 {
        // |x| < 1, including denormals: +-0, or +-1 from one half up.
        bits &= 1 << 63;
        if exponent == 1022 {
            bits |= 0x3ff0_0000_0000_0000;
        }
    } else if exponent < 1023 + 52 {
        // |x| >= 1 with a fractional part.
        let exponent = exponent - 1023;
        bits += (1_u64 << 51) >> exponent;
        bits &= !(0x000f_ffff_ffff_ffff >> exponent);
    }
    f64::from_bits(bits)
}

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
    // Rounded proposal -> (occupied, units of its stepped check), for the
    // proposals outside the dense window.
    memo: std::collections::HashMap<(u64, u64), (bool, u64), CellKeyBuild>,
    grid: PointGrid,
    // The rounded Y of each offset row of one ring point.
    rows: Vec<LatticeValue>,
    inserted: Vec<(u64, u64)>,
    // The node, receiver and spatial-index generation the scan table
    // describes (optimizer_unoccupied.go preparedFor), and move-to-best's
    // can_move answers for it: point -> (occupied, units with no exceptions).
    prepared: Option<(NodeId, OwnerGraphId, u64)>,
    can_move: std::collections::HashMap<(u64, u64), (bool, u64), CellKeyBuild>,
}

/// does_overlap's full scan with no exceptions for `node` placed at `p`,
/// after is_occupied's step: the answer and the units the stepped check
/// charges (optimizer_unoccupied.go scan, `units`).
fn scan_without_exceptions(
    entries: &mut [ScanEntry],
    owner: &ArenaGraph,
    node: NodeId,
    size: crate::Size,
    edge_units: u64,
    p: Point,
) -> (bool, u64) {
    let right = p.x + size.width;
    let bottom = p.y + size.height;
    let mut units = 1u64;
    for entry in entries {
        units += 1;
        if entry.kind != ScanKind::Placed {
            continue;
        }
        if p.x > entry.reach_right
            || right + 500. < entry.position.x
            || p.y > entry.reach_bottom
            || bottom + 500. < entry.position.y
        {
            continue;
        }
        units += edge_units;
        let orientation =
            owner.sized_box_orientation((p, size), (entry.position, entry.size)) as usize;
        let bit = 1u16 << orientation;
        if entry.known & bit == 0 {
            entry.delta[orientation] =
                owner_spacing_delta_at(owner, node, entry.node, p, Some(entry.position));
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

/// optimizer_unoccupied.go optimizerLatticeValue: a rounded coordinate
/// value = lattice*cell with lattice = round(v/cell); lattice is NaN when the
/// product may be inexact.
#[derive(Clone, Copy, Debug)]
struct LatticeValue {
    value: f64,
    lattice: f64,
}

const GRID_RINGS: i64 = 8;
const GRID_MAX_CELLS: i64 = 1 << 16;
// Lattice coordinates and rounded values below these bounds are exact
// integers and exact products.
const LATTICE_LIMIT: f64 = (1u64 << 40) as f64;
const VALUE_LIMIT: f64 = (1u64 << 52) as f64;

#[derive(Clone, Copy, Debug, Default)]
struct PointCell {
    units: u32,
    generation: u32,
    occupied: bool,
}

/// optimizer_unoccupied.go optimizerPointGrid: a dense memo over a window of
/// lattice cells. The rounded point (rx*cell, ry*cell) lives in cell (rx, ry)
/// when that cell is inside the window, every other point in the hash memo.
/// A point's place depends only on the point, so the two are one memo.
#[derive(Debug, Default)]
struct PointGrid {
    base_x: i64,
    base_y: i64,
    width: i64,
    height: i64,
    cells: Vec<PointCell>,
    generation: u32,
}

impl PointGrid {
    /// Empty the memo and set its window (width or height 0: no window).
    fn reset(&mut self, base_x: i64, base_y: i64, width: i64, height: i64) {
        self.generation = self.generation.wrapping_add(1);
        if self.generation == 0 {
            self.cells.fill(PointCell::default());
            self.generation = 1;
        }
        if width <= 0
            || height <= 0
            || width > GRID_MAX_CELLS
            || height > GRID_MAX_CELLS
            || width * height > GRID_MAX_CELLS
        {
            self.width = 0;
            self.height = 0;
            return;
        }
        (self.base_x, self.base_y, self.width, self.height) = (base_x, base_y, width, height);
        let need = (width * height) as usize;
        if self.cells.len() < need {
            self.cells.resize(need, PointCell::default());
        }
    }

    /// The cell of lattice coordinates (rx, ry), if inside the window.
    #[inline]
    fn index(&self, rx: f64, ry: f64) -> Option<usize> {
        if self.width == 0
            || !(-LATTICE_LIMIT..=LATTICE_LIMIT).contains(&rx)
            || !(-LATTICE_LIMIT..=LATTICE_LIMIT).contains(&ry)
        {
            return None;
        }
        let dx = rx as i64 - self.base_x;
        let dy = ry as i64 - self.base_y;
        if dx as u64 >= self.width as u64 || dy as u64 >= self.height as u64 {
            return None;
        }
        Some((dy * self.width + dx) as usize)
    }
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
        round_half_away(v / self.cell) * self.cell
    }

    /// roundToNearestCellSize with its lattice coordinate.
    #[inline]
    fn round_lattice(&self, v: f64) -> LatticeValue {
        let lattice = round_half_away(v / self.cell);
        let value = lattice * self.cell;
        if value.abs() < VALUE_LIMIT {
            LatticeValue { value, lattice }
        } else {
            // The product may be inexact: keep the value, use the hash memo.
            LatticeValue {
                value,
                lattice: f64::NAN,
            }
        }
    }

    /// centerGrid: the dense window around the median, rings up to
    /// GRID_RINGS with the node's offsets.
    fn center_grid(&mut self) {
        let cell = self.cell;
        let center_x = (self.p.x / cell).round();
        let center_y = (self.p.y / cell).round();
        let span_x = (self.size.width / cell).ceil();
        let span_y = (self.size.height / cell).ceil();
        let max = GRID_MAX_CELLS as f64;
        if !(center_x.abs() < LATTICE_LIMIT
            && center_y.abs() < LATTICE_LIMIT
            && span_x >= 0.
            && span_y >= 0.
            && span_x < max
            && span_y < max)
        {
            self.scratch.grid.reset(0, 0, 0, 0);
            return;
        }
        let (span_x, span_y) = (span_x as i64, span_y as i64);
        self.scratch.grid.reset(
            center_x as i64 - GRID_RINGS - span_x - 2,
            center_y as i64 - GRID_RINGS - span_y - 2,
            2 * GRID_RINGS + span_x + 5,
            2 * GRID_RINGS + span_y + 5,
        );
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

    /// The answer for a finite rounded proposal: from the occupancy table,
    /// or the full scan. None where the stepped check takes a path this walk
    /// does not model.
    fn evaluate(&mut self, proposed: Point) -> Option<(bool, u64)> {
        let index = self.index;
        let occupant = index
            .occupied
            .get(&key(proposed))
            .filter(|e| e.generation == index.generation)
            .map(|e| e.graph_index < self.node_count);
        match occupant {
            Some(true) => Some((true, 1)),
            // is_occupied would fail on a stale occupancy entry.
            Some(false) => None,
            None => Some(self.scan(proposed)),
        }
    }

    /// point_occupied for the rounded proposal (x, y): the dense window when
    /// its lattice cell is inside it, the hash memo otherwise.
    fn occupied(&mut self, x: LatticeValue, y: LatticeValue) -> Option<bool> {
        let proposed = Point {
            x: x.value,
            y: y.value,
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
        let answer = if let Some(cell) = self.scratch.grid.index(x.lattice, y.lattice) {
            let generation = self.scratch.grid.generation;
            let known = self.scratch.grid.cells[cell];
            if known.generation == generation {
                (known.occupied, u64::from(known.units))
            } else {
                let answer = self.evaluate(proposed)?;
                if let Ok(units) = u32::try_from(answer.1) {
                    self.scratch.grid.cells[cell] = PointCell {
                        units,
                        generation,
                        occupied: answer.0,
                    };
                }
                answer
            }
        } else {
            let point_key = key(proposed);
            if let Some(&answer) = self.scratch.memo.get(&point_key) {
                answer
            } else {
                let answer = self.evaluate(proposed)?;
                self.scratch.memo.insert(point_key, answer);
                answer
            }
        };
        self.units += answer.1;
        Some(answer.0)
    }

    /// find_unoccupied without the guard.
    fn find(&mut self, x: f64, y: f64) -> Option<bool> {
        self.units += 1;
        let skip = self.offset(x, y)?;
        if !skip
            && !self.occupied(
                self.round_lattice(self.p.x + x),
                self.round_lattice(self.p.y + y),
            )?
        {
            return Some(true);
        }
        if !self.minimize {
            return Some(false);
        }
        let (width, height, cell) = (self.size.width, self.size.height, self.cell);
        // The offset rows (j) are the same for every column (i): round them
        // once, with the same float loop.
        let mut rows = std::mem::take(&mut self.scratch.rows);
        rows.clear();
        let mut j = y - height;
        while j <= y {
            rows.push(self.round_lattice(self.p.y + j));
            j += cell;
        }
        let found = self.find_box(&rows, x, y, width, height, cell);
        self.scratch.rows = rows;
        found
    }

    /// The box of offsets of `find`, with its rows rounded.
    fn find_box(
        &mut self,
        rows: &[LatticeValue],
        x: f64,
        y: f64,
        width: f64,
        height: f64,
        cell: f64,
    ) -> Option<bool> {
        let mut i = x - width;
        while i <= x {
            let point_x = self.round_lattice(self.p.x + i);
            let mut row = 0;
            let mut j = y - height;
            while j <= y {
                let point_y = rows[row];
                row += 1;
                self.units += 1;
                if i == x && j == y {
                    j += cell;
                    continue;
                }
                if self.offset(i, j)? {
                    j += cell;
                    continue;
                }
                if !self.occupied(point_x, point_y)? {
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
        self.prepared = None;
        self.can_move.clear();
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
            walk.center_grid();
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
        if outcome.is_some() {
            scratch.prepared = Some((node, receiver, self.generation));
        }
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

impl OptimizerSpatialIndex {
    /// optimizer_unoccupied.go canMove: can_move for a leaf from the scan
    /// table the closest-unoccupied search left for it (or prepared now),
    /// with the units the stepped check charges. None where the stepped
    /// check must run (a path the table does not model).
    pub(super) fn counted_can_move(
        &mut self,
        owner: &ArenaGraph,
        receiver: OwnerGraphId,
        node: NodeId,
        point: Point,
        stable: bool,
    ) -> Option<(bool, u64)> {
        if !stable
            || owner.topology_node_owner(node).is_none()
            || self.graph != owner.topology_arena_id().map(|arena| (arena, receiver))
            || !self.occupancy_usable
            || self.spatial_usable
            || !point.x.is_finite()
            || !point.y.is_finite()
        {
            return None;
        }
        if owner.position(node) == Some(point) {
            return Some((true, 0));
        }
        // can_move's live scan for nodes that move descendants.
        if owner.nodes[node.0 as usize].is_container
            || owner.owner_is_cluster_vessel(node)
            || !owner
                .owner_graph_group_entry(
                    receiver,
                    super::owner_groups::OwnerGroupKind::Sequence,
                    Some(node),
                )
                .is_ok_and(|entry| entry.flatten().is_none())
        {
            return None;
        }
        let mut scratch = std::mem::take(&mut self.unoccupied);
        if scratch.prepared != Some((node, receiver, self.generation)) {
            if !scratch.build(owner, receiver, node, self.node_count) {
                self.unoccupied = scratch;
                return None;
            }
            scratch.prepared = Some((node, receiver, self.generation));
        }
        let point_key = key(point);
        let answer = if let Some(&answer) = scratch.can_move.get(&point_key) {
            Some(answer)
        } else {
            let occupant = self
                .occupied
                .get(&point_key)
                .filter(|e| e.generation == self.generation)
                .map(|e| e.graph_index < self.node_count);
            let answer = match occupant {
                Some(true) => Some((true, 1)),
                // is_occupied would fail on a stale occupancy entry.
                Some(false) => None,
                None => Some(scan_without_exceptions(
                    &mut scratch.entries,
                    owner,
                    node,
                    owner.nodes[node.0 as usize].rect.size,
                    owner.owner_node_incident_count(node) as u64,
                    point,
                )),
            };
            if let Some(answer) = answer {
                scratch.can_move.insert(point_key, answer);
            }
            answer
        };
        self.unoccupied = scratch;
        answer.map(|(occupied, units)| (!occupied, units))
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

    /// round_half_away is f64::round bit for bit.
    #[test]
    fn round_half_away_matches_round() {
        let mut values = vec![
            0., -0., 0.5, -0.5, 0.49999999999999994, -0.49999999999999994, 1.5, -1.5, 2.5,
            -2.5, 4503599627370495.5, 4503599627370496., 9007199254740993., 1e300, -1e300,
            f64::MIN_POSITIVE, -f64::MIN_POSITIVE, 5e-324, f64::INFINITY, f64::NEG_INFINITY,
            f64::NAN, f64::MAX, f64::MIN, 0.9999999999999999, 1.0000000000000002,
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for _ in 0..200_000 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            values.push(f64::from_bits(state));
            values.push((state % 2_000_001) as f64 / 8. - 125_000.);
        }
        for v in values {
            if v.is_nan() {
                assert!(round_half_away(v).is_nan());
            } else {
                assert_eq!(round_half_away(v).to_bits(), v.round().to_bits(), "{v:e}");
            }
        }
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
