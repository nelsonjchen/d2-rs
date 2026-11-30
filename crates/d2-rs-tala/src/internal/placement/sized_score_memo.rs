// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Score memo of the sized optimizer's move-to-best.
//!
//! Source: optimizer_score_memo.go (f0c3bd218). The sized optimizer reuses
//! the scores move-to-best computed for a leaf at a position in an earlier
//! pass. A score (edge length, column crossings and symmetry of a node at a
//! point) is a deterministic function of the graph state. An entry for node X
//! at position P is stored with the memo's epoch and its move clock, and stays
//! valid while nothing it depends on can have changed except X's own
//! position, which is part of the key:
//!
//! - a move of one node (a move-to-best of X that moved X, or left X or a
//!   descendant on other bits) advances the move clock; X's own entries stay
//!   valid, every other node's entries stored before it become invalid;
//! - a hub retry scores with the hub's spoke edges suppressed, so the memo is
//!   suspended during it;
//! - everything else that may change the graph starts a new epoch, which
//!   invalidates every entry: a committed swap, a transpose that succeeded or
//!   erred, a failed transpose or hub retry unless an exact image of the
//!   state is unchanged, herd fences synced to other values, projection
//!   caches rewritten by the per-node reconciliation, an optimize call that
//!   fails, and anything between optimize calls unless the image recorded at
//!   the end of the last one is unchanged at the start of the next.
//!
//! A score stopped early by ScoreUnlessAbove is stored at Go's lower-bound
//! level: it stands for the score only while it still compares above the
//! candidate's bound. Work charges are made for every candidate as before; a
//! hit skips only the scoring and its cancellation polls, which is why the
//! memo is used only with contexts whose polls cannot be observed.

use super::super::{ArenaGraph, NodeId, Orientation};
use super::quiet::QuietImage;

pub(super) const EMPTY: u8 = 0;
pub(super) const LOWER_BOUND: u8 = 1;
pub(super) const EDGE_LENGTH: u8 = 2;
pub(super) const ALL: u8 = 3;

#[derive(Clone, Copy, Default)]
pub(super) struct Slot {
    node: u32,
    x: u64,
    y: u64,
    // The slot is empty unless this is the memo's epoch (epochs start at 1).
    version: u64,
    clock: u64,
    costs: [u64; 3],
    pub(super) level: u8,
    pub(super) score: f64,
    pub(super) column: f64,
    pub(super) symmetry: f64,
}

/// optimizerStateStamp: names a graph state for the quiet skips.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Stamp {
    version: u64,
    clock: u64,
    costs: [u64; 3],
}

const MIN_SLOTS: usize = 64;

pub(super) struct ScoreMemo {
    pub(super) enabled: bool,
    pub(super) suspended: bool,
    version: u64,
    next: u64,
    clock: u64,
    last_mover: Option<NodeId>,
    last_move: u64,
    other_move: u64,
    slots: Vec<Slot>,
    spare: Vec<Slot>,
    used: usize,
    /// The image and the epoch and clock it describes (version 0: none).
    image: Option<QuietImage>,
    image_version: u64,
    image_clock: u64,
    #[cfg(feature = "diagnostic-traces")]
    verify_image: Option<(u64, u64, [u64; 3], QuietImage)>,
}

impl Default for ScoreMemo {
    fn default() -> Self {
        let mut memo = Self {
            enabled: true,
            suspended: false,
            version: 0,
            next: 0,
            clock: 0,
            last_mover: None,
            last_move: 0,
            other_move: 0,
            slots: Vec::new(),
            spare: Vec::new(),
            used: 0,
            image: None,
            image_version: 0,
            image_clock: 0,
            #[cfg(feature = "diagnostic-traces")]
            verify_image: None,
        };
        memo.invalidate();
        memo
    }
}

pub(super) fn routing_cost_bits(graph: &ArenaGraph) -> [u64; 3] {
    let costs = graph.raw_routing_costs();
    [costs.0.to_bits(), costs.1.to_bits(), costs.2.to_bits()]
}

/// Herd fence values, compared around a fence sync (sized_optimizer.go
/// syncHerdFencesGuarded: other values start a new score epoch).
pub(super) fn herd_values(graph: &ArenaGraph) -> Vec<Option<(Orientation, u64)>> {
    graph
        .nodes
        .iter()
        .map(|node| {
            node.herd_assignment
                .as_ref()
                .map(|herd| (herd.orientation, herd.value.to_bits()))
        })
        .collect()
}

/// optimizerScoreHash mixes a node's ID with a position's bits.
fn hash(node: u32, x: u64, y: u64) -> u64 {
    let mut h = u64::from(node).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ x;
    h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    h ^= y.wrapping_add(h >> 29);
    h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
    h ^ (h >> 32)
}

impl ScoreMemo {
    /// Starts a new epoch: every stored score becomes unusable.
    pub(super) fn invalidate(&mut self) {
        self.next += 1;
        self.version = self.next;
        self.used = 0;
        self.last_mover = None;
        self.last_move = 0;
        self.other_move = 0;
    }

