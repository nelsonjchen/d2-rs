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
    right: f64,
    bottom: f64,
    reach_right: f64,
    reach_bottom: f64,
    // Bit o is set when delta[o] holds the spacing for orientation o. The
    // spacing depends on the proposal only through that orientation.
    known: u16,
    delta: [f64; 9],
}

/// `known` bit 15: `delta[0]` is the spacing for every orientation.
/// Orientations use bits 0–8.
const CONSTANT_DELTA: u16 = 1 << 15;

impl ScanEntry {
    /// Port the counted scan's orientation test using its stored box edges.
    fn orientation(&self, point: Point, right: f64, bottom: f64) -> super::Orientation {
        use super::Orientation::{
            Bottom, BottomLeft, BottomRight, Left, None, Right, Top, TopLeft, TopRight,
        };

        if bottom < self.position.y {
            if right < self.position.x {
                return TopLeft;
            }
            if self.right < point.x {
                return TopRight;
            }
            return Top;
        }
        if self.bottom < point.y {
            if right < self.position.x {
                return BottomLeft;
            }
            if self.right < point.x {
                return BottomRight;
            }
            return Bottom;
        }
        if self.right < point.x {
            return Right;
        }
        if right < self.position.x {
            return Left;
        }
        None
    }
}

/// Union of placed members' reach boxes. A proposal that misses the union
/// cannot pass the per-entry reach test in `scan_members`, so the scan's
/// units and exception count are closed form (optimizer_unoccupied.go:251-272
/// plus the leading unit in evaluate at :525). A non-finite placed box
/// disables the form and the scan runs.
#[derive(Clone, Copy, Debug)]
struct ScanReach {
    min_left: f64,
    min_top: f64,
    max_reach_right: f64,
    max_reach_bottom: f64,
    own: u16,
    placed: bool,
    closed: bool,
}

impl Default for ScanReach {
    fn default() -> Self {
        Self {
            min_left: 0.,
            min_top: 0.,
            max_reach_right: 0.,
            max_reach_bottom: 0.,
            own: 0,
            placed: false,
            closed: true,
        }
    }
}

impl ScanReach {
    /// Full scan. Used until `build` finishes the table.
    fn open_scan() -> Self {
        Self {
            closed: false,
            ..Self::default()
        }
    }

    fn from_entries(entries: &[ScanEntry]) -> Self {
        let mut reach = Self::default();
        for entry in entries {
            if entry.kind == ScanKind::Own {
                reach.own = reach.own.saturating_add(1);
                continue;
            }
            if entry.kind != ScanKind::Placed {
                continue;
            }
            let left = entry.position.x;
            let top = entry.position.y;
            let right = entry.reach_right;
            let bottom = entry.reach_bottom;
            if !left.is_finite() || !top.is_finite() || !right.is_finite() || !bottom.is_finite() {
                reach.closed = false;
                continue;
            }
            if !reach.placed {
                reach.min_left = left;
                reach.min_top = top;
                reach.max_reach_right = right;
                reach.max_reach_bottom = bottom;
                reach.placed = true;
                continue;
            }
            reach.min_left = reach.min_left.min(left);
            reach.min_top = reach.min_top.min(top);
            reach.max_reach_right = reach.max_reach_right.max(right);
            reach.max_reach_bottom = reach.max_reach_bottom.max(bottom);
        }
        reach
    }

    /// True when every placed entry fails the scan's reach test. Empty
    /// placed sets (only self and unplaced) always separate.
    fn separates(&self, x: f64, y: f64, reach_right: f64, reach_bottom: f64) -> bool {
        if !self.closed {
            return false;
        }
        if !self.placed {
            return true;
        }
        x > self.max_reach_right
            || reach_right < self.min_left
            || y > self.max_reach_bottom
            || reach_bottom < self.min_top
    }

    fn closed_answer(self, entries: usize) -> PointAnswer {
        debug_assert!(entries <= 10_000);
        debug_assert!(usize::from(self.own) <= entries);
        PointAnswer {
            units: 1 + entries as u64,
            exceptions: (entries as u16) - self.own,
            blocker: PointBlocker::OPEN,
        }
    }
}

