// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Quiet swap searches and transposes of the sized optimizer.
//!
//! Source: optimizer_quiet.go (f0c3bd218). The sized optimizer skips a swap
//! search or a transpose whose outcome it already knows: the node's last swap
//! search found no candidate, or its last transpose failed, in the very graph
//! state the node is in again. Both are deterministic functions of that
//! state: the swap search's shuffle only orders its candidates, and when no
//! candidate qualifies in one order none does in any order. A skipped swap
//! search still makes its random draws, so the random stream is unchanged.
//!
//! Go names a state by its score memo's epoch and move clock. The Rust
//! optimizer has no score memo, so a state is named by an exact image of
//! everything the two operations read and write: the geometry fingerprint of
//! the workspace graph (and of the owning arena when an owner session
//! scores), the raw routing costs and every herd fence. A version is handed
//! out per distinct image, so an entry recorded in one state matches only
//! while every image taken since was bit-identical to it. An outcome is
//! recorded only when the operation left the state as it found it; skipping
//! it is then exactly the same as running it.

use super::super::trial_geometry::GeometryFingerprint;
use super::super::{ArenaGraph, NodeId, Orientation};
use std::collections::BTreeSet;

type HerdImage = Option<(Orientation, u64, BTreeSet<i64>, BTreeSet<i64>)>;

struct QuietImage {
    graph: GeometryFingerprint,
    owner: Option<GeometryFingerprint>,
    costs: [u64; 3],
    herds: Vec<HerdImage>,
}

fn herd_images(graph: &ArenaGraph) -> Vec<HerdImage> {
    graph
        .nodes
        .iter()
        .map(|node| {
            node.herd_assignment.as_ref().map(|herd| {
                (
                    herd.orientation,
                    herd.value.to_bits(),
                    herd.same_side_paired.clone(),
                    herd.opposite_side_paired.clone(),
                )
            })
        })
        .collect()
}

fn same_live_herds(herds: &[HerdImage], graph: &ArenaGraph) -> bool {
    herds.len() == graph.nodes.len()
        && herds.iter().zip(&graph.nodes).all(|(saved, node)| {
            match (saved, node.herd_assignment.as_ref()) {
                (Some((orientation, value, same, opposite)), Some(herd)) => {
                    *orientation == herd.orientation
                        && *value == herd.value.to_bits()
                        && *same == herd.same_side_paired
                        && *opposite == herd.opposite_side_paired
                }
                (None, None) => true,
                _ => false,
            }
        })
}

/// Node ids each fingerprint of a quiet image covers.
struct QuietIds {
    graph: Vec<NodeId>,
    owner: Option<Vec<NodeId>>,
}
impl QuietIds {
    fn of(graph: &ArenaGraph, owner: Option<&ArenaGraph>) -> Self {
        Self {
            graph: graph.geometry_fingerprint_ids(),
            owner: owner.map(ArenaGraph::geometry_fingerprint_ids),
        }
    }
}

impl QuietImage {
    #[cfg(feature = "diagnostic-traces")]
    fn capture(graph: &ArenaGraph, owner: Option<&ArenaGraph>) -> Self {
        Self::capture_of(graph, owner, QuietIds::of(graph, owner))
    }

    fn capture_of(graph: &ArenaGraph, owner: Option<&ArenaGraph>, ids: QuietIds) -> Self {
        let costs = graph.raw_routing_costs();
        Self {
            graph: graph.geometry_fingerprint_of(ids.graph),
            owner: owner
                .zip(ids.owner)
                .map(|(owner, ids)| owner.geometry_fingerprint_of(ids)),
            costs: [costs.0.to_bits(), costs.1.to_bits(), costs.2.to_bits()],
            herds: herd_images(graph),
        }
    }

    /// `self.same(&QuietImage::capture(graph, owner))` without capturing.
    fn matches_live(&self, graph: &ArenaGraph, owner: Option<&ArenaGraph>, ids: &QuietIds) -> bool {
        let costs = graph.raw_routing_costs();
        self.costs == [costs.0.to_bits(), costs.1.to_bits(), costs.2.to_bits()]
            && same_live_herds(&self.herds, graph)
            && self.graph.matches_live_with(graph, &ids.graph)
            && match (&self.owner, owner, &ids.owner) {
                (Some(a), Some(owner), Some(ids)) => a.matches_live_with(owner, ids),
                (None, None, _) => true,
                _ => false,
            }
    }