    /// Records that node (with its descendants) moved and nothing else
    /// changed: the entries of every other node stored before become unusable.
    pub(super) fn moved(&mut self, node: NodeId) {
        self.clock += 1;
        if Some(node) != self.last_mover {
            self.other_move = self.last_move;
            self.last_mover = Some(node);
        }
        self.last_move = self.clock;
    }

    fn live(&self, slot: &Slot) -> bool {
        let latest_other = if Some(NodeId(slot.node)) == self.last_mover {
            self.other_move
        } else {
            self.last_move
        };
        latest_other <= slot.clock
    }

    /// The state stamp, or None when the memo cannot name states.
    pub(super) fn stamp(&self, graph: &ArenaGraph) -> Option<Stamp> {
        (self.enabled && !self.suspended).then(|| Stamp {
            version: self.version,
            clock: self.clock,
            costs: routing_cost_bits(graph),
        })
    }

    /// The routing cost bits stored with entries when node's scores may come
    /// from the memo: the memo is on and every routing cost the scorer can
    /// read is initialized (a skipped call cannot be the one that would have
    /// initialized it).
    /// `costs` are the raw routing costs the scorer reads: the owner
    /// receiver's when an owner session scores.
    pub(super) fn usable(
        &self,
        graph: &ArenaGraph,
        node: NodeId,
        costs: (f64, f64, f64),
    ) -> Option<[u64; 3]> {
        if !self.enabled || self.suspended {
            return None;
        }
        let (crossing, turn, _) = costs;
        // Column crossings read the workspace's own crossing cost.
        let workspace_crossing = graph.raw_routing_costs().0;
        if !(turn > 0.0) {
            return None;
        }
        let column_edge = || {
            let borrowed = graph.nodes[node.0 as usize].edges.with_header(|edges| {
                edges.borrowed_slots().any(|edge| {
                    let edge = edge.expect("nil owner pointer");
                    graph.edge_records[edge.0 as usize].is_between_table_columns()
                })
            });
            #[cfg(feature = "diagnostic-traces")]
            if crate::internal::trace_env_enabled("D2RS_VERIFY_UX_PERF") {
                let copied = graph.nodes[node.0 as usize]
                    .edges
                    .read()
                    .iter()
                    .any(|edge| graph.edge_records[edge.0 as usize].is_between_table_columns());
                assert_eq!(borrowed, copied, "ux: borrowed memo edge scan");
            }
            borrowed
        };
        if !(crossing > 0.0 && workspace_crossing > 0.0) && column_edge() {
            // Only table-column edges read the crossing cost.
            return None;
        }
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(MemoUsable);
        Some([
            crossing.to_bits(),
            turn.to_bits(),
            workspace_crossing.to_bits(),
        ])
    }

    fn slot_index(&mut self, node: NodeId, x: u64, y: u64) -> usize {
        if self.slots.is_empty() {
            self.slots = vec![Slot::default(); MIN_SLOTS];
        }
        let mask = self.slots.len() as u64 - 1;
        let mut index = hash(node.0, x, y) & mask;
        loop {
            let slot = &self.slots[index as usize];
            if slot.version != self.version || (slot.node == node.0 && slot.x == x && slot.y == y) {
                return index as usize;
            }
            index = (index + 1) & mask;
        }
    }

    /// The entry for node at (x, y) stored with the given cost bits; its
    /// level is EMPTY if there is none.
    pub(super) fn lookup(&mut self, node: NodeId, x: u64, y: u64, costs: [u64; 3]) -> Slot {
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(MemoLookup);
        if self.slots.is_empty() {
            return Slot::default();
        }
        let index = self.slot_index(node, x, y);
        let slot = self.slots[index];
        if slot.version != self.version || !self.live(&slot) || slot.costs != costs {
            return Slot::default();
        }
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(MemoHit);
        slot
    }