#[derive(Debug, Default)]
pub(super) struct UnoccupiedScratch {
    entries: Vec<ScanEntry>,
    reach: ScanReach,
    spacing: SpacingEdges,
    // Both consumers use this memo and the dense window. Only their work
    // charges differ when overlap is checked with a self exception.
    memo: std::collections::HashMap<(u64, u64), PointAnswer, CellKeyBuild>,
    size: crate::Size,
    edge_units: u64,
    grid: PointGrid,
    // The rounded Y of each offset row of one ring point.
    rows: Vec<LatticeValue>,
    inserted: Vec<(u64, u64)>,
    // The node, receiver and spatial-index generation the scan table
    // describes (optimizer_unoccupied.go preparedFor).
    prepared: Option<(NodeId, OwnerGraphId, u64)>,
    // Every placed member stores an orientation-independent delta.
    constant_spacing: bool,
    // Some, but not every, placed member stores that delta.
    any_constant: bool,
    #[cfg(feature = "diagnostic-traces")]
    verify_spacing: bool,
}

/// A point's overlap result and charge with no exceptions. The nearest
/// open position search adds one unit for each visited member other than self
/// to account for its one-element exception slice.
#[derive(Clone, Copy, Debug)]
struct PointAnswer {
    units: u64,
    exceptions: u16,
    blocker: PointBlocker,
}

/// Zero means open, and the maximum value means an overlap. An exact
/// occupant stores its one-based member ordinal, which is also the number
/// of steps a live occupancy scan takes to reach it.
#[derive(Clone, Copy, Debug, Default)]
struct PointBlocker(u16);

impl PointBlocker {
    const OPEN: Self = Self(0);
    const OVERLAP: Self = Self(u16::MAX);

    fn occupied(self) -> bool {
        self.0 != 0
    }

    fn movement_units(self, units: u64, full_scan_count: Option<usize>) -> u64 {
        match full_scan_count {
            None => units,
            Some(count) if self.0 == 0 || self.0 == u16::MAX => (count as u64) + units - 1,
            Some(_) => u64::from(self.0),
        }
    }
}