    fn same(&self, other: &Self) -> bool {
        self.costs == other.costs
            && self.herds == other.herds
            && self.graph.same(&other.graph)
            && match (&self.owner, &other.owner) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
    }
}

#[derive(Clone, Copy, Default)]
struct QuietEntry {
    // Versions start at 1; zero matches no state.
    no_swap: u64,
    no_transpose: u64,
}

/// optimizerQuietNode per graph node, with the version of the last image.
#[derive(Default)]
pub(super) struct SizedQuiet {
    version: u64,
    last: Option<QuietImage>,
    entries: Vec<QuietEntry>,
    #[cfg(feature = "diagnostic-traces")]
    pub(super) stats: std::collections::BTreeMap<&'static str, u64>,
}

#[cfg(feature = "diagnostic-traces")]
fn stats_enabled() -> bool {
    crate::internal::trace_env_enabled("D2RS_QUIET_STATS")
}

#[cfg(feature = "diagnostic-traces")]
impl Drop for SizedQuiet {
    fn drop(&mut self) {
        if stats_enabled() && !self.stats.is_empty() {
            eprintln!("SIZED_QUIET_STATS {:?}", self.stats);
        }
    }
}

impl SizedQuiet {
    /// Diagnostic: count an event.
    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn count(&mut self, event: &'static str) {
        if stats_enabled() {
            *self.stats.entry(event).or_default() += 1;
        }
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    pub(super) fn count(&mut self, _event: &'static str) {}
}

impl SizedQuiet {
    /// The version naming the current state.
    pub(super) fn stamp(&mut self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) -> u64 {
        #[cfg(feature = "diagnostic-traces")]
        if stats_enabled() {
            let image = QuietImage::capture(graph, owner);
            let reason = match &self.last {
                None => "first",
                Some(last) if last.costs != image.costs => "costs",
                Some(last) if last.herds != image.herds => "herds",
                Some(last) => last.graph.difference(&image.graph).map_or_else(
                    || match (&last.owner, &image.owner) {
                        (Some(a), Some(b)) => a.difference(b).map_or("same", |field| match field {
                            "nodes" => "owner.nodes",
                            "owner_points" => "owner.owner_points",
                            "members" => "owner.members",
                            "generations" => "owner.generations",
                            _ => "owner.other",
                        }),
                        (None, None) => "same",
                        _ => "owner.presence",
                    },
                    |field| field,
                ),
            };
            *self.stats.entry(reason).or_default() += 1;
            if !self.last.as_ref().is_some_and(|last| last.same(&image)) {
                self.version += 1;
                self.last = Some(image);
            }
            return self.version;
        }
        // Compare the last image with the live state in place; capture a new
        // image (into a new version) only when the state differs.
        let ids = QuietIds::of(graph, owner);
        if !self
            .last
            .as_ref()
            .is_some_and(|last| last.matches_live(graph, owner, &ids))
        {
            self.version += 1;
            self.last = Some(QuietImage::capture_of(graph, owner, ids));
        }
        self.version
    }

    fn entry(&mut self, node: NodeId) -> &mut QuietEntry {
        let index = node.0 as usize;
        if self.entries.len() <= index {
            self.entries.resize(index + 1, QuietEntry::default());
        }
        &mut self.entries[index]
    }

    pub(super) fn swap_known_empty(&mut self, node: NodeId, stamp: u64) -> bool {
        self.entry(node).no_swap == stamp
    }

    pub(super) fn record_no_swap(&mut self, node: NodeId, stamp: u64) {
        self.entry(node).no_swap = stamp;
    }

    pub(super) fn transpose_known_failed(&mut self, node: NodeId, stamp: u64) -> bool {
        self.entry(node).no_transpose == stamp
    }

    pub(super) fn record_no_transpose(&mut self, node: NodeId, stamp: u64) {
        self.entry(node).no_transpose = stamp;
    }
}

/// Diagnostic cross-check: with `D2RS_VERIFY_SIZED_QUIET` set, skipped
/// operations run anyway and must find nothing and change nothing.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn verify() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_SIZED_QUIET")
}

#[cfg(not(feature = "diagnostic-traces"))]
pub(super) const fn verify() -> bool {
    false
}