    /// Records scores for node at (x, y) unless the entry already holds at
    /// least as much.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn store(
        &mut self,
        node: NodeId,
        x: u64,
        y: u64,
        costs: [u64; 3],
        level: u8,
        score: f64,
        column: f64,
        symmetry: f64,
    ) {
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(MemoStore);
        let index = self.slot_index(node, x, y);
        let slot = self.slots[index];
        if slot.version == self.version {
            if self.live(&slot) && slot.level >= level && slot.costs == costs {
                return;
            }
        } else {
            self.used += 1;
        }
        self.slots[index] = Slot {
            node: node.0,
            x,
            y,
            version: self.version,
            clock: self.clock,
            costs,
            level,
            score,
            column,
            symmetry,
        };
        if 2 * self.used > self.slots.len() {
            self.grow();
        }
    }

    /// Rebuilds the table without its dead slots, twice as large unless that
    /// leaves it at most a quarter full.
    fn grow(&mut self) {
        let old = std::mem::take(&mut self.slots);
        let live = old
            .iter()
            .filter(|slot| slot.version == self.version && self.live(slot))
            .count();
        let mut size = old.len();
        if 4 * live > size {
            size *= 2;
        }
        let mut table = std::mem::take(&mut self.spare);
        table.clear();
        table.resize(size, Slot::default());
        let mask = size as u64 - 1;
        for entry in &old {
            if entry.version != self.version || !self.live(entry) {
                continue;
            }
            let mut index = hash(entry.node, entry.x, entry.y) & mask;
            while table[index as usize].version == self.version {
                index = (index + 1) & mask;
            }
            table[index as usize] = *entry;
        }
        self.slots = table;
        self.spare = old;
        self.used = live;
    }

    /// Whether an image describing the current epoch and clock is recorded.
    fn image_current(&self) -> bool {
        self.image.is_some() && self.image_version == self.version && self.image_clock == self.clock
    }

    /// Records the state image unless one describing this epoch and clock is
    /// already recorded (nothing changed since it was taken).
    pub(super) fn capture_image(&mut self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) {
        if self.enabled && !self.image_current() {
            self.image
                .get_or_insert_with(QuietImage::default)
                .capture(graph, owner);
            self.image_version = self.version;
            self.image_clock = self.clock;
        }
    }

    /// endExternalChanges and transposeTracked: keeps the scores if the state
    /// is still the one the recorded image of this epoch and clock describes,
    /// and starts a new epoch otherwise.
    pub(super) fn confirm_image(&mut self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) {
        if !self.enabled {
            return;
        }
        let unchanged = self.image_current()
            && self
                .image
                .as_ref()
                .is_some_and(|image| image.matches(graph, owner));
        if !unchanged {
            self.invalidate();
        }
    }

    /// Diagnostic: a state named by the same epoch and clock must be the
    /// same state.
    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn verify_state(&mut self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) {
        if !super::quiet::verify() || !self.enabled || self.suspended {
            return;
        }
        let costs = routing_cost_bits(graph);
        if let Some((version, clock, saved_costs, image)) = &self.verify_image
            && *version == self.version
            && *clock == self.clock
            && *saved_costs == costs
        {
            assert!(
                image.matches(graph, owner),
                "sized score memo: state changed without a new epoch or move"
            );
            return;
        }
        let (version, clock, saved_costs, image) = self
            .verify_image
            .get_or_insert_with(|| (0, 0, [0; 3], QuietImage::default()));
        image.capture(graph, owner);
        *version = self.version;
        *clock = self.clock;
        *saved_costs = costs;
    }

    #[cfg(not(feature = "diagnostic-traces"))]
    #[inline(always)]
    pub(super) fn verify_state(&mut self, _graph: &ArenaGraph, _owner: Option<&ArenaGraph>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    const COSTS: [u64; 3] = [1, 2, 3];

    fn store(memo: &mut ScoreMemo, node: u32, x: u64, score: f64) {
        memo.store(NodeId(node), x, 0, COSTS, EDGE_LENGTH, score, 0.0, 0.0);
    }

    fn get(memo: &mut ScoreMemo, node: u32, x: u64) -> Option<f64> {
        let slot = memo.lookup(NodeId(node), x, 0, COSTS);
        (slot.level != EMPTY).then_some(slot.score)
    }

    #[test]
    fn a_move_keeps_only_the_movers_entries() {
        let mut memo = ScoreMemo::default();
        store(&mut memo, 1, 10, 1.5);
        store(&mut memo, 2, 20, 2.5);
        memo.moved(NodeId(1));
        assert_eq!(get(&mut memo, 1, 10), Some(1.5));
        assert_eq!(get(&mut memo, 2, 20), None);
        // Entries stored after the move stay valid until another node moves.
        store(&mut memo, 2, 20, 3.5);
        memo.moved(NodeId(1));
        assert_eq!(get(&mut memo, 2, 20), None);
        assert_eq!(get(&mut memo, 1, 10), Some(1.5));
        memo.moved(NodeId(2));
        assert_eq!(get(&mut memo, 1, 10), None);
    }

    #[test]
    fn other_costs_and_new_epochs_miss() {
        let mut memo = ScoreMemo::default();
        store(&mut memo, 1, 10, 1.5);
        assert_eq!(memo.lookup(NodeId(1), 10, 0, [1, 2, 4]).level, EMPTY);
        memo.invalidate();
        assert_eq!(get(&mut memo, 1, 10), None);
    }

    #[test]
    fn growth_keeps_every_live_entry() {
        let mut memo = ScoreMemo::default();
        for x in 0..500 {
            store(&mut memo, 1, x, x as f64);
        }
        for x in 0..500 {
            assert_eq!(get(&mut memo, 1, x), Some(x as f64));
        }
        // A full score supersedes an edge-only entry, never the reverse.
        memo.store(NodeId(1), 7, 0, COSTS, ALL, 7.0, 1.0, 2.0);
        store(&mut memo, 1, 7, 99.0);
        let slot = memo.lookup(NodeId(1), 7, 0, COSTS);
        assert_eq!(
            (slot.level, slot.score, slot.column, slot.symmetry),
            (ALL, 7.0, 1.0, 2.0)
        );
    }
}