struct OccupancyLookup<'a> {
    slots: &'a std::collections::HashMap<(u64, u64), Occupied, CellKeyBuild>,
    generation: u64,
    node_count: usize,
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
    exceptions: u16,
    blocker: PointBlocker,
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
    occupancy: OccupancyLookup<'a>,
    owner: &'a ArenaGraph,
    scratch: &'a mut UnoccupiedScratch,
    checked: &'a mut Option<CheckedOffsets>,
    node: NodeId,
    size: crate::Size,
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

    /// Occupancy at a rounded proposal, including the nearest search's
    /// one-element exception slice in its work charge.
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
        let answer = self.scratch.point_answer(
            self.owner,
            self.node,
            &self.occupancy,
            proposed,
            Point {
                x: x.lattice,
                y: y.lattice,
            },
        )?;
        self.units += answer.units + u64::from(answer.exceptions);
        Some(answer.blocker.occupied())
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
    fn build(
        &mut self,
        owner: &ArenaGraph,
        receiver: OwnerGraphId,
        node: NodeId,
        count: usize,
    ) -> bool {
        self.entries.clear();
        // A failed build must not answer from the previous table's window.
        self.reach = ScanReach::open_scan();
        self.spacing.begin();
        #[cfg(feature = "diagnostic-traces")]
        {
            self.verify_spacing = crate::internal::trace_env_enabled("D2RS_VERIFY_SCORING_VIEW");
        }
        self.memo.clear();
        self.inserted.clear();
        self.prepared = None;
        self.constant_spacing = false;
        self.any_constant = false;
        self.grid.reset(0, 0, 0, 0);
        self.size = owner.nodes[node.0 as usize].rect.size;
        self.edge_units = owner.owner_node_incident_count(node) as u64;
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
                right,
                bottom,
                reach_right: right + 500.,
                reach_bottom: bottom + 500.,
                known: 0,
                delta: [0.; 9],
            });
        }
        // DeltaTo ignores the proposal when gaps, loops and margins do not
        // depend on orientation. Store that value so the scan skips the
        // orientation test. The table is rebuilt when those inputs change.
        // A search node with loops or margins cannot have a constant pair,
        // so that table keeps the original orientation loop and does not
        // walk incident edges here.
        let members = self.entries.len();
        let search_fixed = spacing_orientation_inputs_fixed(&owner.nodes[node.0 as usize]);
        let mut all_constant = true;
        let mut any_constant = false;
        if search_fixed {
            for index in 0..members {
                if self.entries[index].kind != ScanKind::Placed {
                    continue;
                }
                let other = self.entries[index].node;
                if !spacing_orientation_inputs_fixed(&owner.nodes[other.0 as usize]) {
                    all_constant = false;
                    continue;
                }
                let edges = self.spacing.maxima(owner, node, other);
                let Some(delta) = orientation_independent_delta(
                    &owner.nodes[node.0 as usize],
                    &owner.nodes[other.0 as usize],
                    edges,
                ) else {
                    all_constant = false;
                    continue;
                };
                self.entries[index].known = CONSTANT_DELTA;
                self.entries[index].delta[0] = delta;
                any_constant = true;
            }
        } else if self
            .entries
            .iter()
            .any(|entry| entry.kind == ScanKind::Placed)
        {
            all_constant = false;
        }
        self.constant_spacing = all_constant;
        self.any_constant = any_constant;
        #[cfg(feature = "diagnostic-traces")]
        {
            if self.constant_spacing {
                crate::internal::call_counts::count!(UnoccupiedTableConstant);
            } else if self.any_constant {
                crate::internal::call_counts::count!(UnoccupiedTableMixed);
            } else {
                crate::internal::call_counts::count!(UnoccupiedTableVariable);
            }
        }
        self.reach = ScanReach::from_entries(&self.entries);
        true
    }

    /// Read an already-visited lattice point or hash entry, or evaluate and
    /// record it once in the same memo for both search and movement.
    fn point_answer(
        &mut self,
        owner: &ArenaGraph,
        node: NodeId,
        occupancy: &OccupancyLookup<'_>,
        point: Point,
        lattice: Point,
    ) -> Option<PointAnswer> {
        if let Some(cell) = self.grid.index(lattice.x, lattice.y) {
            let known = self.grid.cells[cell];
            let generation = self.grid.generation;
            if known.generation == generation {
                return Some(PointAnswer {
                    units: u64::from(known.units),
                    exceptions: known.exceptions,
                    blocker: known.blocker,
                });
            }
            let answer = self.evaluate(owner, node, occupancy, point, key(point))?;
            if let Ok(units) = u32::try_from(answer.units) {
                self.grid.cells[cell] = PointCell {
                    units,
                    generation,
                    exceptions: answer.exceptions,
                    blocker: answer.blocker,
                };
            }
            return Some(answer);
        }
        let point_key = key(point);
        if let Some(&answer) = self.memo.get(&point_key) {
            return Some(answer);
        }
        let answer = self.evaluate(owner, node, occupancy, point, point_key)?;
        self.memo.insert(point_key, answer);
        Some(answer)
    }

    fn evaluate(
        &mut self,
        owner: &ArenaGraph,
        node: NodeId,
        occupancy: &OccupancyLookup<'_>,
        point: Point,
        point_key: (u64, u64),
    ) -> Option<PointAnswer> {
        let mut answer = PointAnswer {
            units: 1,
            exceptions: 0,
            blocker: PointBlocker::OPEN,
        };
        if let Some(entry) = occupancy
            .slots
            .get(&point_key)
            .filter(|entry| entry.generation == occupancy.generation)
        {
            // A stale index is an error in the stepped check. Build bounds
            // the member count to 10,000.
            if entry.graph_index >= occupancy.node_count {
                return None;
            }
            answer.blocker = PointBlocker((entry.graph_index + 1) as u16);
            return Some(answer);
        }
        let right = point.x + self.size.width;
        let bottom = point.y + self.size.height;
        let reach_right = right + 500.;
        let reach_bottom = bottom + 500.;
        // optimizer_unoccupied.go:251-272 continues every entry that is self,
        // unplaced, or outside the +500 reach box. When that is the whole
        // table, units and the exception count are closed form and the
        // overlap bit stays clear. Occupancy was already consulted, so an
        // exact top-left hit still returns above, including a placed box
        // that does not contain its own top-left.
        if self
            .reach
            .separates(point.x, point.y, reach_right, reach_bottom)
        {
            #[cfg(feature = "diagnostic-traces")]
            {
                crate::internal::call_counts::count!(UnoccupiedScanSeparated);
                if self.verify_spacing {
                    let scanned = self.scan_members(
                        owner,
                        node,
                        point,
                        right,
                        bottom,
                        reach_right,
                        reach_bottom,
                    );
                    let closed = self.reach.closed_answer(self.entries.len());
                    assert_eq!(scanned.units, closed.units);
                    assert_eq!(scanned.exceptions, closed.exceptions);
                    assert_eq!(scanned.blocker.0, closed.blocker.0);
                }
            }
            return Some(self.reach.closed_answer(self.entries.len()));
        }
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(UnoccupiedScan);
        Some(self.scan_members(owner, node, point, right, bottom, reach_right, reach_bottom))
    }

    #[inline(always)]
    fn scan_members(
        &mut self,
        owner: &ArenaGraph,
        node: NodeId,
        point: Point,
        right: f64,
        bottom: f64,
        reach_right: f64,
        reach_bottom: f64,
    ) -> PointAnswer {
        // One branch per scan, not per entry. An all-constant table reads
        // the stored delta. An all-variable table keeps the orientation
        // loop with no extra test. Only a mixed table checks the bit.
        if self.constant_spacing {
            self.scan_entries::<true, false>(
                owner,
                node,
                point,
                right,
                bottom,
                reach_right,
                reach_bottom,
            )
        } else if self.any_constant {
            self.scan_entries::<false, true>(
                owner,
                node,
                point,
                right,
                bottom,
                reach_right,
                reach_bottom,
            )
        } else {
            self.scan_entries::<false, false>(
                owner,
                node,
                point,
                right,
                bottom,
                reach_right,
                reach_bottom,
            )
        }
    }

    /// CONSTANT: every placed entry stores delta[0]. MIXED: only some do.
    #[inline(always)]
    fn scan_entries<const CONSTANT: bool, const MIXED: bool>(
        &mut self,
        owner: &ArenaGraph,
        node: NodeId,
        point: Point,
        right: f64,
        bottom: f64,
        reach_right: f64,
        reach_bottom: f64,
    ) -> PointAnswer {
        let mut answer = PointAnswer {
            units: 1,
            exceptions: 0,
            blocker: PointBlocker::OPEN,
        };
        for entry in &mut self.entries {
            answer.units += 1;
            if entry.kind == ScanKind::Own {
                continue;
            }
            // build bounds the member count to 10,000.
            answer.exceptions += 1;
            if entry.kind == ScanKind::Unplaced
                || point.x > entry.reach_right
                || reach_right < entry.position.x
                || point.y > entry.reach_bottom
                || reach_bottom < entry.position.y
            {
                continue;
            }
            answer.units += self.edge_units;
            // DeltaTo's early return ignores the proposal. The table stored
            // that value, so the overlap test does not compute orientation.
            let delta = if CONSTANT {
                entry.delta[0]
            } else if MIXED && entry.known & CONSTANT_DELTA != 0 {
                entry.delta[0]
            } else {
                let orientation = entry.orientation(point, right, bottom);
                let index = orientation as usize;
                let bit = 1u16 << index;
                if entry.known & bit == 0 {
                    // Charge the full edge scan above even though the stable
                    // table reuses its ordered edge maxima on every miss.
                    let edges = self.spacing.maxima(owner, node, entry.node);
                    let first = &owner.nodes[node.0 as usize];
                    let second = &owner.nodes[entry.node.0 as usize];
                    let delta = spacing_delta_with_edges(first, second, edges, || orientation);
                    #[cfg(feature = "diagnostic-traces")]
                    if self.verify_spacing {
                        let live = owner.position(entry.node).expect("placed scan member");
                        assert_eq!(entry.position.x.to_bits(), live.x.to_bits());
                        assert_eq!(entry.position.y.to_bits(), live.y.to_bits());
                        assert_eq!(
                            orientation,
                            owner.sized_box_orientation(
                                (point, first.rect.size),
                                (live, second.rect.size)
                            )
                        );
                        let direct =
                            owner_spacing_delta_at(owner, node, entry.node, point, Some(live));
                        assert_eq!(delta.to_bits(), direct.to_bits());
                        crate::internal::call_counts::count!(ScoringViewCountedSpacingVerified);
                    }
                    entry.delta[index] = delta;
                    entry.known |= bit;
                }
                entry.delta[index]
            };
            if point.x < entry.right + delta
                && right + delta > entry.position.x
                && point.y < entry.bottom + delta
                && bottom + delta > entry.position.y
            {
                answer.blocker = PointBlocker::OVERLAP;
                break;
            }
        }
        answer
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
                occupancy: OccupancyLookup {
                    slots: &self.occupied,
                    generation: self.generation,
                    node_count: self.node_count,
                },
                owner: shared,
                size: scratch.size,
                scratch: &mut scratch,
                checked: &mut *checked,
                node,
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
    /// Prepare once for the candidate sweep. Go reuses the scan table for
    /// descendant moves if the movement's other nodes are outside the
    /// receiver. The returned flag selects the live occupancy scan's units.
    pub(super) fn prepare_counted_move(
        &mut self,
        owner: &ArenaGraph,
        receiver: OwnerGraphId,
        node: NodeId,
        mut moved: impl Iterator<Item = NodeId>,
    ) -> Option<bool> {
        if owner.topology_node_owner(node) != Some(receiver)
            || self.graph != owner.topology_arena_id().map(|arena| (arena, receiver))
            || !self.occupancy_usable
            || self.spatial_usable
        {
            return None;
        }
        let full_occupancy_scan = owner.nodes[node.0 as usize].is_container
            || owner.owner_is_cluster_vessel(node)
            || owner
                .owner_graph_group_entry(
                    receiver,
                    super::owner_groups::OwnerGroupKind::Sequence,
                    Some(node),
                )
                .ok()?
                .flatten()
                .is_some();
        let scratch = &mut self.unoccupied;
        if scratch.prepared != Some((node, receiver, self.generation))
            && !scratch.build(owner, receiver, node, self.node_count)
        {
            return None;
        }
        // A move can change the scan's inputs. Only the immediately
        // preceding search may offer its prepared table to a sweep.
        scratch.prepared = None;
        if full_occupancy_scan
            && moved.any(|moved| {
                let allocation = owner.owner_bound_point_allocation(moved);
                if moved == node && allocation.is_none() {
                    return false;
                }
                scratch.entries.iter().any(|entry| {
                    entry.node != node
                        && (entry.node == moved
                            || allocation.is_some_and(|allocation| {
                                owner.owner_bound_point_allocation(entry.node) == Some(allocation)
                            }))
                })
            })
        {
            return None;
        }
        Some(full_occupancy_scan)
    }

    /// Answer a proposal using the table admitted for the current sweep.
    pub(super) fn counted_can_move(
        &mut self,
        owner: &ArenaGraph,
        node: NodeId,
        point: Point,
        current: Option<Point>,
        cell: f64,
        full_occupancy_scan: bool,
    ) -> Option<(bool, u64)> {
        if !point.x.is_finite() || !point.y.is_finite() {
            return None;
        }
        if current == Some(point) {
            return Some((true, 0));
        }
        let scratch = &mut self.unoccupied;
        // Recover lattice coordinates only for an exact rounded point.
        // Anything else uses the same normalized bit key as occupancy.
        let mut lattice = Point {
            x: f64::NAN,
            y: f64::NAN,
        };
        if scratch.grid.width != 0 {
            let rx = point.x / cell;
            let ry = point.y / cell;
            if rx == rx.trunc()
                && ry == ry.trunc()
                && point.x.abs() < VALUE_LIMIT
                && point.y.abs() < VALUE_LIMIT
                && rx * cell == point.x
                && ry * cell == point.y
            {
                lattice = Point { x: rx, y: ry };
            }
        }
        let occupancy = OccupancyLookup {
            slots: &self.occupied,
            generation: self.generation,
            node_count: self.node_count,
        };
        let answer = scratch.point_answer(owner, node, &occupancy, point, lattice)?;
        let units = answer
            .blocker
            .movement_units(answer.units, full_occupancy_scan.then_some(self.node_count));
        Some((!answer.blocker.occupied(), units))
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
            0.,
            -0.,
            0.5,
            -0.5,
            0.49999999999999994,
            -0.49999999999999994,
            1.5,
            -1.5,
            2.5,
            -2.5,
            4503599627370495.5,
            4503599627370496.,
            9007199254740993.,
            1e300,
            -1e300,
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            5e-324,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            f64::MAX,
            f64::MIN,
            0.9999999999999999,
            1.0000000000000002,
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

    /// A proposal outside every placed reach box has the scan's closed-form
    /// charge, and that charge matches the live overlap scan. An exact
    /// occupancy hit still wins when the window would have separated.
    #[test]
    fn separated_scan_matches_the_member_loop_and_the_live_charge() {
        let mut owner = crowded();
        let receiver = OwnerGraphId(0);
        let node = NodeId(0);
        let context = SearchContext {
            stable: true,
            polls: Cell::new(0),
        };
        let mut index = OptimizerSpatialIndex::default();
        let mut guard = OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        assert_eq!(
            index.prepare_counted_move(&owner, receiver, node, [node].into_iter()),
            Some(false),
        );
        assert!(index.unoccupied.reach.closed);
        assert!(index.unoccupied.reach.placed);
        let mut constant = 0;
        for entry in &index.unoccupied.entries {
            if entry.kind != ScanKind::Placed {
                continue;
            }
            assert_ne!(
                entry.known & CONSTANT_DELTA,
                0,
                "a plain pair stores one spacing"
            );
            let probe = Point {
                x: entry.right + 10.,
                y: entry.position.y,
            };
            assert_eq!(
                owner_spacing_delta_at(&owner, node, entry.node, probe, Some(entry.position))
                    .to_bits(),
                entry.delta[0].to_bits(),
            );
            constant += 1;
        }
        assert!(constant > 0);
        assert!(index.unoccupied.constant_spacing);

        let mut far = 0;
        let mut near = 0;
        for x in [-4000., -200., 0., 45., 180., 4000.] {
            for y in [-4000., -200., 0., 40., 160., 4000.] {
                let point = Point { x, y };
                let right = point.x + index.unoccupied.size.width;
                let bottom = point.y + index.unoccupied.size.height;
                let reach_right = right + 500.;
                let reach_bottom = bottom + 500.;
                let separates =
                    index
                        .unoccupied
                        .reach
                        .separates(point.x, point.y, reach_right, reach_bottom);
                let scanned = index.unoccupied.scan_members(
                    &owner,
                    node,
                    point,
                    right,
                    bottom,
                    reach_right,
                    reach_bottom,
                );
                if separates {
                    let closed = index
                        .unoccupied
                        .reach
                        .closed_answer(index.unoccupied.entries.len());
                    assert_eq!(scanned.units, closed.units, "{point:?}");
                    assert_eq!(scanned.exceptions, closed.exceptions, "{point:?}");
                    assert_eq!(scanned.blocker.0, PointBlocker::OPEN.0, "{point:?}");
                    far += 1;
                } else {
                    near += 1;
                }
            }
        }
        assert!(far > 0, "a proposal must fall outside every reach box");
        assert!(near > 0, "a proposal must still walk the member table");

        for point in [
            Point {
                x: 4000.,
                y: -4000.,
            },
            Point { x: 20., y: 30. },
        ] {
            let (allowed, units) = index
                .counted_can_move(&owner, node, point, None, 20., false)
                .unwrap();
            let before = guard.used();
            assert_eq!(
                index
                    .can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard)
                    .unwrap(),
                allowed,
                "{point:?}"
            );
            assert_eq!(guard.used() - before, units, "{point:?}");
        }
    }

    /// A margin makes DeltaTo orientation-dependent, so that pair keeps the
    /// orientation path. The overlap charge still matches the live scan.
    #[test]
    fn margin_spacing_keeps_the_orientation_path_and_the_live_charge() {
        let mut owner = crowded();
        owner.nodes[1].layout_margins.top = 4.;
        let receiver = OwnerGraphId(0);
        let node = NodeId(0);
        let context = SearchContext {
            stable: true,
            polls: Cell::new(0),
        };
        let mut index = OptimizerSpatialIndex::default();
        let mut guard = OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        assert!(
            index
                .unoccupied
                .build(&owner, receiver, node, index.node_count)
        );
        let margined = index
            .unoccupied
            .entries
            .iter()
            .find(|entry| entry.node == NodeId(1))
            .expect("placed neighbor");
        assert_eq!(margined.known & CONSTANT_DELTA, 0);
        assert!(!index.unoccupied.constant_spacing);
        assert!(index.unoccupied.any_constant);
        assert!(
            index.unoccupied.entries.iter().any(|entry| {
                entry.kind == ScanKind::Placed && entry.known & CONSTANT_DELTA != 0
            })
        );
        for point in [
            Point { x: 20., y: 30. },
            Point {
                x: 4000.,
                y: -4000.,
            },
        ] {
            let (allowed, units) = index
                .counted_can_move(&owner, node, point, None, 20., false)
                .unwrap();
            let before = guard.used();
            assert_eq!(
                index
                    .can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard)
                    .unwrap(),
                allowed,
                "{point:?}"
            );
            assert_eq!(guard.used() - before, units, "{point:?}");
        }
        owner.nodes[0].layout_margins.top = 4.;
        assert!(
            index
                .unoccupied
                .build(&owner, receiver, node, index.node_count)
        );
        assert!(!index.unoccupied.constant_spacing);
        assert!(!index.unoccupied.any_constant);
        let point = Point { x: 20., y: 30. };
        let (allowed, units) = index
            .counted_can_move(&owner, node, point, None, 20., false)
            .unwrap();
        let before = guard.used();
        assert_eq!(
            index
                .can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard)
                .unwrap(),
            allowed,
        );
        assert_eq!(guard.used() - before, units);
    }

    #[test]
    fn occupancy_hit_precedes_a_separating_window() {
        let mut scratch = UnoccupiedScratch::default();
        scratch.size = crate::Size {
            width: 10.,
            height: 10.,
        };
        scratch.entries.push(ScanEntry {
            kind: ScanKind::Placed,
            node: NodeId(1),
            position: Point { x: 0., y: 0. },
            right: -600.,
            bottom: -600.,
            reach_right: -100.,
            reach_bottom: -100.,
            known: 0,
            delta: [0.; 9],
        });
        scratch.reach = ScanReach::from_entries(&scratch.entries);
        assert!(scratch.reach.separates(0., 0., 510., 510.));
        let point = Point { x: 0., y: 0. };
        let mut slots = std::collections::HashMap::with_hasher(CellKeyBuild::default());
        slots.insert(
            key(point),
            Occupied {
                point,
                graph_index: 3,
                generation: 1,
            },
        );
        let occupancy = OccupancyLookup {
            slots: &slots,
            generation: 1,
            node_count: 12,
        };
        let owner = crowded();
        let answer = scratch
            .evaluate(&owner, NodeId(0), &occupancy, point, key(point))
            .unwrap();
        assert_eq!(answer.blocker.0, 4);
        assert_eq!(answer.units, 1);
        assert_eq!(answer.exceptions, 0);

        let nan = ScanEntry {
            kind: ScanKind::Placed,
            node: NodeId(2),
            position: Point { x: f64::NAN, y: 0. },
            right: f64::NAN,
            bottom: 10.,
            reach_right: f64::NAN,
            reach_bottom: 510.,
            known: 0,
            delta: [0.; 9],
        };
        let reach = ScanReach::from_entries(std::slice::from_ref(&nan));
        assert!(!reach.closed);
        assert!(!reach.separates(1e9, 1e9, 1e9, 1e9));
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
                (
                    5,
                    Some(Point { x: 0., y: 0. }),
                    true,
                    true,
                    Point { x: 10., y: 10. },
                ),
                (
                    9,
                    Some(Point { x: 40., y: 20. }),
                    true,
                    false,
                    Point { x: 95., y: 81. },
                ),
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
                    index
                        .rebuild(&mut owner, OwnerGraphId(0), &mut guard)
                        .unwrap();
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
                    (
                        (format!("{result:?}"), guard.used(), checked),
                        context.polls.get(),
                    )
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

    #[test]
    fn counted_candidates_reuse_search_points_with_their_own_work_charge() {
        let context = SearchContext {
            stable: true,
            polls: Cell::new(0),
        };
        let mut owner = crowded();
        let mut index = OptimizerSpatialIndex::default();
        let mut guard = OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
        let receiver = OwnerGraphId(0);
        let node = NodeId(0);
        let cell = 10.;
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        index
            .closest_distance(
                &mut owner,
                receiver,
                Some(node),
                Some(&Point { x: 50., y: 40. }),
                cell,
                None,
                true,
                &mut None,
                &mut guard,
            )
            .unwrap();
        let grid = &index.unoccupied.grid;
        let points = grid
            .cells
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.generation == grid.generation && entry.exceptions > 0)
            .map(|(i, entry)| {
                let (x, y) = (i as i64 % grid.width, i as i64 / grid.width);
                let point = Point {
                    x: (grid.base_x + x) as f64 * cell,
                    y: (grid.base_y + y) as f64 * cell,
                };
                (point, !entry.blocker.occupied(), u64::from(entry.units))
            })
            .collect::<Vec<_>>();
        assert!(points.iter().any(|&(_, allowed, _)| allowed));
        assert!(points.iter().any(|&(_, allowed, _)| !allowed));

        assert_eq!(
            index.prepare_counted_move(&owner, receiver, node, [node].into_iter()),
            Some(false),
        );
        // Compare occupied and open proposals that already have a search
        // charge including the self exception. The move omits that charge.
        for (point, allowed, units) in points {
            assert_eq!(
                index.counted_can_move(&owner, node, point, owner.position(node), cell, false),
                Some((allowed, units)),
            );
            let before = guard.used();
            assert_eq!(
                index
                    .can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard)
                    .unwrap(),
                allowed,
            );
            assert_eq!(guard.used() - before, units);
        }
    }

    #[test]
    fn counted_spacing_reads_parallel_edges_again_for_each_table() {
        let mut owner = crowded();
        let receiver = OwnerGraphId(0);
        let node = NodeId(0);
        let other = NodeId(1);
        let point = Point { x: 0., y: 0. };
        owner
            .set_owner_graph_members(receiver, vec![node, other], vec![])
            .unwrap();
        owner.set_position(node, Point { x: -100., y: 0. });
        owner.set_position(other, Point { x: 100., y: 0. });

        let context = SearchContext {
            stable: true,
            polls: Cell::new(0),
        };
        let mut index = OptimizerSpatialIndex::default();
        let mut guard = OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();

        // Two parallel edges to other and two edges to nodes off the table
        // remain in node's incident header. All four are still charged.
        for (width, allowed) in [(0., true), (120.25, false), (0., true)] {
            owner.edge_records[6].min_width = width;
            assert_eq!(
                index.prepare_counted_move(&owner, receiver, node, [node].into_iter()),
                Some(false),
            );
            let before = guard.used();
            assert_eq!(
                index.can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard),
                Ok(allowed),
            );
            assert_eq!(guard.used() - before, 7);
            assert_eq!(
                index.counted_can_move(&owner, node, point, owner.position(node), 10., false),
                Some((allowed, 7))
            );
        }
    }

    #[test]
    fn counted_container_charges_live_occupancy_scan() {
        let context = SearchContext {
            stable: true,
            polls: Cell::new(0),
        };
        let mut owner = crowded();
        let mut index = OptimizerSpatialIndex::default();
        let mut guard = OptimizationWorkGuard::new(Some(&context), "unoccupied", u64::MAX).unwrap();
        let receiver = OwnerGraphId(0);
        let node = NodeId(0);
        let sibling = NodeId(5);
        let child = NodeId(11);
        owner.nodes[node.0 as usize].is_container = true;
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        assert_eq!(
            index.prepare_counted_move(&owner, receiver, node, [node, child].into_iter()),
            None,
        );
        // The same captured child may move when it belongs to an inner
        // scope rather than the receiver's scan.
        owner
            .set_owner_graph_members(receiver, (0..11).map(NodeId).collect(), vec![])
            .unwrap();
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        assert_eq!(
            index.prepare_counted_move(&owner, receiver, node, [node, child].into_iter()),
            Some(true),
        );
        owner.set_position(node, Point { x: -100., y: 0. });
        owner.set_position(child, Point { x: -70., y: 0. });
        for (point, allowed) in [
            (owner.position(node).unwrap(), true),
            (owner.position(sibling).unwrap(), false),
            (Point { x: 50., y: 40. }, false),
            (Point { x: 310., y: 300. }, true),
        ] {
            let before = guard.used();
            assert_eq!(
                index
                    .can_move(&mut owner, receiver, Some(node), Some(&point), &mut guard)
                    .unwrap(),
                allowed,
            );
            assert_eq!(
                index.counted_can_move(&owner, node, point, owner.position(node), 10., true),
                Some((allowed, guard.used() - before)),
            );
        }

        // A moved child can also mutate a receiver member through a shared
        // TopLeft allocation.
        let shared = owner.allocate_owner_node_point(owner.position(sibling));
        owner
            .bind_owner_node_point(sibling, shared.clone())
            .unwrap();
        owner.bind_owner_node_point(child, shared).unwrap();
        index.rebuild(&mut owner, receiver, &mut guard).unwrap();
        assert_eq!(
            index.prepare_counted_move(&owner, receiver, node, [node, child].into_iter()),
            None,
        );
    }
}
