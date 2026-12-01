// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! sized_optimizer.go fillPlacementPointsGuarded and optimizer_placements.go:
//! guarded candidate generation with the counted fast path.
//!
//! Generation is pure apart from the scratch it fills, so the units of the
//! stepped generator are counted first (`count_points`, Go's
//! countPlacementPoints) and charged with one `add`. When the guard rejects
//! the total, or the count meets anything it does not model, the scratch is
//! reset and the stepped generator runs from the identical state, stepping
//! the guard exactly as before.
use crate::internal::limits::{
    OptimizationError, OptimizationResourceLimitDetail, OptimizationWorkGuard,
};
use crate::internal::loop_offsets::loop_spacing_units;
use crate::internal::optimizer_spatial_index::SpatialPoint;
use crate::internal::{ArenaGraph, NodeId, Point};
/// sized_optimizer.go's `seen` is a Go map used only for membership; its
/// iteration order never reaches candidates or output.
pub(super) type SeenCells =
    std::collections::HashSet<u64, crate::internal::optimizer_spatial_index::CellKeyBuild>;
/// sized_optimizer.go placementKeyWindow: a bitset over a rectangle of packed
/// cell keys, with wrap-around offsets from its base. Keys inside the window
/// live in its bits, all others in `seen`; a key's place depends only on the
/// key, so membership is exactly that of one set.
#[derive(Default)]
struct KeyWindow {
    base_x: u32,
    base_y: u32,
    width: u32,
    height: u32,
    words: Vec<u64>,
}
const MAX_KEY_WINDOW_BITS: i64 = 1 << 20;
impl KeyWindow {
    fn reset(&mut self, base_x: i64, base_y: i64, width: i64, height: i64) {
        if width <= 0 || height <= 0 || width.saturating_mul(height) > MAX_KEY_WINDOW_BITS {
            self.width = 0;
            self.height = 0;
            self.words.clear();
            return;
        }
        self.base_x = base_x as u32;
        self.base_y = base_y as u32;
        self.width = width as u32;
        self.height = height as u32;
        let words = ((width * height + 63) / 64) as usize;
        self.words.clear();
        self.words.resize(words, 0);
    }
    /// The word and mask of an in-window bit offset.
    #[inline]
    fn bit(&self, dx: u32, dy: u32) -> (usize, u64) {
        let bit = dy * self.width + dx;
        ((bit >> 6) as usize, 1u64 << (bit & 63))
    }
}
/// optimizer_placements.go placementRow: one offset row of a box of offsets.
#[derive(Clone, Copy)]
struct PlacementRow {
    offset: f64,
    y: f64,
    key: u32,
    past: bool,
    inside: bool,
    dy: u32,
}
#[derive(Default)]
pub(super) struct PlacementScratch {
    pub(super) seen: Option<SeenCells>,
    pub(super) points: Option<Vec<Point>>,
    window: KeyWindow,
    /// Keys in the set: window bits plus `seen`.
    seen_count: usize,
    rows: Vec<PlacementRow>,
}
/// placementCharge: the guard of the stepped generator, or the count of the
/// units it would charge.
enum Charge<'g, 'c> {
    Guard(&'g mut OptimizationWorkGuard<'c>),
    Count(u64),
}
impl Charge<'_, '_> {
    fn step(&mut self, owner: &mut ArenaGraph) -> Result<(), OptimizationError> {
        match self {
            Self::Guard(guard) => step(owner, guard),
            Self::Count(units) => {
                // A saturated count is rejected by the guard, which then
                // replays the stepped generator.
                *units = units.saturating_add(1);
                Ok(())
            }
        }
    }
    fn sort(&mut self, owner: &mut ArenaGraph, n: usize) -> Result<(), OptimizationError> {
        match self {
            Self::Guard(guard) => sort_work(owner, guard, n),
            Self::Count(units) => {
                if n > 1 {
                    let n = n as u64;
                    let levels = u64::from(u64::BITS - (n - 1).leading_zeros());
                    *units = units.saturating_add(n.saturating_mul(levels));
                }
                Ok(())
            }
        }
    }
    fn invalid(&self, message: &str) -> OptimizationError {
        match self {
            Self::Guard(guard) => invalid(guard, message),
            // A counting pass never reports its errors: the stepped pass that
            // follows does.
            Self::Count(_) => OptimizationError::Invalid(format!("TALA LocalOptimize {message}")),
        }
    }
}
fn step(
    owner: &mut ArenaGraph,
    guard: &mut OptimizationWorkGuard<'_>,
) -> Result<(), OptimizationError> {
    #[cfg(feature = "diagnostic-traces")]
    {
        guard.step_with_owner(owner)
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    {
        let _ = owner;
        guard.step()
    }
}
fn add_work(
    owner: &mut ArenaGraph,
    guard: &mut OptimizationWorkGuard<'_>,
    n: u64,
) -> Result<(), OptimizationError> {
    #[cfg(feature = "diagnostic-traces")]
    {
        guard.add_with_owner(n, owner)
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    {
        let _ = owner;
        guard.add(n)
    }
}
fn finish(
    owner: &mut ArenaGraph,
    guard: &mut OptimizationWorkGuard<'_>,
) -> Result<(), OptimizationError> {
    #[cfg(feature = "diagnostic-traces")]
    {
        guard.finish_with_owner(owner)
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    {
        let _ = owner;
        guard.finish()
    }
}
fn sort_work(
    owner: &mut ArenaGraph,
    guard: &mut OptimizationWorkGuard<'_>,
    n: usize,
) -> Result<(), OptimizationError> {
    #[cfg(feature = "diagnostic-traces")]
    {
        guard.add_sort_with_owner(n, owner)
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    {
        let _ = owner;
        guard.add_sort(n)
    }
}
/// optimizer_work.go chargeOrReplay: charge `units` at once. Ok(true) means
/// the guard rejected the total for its resource limit (leaving its state
/// unchanged) and the caller must replay the stepped work.
pub(super) fn charge_or_replay(
    owner: &mut ArenaGraph,
    guard: &mut OptimizationWorkGuard<'_>,
    units: u64,
) -> Result<bool, OptimizationError> {
    if units == 0 {
        return Ok(false);
    }
    match add_work(owner, guard, units) {
        Ok(()) => Ok(false),
        Err(OptimizationError::ResourceLimit { .. }) => Ok(true),
        Err(error) => Err(error),
    }
}
fn invalid(guard: &OptimizationWorkGuard<'_>, message: &str) -> OptimizationError {
    OptimizationError::Invalid(format!("TALA {} {message}", guard.location()))
}
fn candidate_limit() -> OptimizationError {
    OptimizationError::ResourceLimit {
        location: "LocalOptimize".into(),
        detail: OptimizationResourceLimitDetail::PlacementCandidateCount(1_000_000),
    }
}
#[inline]
fn round_to_cell(value: f64, cell: f64) -> f64 {
    crate::internal::optimizer_spatial_index::round_half_away(value / cell) * cell
}
impl PlacementScratch {
    fn push(&mut self, point: Point) {
        let points = self.points.as_mut().expect("allocated candidate points");
        if points.len() == points.capacity() {
            let cap = crate::internal::container_slices::go127_slice_growth_capacity(
                points.capacity(),
                points.len() + 1,
                16,
                false,
            )
            .expect("bounded candidate capacity");
            let mut replacement = Vec::with_capacity(cap);
            replacement.extend(points.iter().copied());
            *points = replacement;
        }
        points.push(point);
    }
    fn points_len(&self) -> usize {
        self.points.as_ref().map_or(0, Vec::len)
    }
    /// The dedupe-and-append of a rounded point whose packed key is
    /// (kx, ky), past the fixed-origin test.
    #[inline]
    fn insert_key(&mut self, kx: u32, ky: u32, point: Point) -> Result<(), OptimizationError> {
        let dx = kx.wrapping_sub(self.window.base_x);
        let dy = ky.wrapping_sub(self.window.base_y);
        if dx < self.window.width && dy < self.window.height {
            let (word, mask) = self.window.bit(dx, dy);
            if self.window.words[word] & mask != 0 {
                return Ok(());
            }
            if self.points_len() >= 1_000_000 {
                return Err(candidate_limit());
            }
            self.window.words[word] |= mask;
        } else {
            let key = ((kx as u64) << 32) | ky as u64;
            if self.seen.as_ref().unwrap().contains(&key) {
                return Ok(());
            }
            if self.points_len() >= 1_000_000 {
                return Err(candidate_limit());
            }
            self.seen.as_mut().unwrap().insert(key);
        }
        self.seen_count += 1;
        self.push(point);
        Ok(())
    }
    /// countPlacement: the generator's add for a rounded point, uncharged.
    #[inline]
    fn insert(
        &mut self,
        point: Point,
        cell: f64,
        origin: Option<Point>,
    ) -> Result<(), OptimizationError> {
        if origin.is_some_and(|o| point.x < o.x || point.y < o.y) {
            return Ok(());
        }
        let kx = loop_spacing_units(point.x / cell) as u32;
        let ky = loop_spacing_units(point.y / cell) as u32;
        self.insert_key(kx, ky, point)
    }
    /// placementAdder's add: one unit, then the rounded point.
    fn add(
        &mut self,
        owner: &mut ArenaGraph,
        median: &dyn SpatialPoint,
        offset: Point,
        cell: f64,
        origin: Option<Point>,
        charge: &mut Charge<'_, '_>,
    ) -> Result<(), OptimizationError> {
        charge.step(owner)?;
        let p = median.get();
        let point = Point {
            x: round_to_cell(p.x + offset.x, cell),
            y: round_to_cell(p.y + offset.y, cell),
        };
        self.insert(point, cell, origin)
    }
    /// iterPlacementsAroundPoint with the stepped add.
    #[allow(clippy::too_many_arguments)]
    fn around(
        &mut self,
        owner: &mut ArenaGraph,
        node: NodeId,
        median: &dyn SpatialPoint,
        x: f64,
        y: f64,
        minimize: bool,
        cell: f64,
        origin: Option<Point>,
        charge: &mut Charge<'_, '_>,
        failure: &mut Option<OptimizationError>,
    ) {
        let size = owner.nodes[node.0 as usize].rect.size;
        let graph = owner
            .topology_node_owner(node)
            .expect("runtime error: invalid memory address or nil pointer dereference");
        let increment = owner
            .owner_graph_cell_size(graph)
            .expect("bound candidate graph");
        let x = x * increment;
        let y = y * increment;
        if failure.is_some() {
            return;
        }
        if let Err(error) = self.add(owner, median, Point { x, y }, cell, origin, charge) {
            *failure = Some(error);
            return;
        }
        if !minimize {
            return;
        }
        let mut current_x = x - size.width;
        while current_x <= x {
            let mut current_y = y - size.height;
            while current_y <= y {
                if current_x != x || current_y != y {
                    if let Err(error) = self.add(
                        owner,
                        median,
                        Point {
                            x: current_x,
                            y: current_y,
                        },
                        cell,
                        origin,
                        charge,
                    ) {
                        *failure = Some(error);
                        return;
                    }
                }
                current_y += increment;
            }
            current_x += increment;
        }
    }
    /// countPlacementsAroundPoint: iterPlacementsAroundPoint with a counting
    /// add. The rows of the box of offsets do not depend on the column, so
    /// they are rounded and keyed once, with the same float loops and
    /// expressions; only the duplicate test runs per offset.
    #[allow(clippy::too_many_arguments)]
    fn count_around(
        &mut self,
        p: Point,
        x: f64,
        y: f64,
        size: crate::Size,
        increment: f64,
        minimize: bool,
        cell: f64,
        origin: Option<Point>,
        units: &mut u64,
    ) -> Result<(), OptimizationError> {
        let x = x * increment;
        let y = y * increment;
        *units = units.saturating_add(1);
        self.insert(
            Point {
                x: round_to_cell(p.x + x, cell),
                y: round_to_cell(p.y + y, cell),
            },
            cell,
            origin,
        )?;
        if !minimize {
            return Ok(());
        }
        let mut rows = std::mem::take(&mut self.rows);
        rows.clear();
        let mut current_y = y - size.height;
        while current_y <= y {
            let py = round_to_cell(p.y + current_y, cell);
            let key = loop_spacing_units(py / cell) as u32;
            let dy = key.wrapping_sub(self.window.base_y);
            rows.push(PlacementRow {
                offset: current_y,
                y: py,
                key,
                past: origin.is_some_and(|o| py < o.y),
                inside: dy < self.window.height,
                dy,
            });
            current_y += increment;
        }
        let result = self.count_columns(&rows, p, x, y, size, increment, cell, origin, units);
        self.rows = rows;
        result
    }
    #[allow(clippy::too_many_arguments)]
    fn count_columns(
        &mut self,
        rows: &[PlacementRow],
        p: Point,
        x: f64,
        y: f64,
        size: crate::Size,
        increment: f64,
        cell: f64,
        origin: Option<Point>,
        units: &mut u64,
    ) -> Result<(), OptimizationError> {
        let mut current_x = x - size.width;
        while current_x <= x {
            let px = round_to_cell(p.x + current_x, cell);
            let past_x = origin.is_some_and(|o| px < o.x);
            let key_x = loop_spacing_units(px / cell) as u32;
            let dx = key_x.wrapping_sub(self.window.base_x);
            let inside_x = dx < self.window.width;
            for row in rows {
                if current_x == x && row.offset == y {
                    continue;
                }
                *units = units.saturating_add(1);
                if past_x || row.past {
                    continue;
                }
                if inside_x && row.inside {
                    let (word, mask) = self.window.bit(dx, row.dy);
                    if self.window.words[word] & mask != 0 {
                        continue;
                    }
                    if self.points_len() >= 1_000_000 {
                        return Err(candidate_limit());
                    }
                    self.window.words[word] |= mask;
                } else {
                    let key = ((key_x as u64) << 32) | row.key as u64;
                    let seen = self.seen.as_mut().unwrap();
                    if seen.contains(&key) {
                        continue;
                    }
                    if self.points_len() >= 1_000_000 {
                        return Err(candidate_limit());
                    }
                    self.seen.as_mut().unwrap().insert(key);
                }
                self.seen_count += 1;
                self.push(Point { x: px, y: row.y });
            }
            current_x += increment;
        }
        Ok(())
    }
    /// resetPlacementWindow plus the scratch reset of one generation: the
    /// window is centered on the cells the diamond around the median can
    /// produce. Keys outside it still go to `seen`, so the window only has to
    /// be a good guess.
    fn reset_generation(&mut self, size: crate::Size, p: Point, dist: f64, cell: f64) {
        let span_x = (size.width / cell).ceil();
        let span_y = (size.height / cell).ceil();
        let center_x = (p.x / cell).round();
        let center_y = (p.y / cell).round();
        let sum = span_x + span_y + center_x + center_y;
        const CENTER: f64 = (1u64 << 40) as f64;
        const SPAN: f64 = (1u64 << 20) as f64;
        if !sum.is_finite()
            || center_x.abs() > CENTER
            || center_y.abs() > CENTER
            || span_x > SPAN
            || span_y > SPAN
        {
            self.window.reset(0, 0, 0, 0);
        } else {
            let reach = dist as i64 + 2;
            let (span_x, span_y) = (span_x as i64, span_y as i64);
            self.window.reset(
                center_x as i64 - reach - span_x - 1,
                center_y as i64 - reach - span_y - 1,
                2 * reach + span_x + 3,
                2 * reach + span_y + 3,
            );
        }
        self.seen.as_mut().unwrap().clear();
        self.seen_count = 0;
        self.points.as_mut().unwrap().clear();
    }
    /// countPlacementPoints: the diamond's units and points with a counting
    /// charge, then the tail. None where the stepped generator must run
    /// instead (it then reports the error the count met).
    #[allow(clippy::too_many_arguments)]
    fn count_points(
        &mut self,
        owner: &mut ArenaGraph,
        node: NodeId,
        median: &dyn SpatialPoint,
        p: Point,
        dist: f64,
        minimize: bool,
        cell: f64,
        origin: Option<Point>,
    ) -> Option<u64> {
        let size = owner.nodes[node.0 as usize].rect.size;
        // The stepped generator dereferences these on its first offset.
        let graph = owner.topology_node_owner(node)?;
        let increment = owner.owner_graph_cell_size(graph).ok()?;
        let mut units = 0u64;
        let mut x = dist;
        while x >= -dist {
            units = units.saturating_add(1);
            let max_y = dist - x.abs();
            let mut y = 0.;
            while y <= max_y {
                units = units.saturating_add(1);
                if y != 0. {
                    self.count_around(
                        p, x, -y, size, increment, minimize, cell, origin, &mut units,
                    )
                    .ok()?;
                }
                self.count_around(p, x, y, size, increment, minimize, cell, origin, &mut units)
                    .ok()?;
                y += 1.;
            }
            x -= 1.;
        }
        let mut charge = Charge::Count(units);
        self.tail(owner, node, median, cell, origin, &mut charge)
            .ok()?;
        match charge {
            Charge::Count(units) => Some(units),
            Charge::Guard(_) => None,
        }
    }
    /// generatePlacementPoints with the guard stepping, plus the final
    /// charge for the returned points.
    #[allow(clippy::too_many_arguments)]
    fn stepped(
        &mut self,
        owner: &mut ArenaGraph,
        node: NodeId,
        median: &dyn SpatialPoint,
        dist: f64,
        minimize: bool,
        cell: f64,
        origin: Option<Point>,
        guard: &mut OptimizationWorkGuard<'_>,
    ) -> Result<(), OptimizationError> {
        let size = owner.nodes[node.0 as usize].rect.size;
        self.reset_generation(size, median.get(), dist, cell);
        let mut charge = Charge::Guard(&mut *guard);
        let mut x = dist;
        while x >= -dist {
            charge.step(owner)?;
            let max_y = dist - x.abs();
            let mut y = 0.;
            while y <= max_y {
                charge.step(owner)?;
                let mut failure = None;
                if y != 0. {
                    self.around(
                        owner,
                        node,
                        median,
                        x,
                        -y,
                        minimize,
                        cell,
                        origin,
                        &mut charge,
                        &mut failure,
                    );
                }
                self.around(
                    owner,
                    node,
                    median,
                    x,
                    y,
                    minimize,
                    cell,
                    origin,
                    &mut charge,
                    &mut failure,
                );
                if let Some(error) = failure {
                    return Err(error);
                }
                y += 1.;
            }
            x -= 1.;
        }
        self.tail(owner, node, median, cell, origin, &mut charge)?;
        add_work(owner, guard, self.points_len() as u64)
    }
    /// generatePlacementTail: long-distance neighbor points, then the
    /// current position of a herd node.
    fn tail(
        &mut self,
        owner: &mut ArenaGraph,
        node: NodeId,
        median: &dyn SpatialPoint,
        cell: f64,
        origin: Option<Point>,
        charge: &mut Charge<'_, '_>,
    ) -> Result<(), OptimizationError> {
        let data = owner
            .owner_node_requirement_map(node)
            .map_err(|e| OptimizationError::Invalid(e.to_string()))?;
        if !data.is_nil() {
            if data.len() > 1_000_000 {
                return Err(
                    charge.invalid("long-distance neighbor references exceed limit 1000000")
                );
            }
            let mut neighbors = Vec::with_capacity(data.len());
            let cursor = data.live_cursor();
            for key in cursor {
                charge.step(owner)?;
                neighbors.push(key);
            }
            charge.sort(owner, neighbors.len())?;
            neighbors.sort_unstable_by_key(|n| n.map_or(0, |n| owner.nodes[n.0 as usize].tala_id));
            let c = loop_spacing_units(cell) as f64;
            for adjacent in neighbors {
                charge.step(owner)?;
                let r = data.get(adjacent);
                let Some(adjacent) = adjacent else {
                    return Err(charge.invalid("found an unpositioned long-distance neighbor"));
                };
                let Some(position) = owner.position(adjacent) else {
                    return Err(charge.invalid("found an unpositioned long-distance neighbor"));
                };
                let p = median.get();
                let ax = position.x - p.x;
                let ay = position.y - p.y;
                if r.max_width > c as i64 {
                    let width = owner.nodes[node.0 as usize].rect.size.width;
                    self.add(
                        owner,
                        median,
                        Point {
                            x: ((ax - width - r.max_width as f64) / c).floor() * c,
                            y: ay,
                        },
                        cell,
                        origin,
                        charge,
                    )?;
                    let width = owner.nodes[adjacent.0 as usize].rect.size.width;
                    self.add(
                        owner,
                        median,
                        Point {
                            x: ((ax + width + r.max_width as f64) / c).ceil() * c,
                            y: ay,
                        },
                        cell,
                        origin,
                        charge,
                    )?;
                }
                if r.max_height > c as i64 {
                    let height = owner.nodes[node.0 as usize].rect.size.height;
                    self.add(
                        owner,
                        median,
                        Point {
                            x: ax,
                            y: ((ay - height - r.max_height as f64) / c).floor() * c,
                        },
                        cell,
                        origin,
                        charge,
                    )?;
                    let height = owner.nodes[adjacent.0 as usize].rect.size.height;
                    self.add(
                        owner,
                        median,
                        Point {
                            x: ax,
                            y: ((ay + height + r.max_height as f64) / c).ceil() * c,
                        },
                        cell,
                        origin,
                        charge,
                    )?;
                }
            }
        }
        if owner.has_herd_assignment(node) {
            if self.points_len() >= 1_000_000 {
                return Err(candidate_limit());
            }
            let point = owner
                .position(node)
                .expect("runtime error: invalid memory address or nil pointer dereference");
            self.push(point);
        }
        Ok(())
    }
    #[allow(clippy::too_many_arguments)]
    pub(super) fn generate(
        &mut self,
        owner: &mut ArenaGraph,
        node: Option<NodeId>,
        median: Option<&dyn SpatialPoint>,
        minimum: f64,
        minimize: bool,
        cell: f64,
        origin: Option<Point>,
        guard: &mut OptimizationWorkGuard<'_>,
    ) -> Result<(), OptimizationError> {
        let (Some(node), Some(median)) = (node, median) else {
            return Err(invalid(
                guard,
                "placement generation requires a positioned node and median",
            ));
        };
        if owner.position(node).is_none() {
            return Err(invalid(
                guard,
                "placement generation requires a positioned node and median",
            ));
        }
        if !(0.0..=100.).contains(&minimum) || !minimum.is_finite() {
            return Err(invalid(
                guard,
                "placement distance must be finite and within [0, 100]",
            ));
        }
        if cell <= 0. || !cell.is_finite() {
            return Err(invalid(
                guard,
                "placement generation requires a finite positive cell size",
            ));
        }
        self.seen.get_or_insert_with(SeenCells::default);
        self.points.get_or_insert_with(|| Vec::with_capacity(128));
        // The legacy loop deleted the retained keys one by one with one unit
        // each: charge them at once, or replay those steps.
        let retained = self.seen_count;
        if retained > 0 {
            if charge_or_replay(owner, guard, retained as u64)? {
                for _ in 0..retained {
                    step(owner, guard)?;
                    self.seen_count -= 1;
                }
            }
            self.seen.as_mut().unwrap().clear();
            self.seen_count = 0;
        }
        let dist = minimum + 1.;
        let p = median.get();
        let size = owner.nodes[node.0 as usize].rect.size;
        self.reset_generation(size, p, dist, cell);
        let units = self
            .count_points(owner, node, median, p, dist, minimize, cell, origin)
            .and_then(|units| units.checked_add(self.points_len() as u64));
        let Some(units) = units else {
            return self.stepped(owner, node, median, dist, minimize, cell, origin, guard);
        };
        if units == 0 {
            // guard.Add(0) only polls the context.
            return finish(owner, guard);
        }
        if charge_or_replay(owner, guard, units)? {
            return self.stepped(owner, node, median, dist, minimize, cell, origin, guard);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::limits::{Context, ContextError};
    use std::cell::Cell;
    struct Counter {
        polls: Cell<u64>,
        at: u64,
    }
    impl Context for Counter {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<ContextError> {
            let p = self.polls.get() + 1;
            self.polls.set(p);
            (self.at > 0 && p >= self.at).then_some(ContextError::Cancelled)
        }
    }
    fn encoded(points: &[Point]) -> Vec<[String; 2]> {
        points
            .iter()
            .map(|p| {
                [
                    format!("{:016x}", p.x.to_bits()),
                    format!("{:016x}", p.y.to_bits()),
                ]
            })
            .collect()
    }
    fn crowded() -> ArenaGraph {
        let mut input = crate::Graph::default();
        for i in 0..6 {
            input.add_node(crate::Node::new(
                format!("n{i}"),
                crate::Size {
                    width: 20. + f64::from(i % 3) * 10.,
                    height: 20. + f64::from(i % 2) * 15.,
                },
            ));
        }
        let mut owner = ArenaGraph::from_input(&input);
        for i in 0..6u32 {
            owner.set_position(
                NodeId(i),
                Point {
                    x: f64::from(i % 3) * 45.,
                    y: f64::from(i / 3) * 40.,
                },
            );
        }
        owner
    }
    impl PlacementScratch {
        /// The reference: generate with every unit stepped.
        #[allow(clippy::too_many_arguments)]
        fn generate_stepped(
            &mut self,
            owner: &mut ArenaGraph,
            node: NodeId,
            median: &dyn SpatialPoint,
            minimum: f64,
            minimize: bool,
            cell: f64,
            origin: Option<Point>,
            guard: &mut OptimizationWorkGuard<'_>,
        ) -> Result<(), OptimizationError> {
            self.seen.get_or_insert_with(SeenCells::default);
            self.points.get_or_insert_with(|| Vec::with_capacity(128));
            for _ in 0..self.seen_count {
                step(owner, guard)?;
                self.seen_count -= 1;
            }
            self.seen.as_mut().unwrap().clear();
            self.seen_count = 0;
            self.stepped(
                owner,
                node,
                median,
                minimum + 1.,
                minimize,
                cell,
                origin,
                guard,
            )
        }
    }
    /// The counted generator returns the stepped generator's points in the
    /// same order and charges its units, also when the budget ends a
    /// generation part-way (the total is rejected and the stepped generator
    /// replays from the same state) and across the retained-key charge of a
    /// second generation.
    #[test]
    fn counted_generation_matches_the_stepped_generator() {
        let mut failures = 0;
        let mut successes = 0;
        for budget in [u64::MAX, 1, 30, 300, 3_000, 30_000, 300_000] {
            for (node, origin, minimize, median, minimum) in [
                (0, None, true, Point { x: 50., y: 40. }, 2.),
                (1, None, false, Point { x: 50., y: 40. }, 6.),
                (
                    2,
                    Some(Point { x: 0., y: 0. }),
                    true,
                    Point { x: 10., y: 10. },
                    3.,
                ),
                (
                    4,
                    Some(Point { x: 40., y: 20. }),
                    true,
                    Point { x: 95., y: 81. },
                    0.,
                ),
                (5, None, true, Point { x: -0., y: 77.5 }, 4.),
            ] {
                let run = |counted: bool| {
                    let context = Counter {
                        polls: Cell::new(0),
                        at: 0,
                    };
                    let mut owner = crowded();
                    let mut guard =
                        OptimizationWorkGuard::new(Some(&context), "gen", budget).unwrap();
                    let mut scratch = PlacementScratch::default();
                    let mut outcomes = Vec::new();
                    for (round, shift) in [(0., 0.), (1., 7.), (0., -13.)] {
                        let median = Point {
                            x: median.x + shift,
                            y: median.y - shift,
                        };
                        let minimum = minimum + round;
                        let result = if counted {
                            scratch.generate(
                                &mut owner,
                                Some(NodeId(node)),
                                Some(&median),
                                minimum,
                                minimize,
                                10.,
                                origin,
                                &mut guard,
                            )
                        } else {
                            scratch.generate_stepped(
                                &mut owner,
                                NodeId(node),
                                &median,
                                minimum,
                                minimize,
                                10.,
                                origin,
                                &mut guard,
                            )
                        };
                        let failed = result.is_err();
                        outcomes.push((
                            format!("{result:?}"),
                            guard.used(),
                            scratch.seen_count,
                            scratch.points.as_deref().map(encoded),
                        ));
                        if failed {
                            break;
                        }
                    }
                    outcomes
                };
                let counted = run(true);
                assert_eq!(counted, run(false), "node {node} budget {budget}");
                failures += usize::from(counted.iter().any(|o| o.0.starts_with("Err")));
                successes += usize::from(counted.iter().any(|o| o.0.starts_with("Ok")));
            }
        }
        assert!(failures >= 5, "budget failures exercised: {failures}");
        assert!(
            successes >= 5,
            "complete generations exercised: {successes}"
        );
    }
}
