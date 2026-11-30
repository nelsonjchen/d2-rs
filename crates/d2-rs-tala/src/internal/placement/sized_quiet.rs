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
//! As in Go, the score memo's epoch and move clock name the state, with the
//! routing costs (sized_score_memo.rs): every change the optimizer makes
//! advances the clock (a move) or starts a new epoch (everything else). An
//! outcome is recorded only when the operation left the stamp as it found
//! it. `QuietImage` is the exact image of the state the memo compares where
//! Go compares its state image: across the stages between optimize calls,
//! and across a failed transpose or a hub retry.

use super::super::trial_geometry::GeometryFingerprint;
use super::super::{ArenaGraph, NodeId, Orientation};
use super::score_memo::{Stamp, routing_cost_bits};
use std::collections::BTreeSet;

type HerdImage = Option<(Orientation, u64, BTreeSet<i64>, BTreeSet<i64>)>;

/// An exact image of everything the sized optimizer's scores, swap searches
/// and transposes read: the geometry fingerprint of the workspace graph (and
/// of the owning arena when an owner session scores), the raw routing costs
/// and every herd fence.
#[derive(Default)]
pub(super) struct QuietImage {
    graph: GeometryFingerprint,
    owner: Option<GeometryFingerprint>,
    costs: [u64; 3],
    herds: Vec<HerdImage>,
}

/// Every arena node: a superset of the nodes a trial checkpoint covers, so
/// an unchanged image proves every node unchanged.
fn all_node_ids(count: usize) -> impl ExactSizeIterator<Item = NodeId> + Clone {
    (0..count).map(|index| NodeId(index as u32))
}

fn herd_images(graph: &ArenaGraph) -> impl ExactSizeIterator<Item = HerdImage> + '_ {
    graph.nodes.iter().map(|node| {
        node.herd_assignment.as_ref().map(|herd| {
            (
                herd.orientation,
                herd.value.to_bits(),
                herd.same_side_paired.clone(),
                herd.opposite_side_paired.clone(),
            )
        })
    })
}

impl QuietImage {
    pub(super) fn capture(&mut self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) {
        self.graph.capture(graph, all_node_ids(graph.nodes.len()));
        if let Some(owner) = owner {
            self.owner
                .get_or_insert_with(GeometryFingerprint::default)
                .capture(owner, all_node_ids(owner.nodes.len()));
        } else {
            self.owner = None;
        }
        self.costs = routing_cost_bits(graph);
        self.herds.clear();
        self.herds.extend(herd_images(graph));

        #[cfg(feature = "diagnostic-traces")]
        if verify_image() {
            assert!(
                self.same(&Self::capture_eager(graph, owner)),
                "reused sized optimizer image differs from the eager capture"
            );
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    fn capture_eager(graph: &ArenaGraph, owner: Option<&ArenaGraph>) -> Self {
        let fingerprint = |graph: &ArenaGraph| {
            let ids: Vec<_> = all_node_ids(graph.nodes.len()).collect();
            let mut saved = GeometryFingerprint::default();
            saved.capture(graph, ids.iter().copied());
            saved
        };
        Self {
            graph: fingerprint(graph),
            owner: owner.map(fingerprint),
            costs: routing_cost_bits(graph),
            herds: herd_images(graph).collect(),
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    fn same(&self, other: &Self) -> bool {
        self.graph.same(&other.graph)
            && match (&self.owner, &other.owner) {
                (Some(a), Some(b)) => a.same(b),
                (None, None) => true,
                _ => false,
            }
            && self.costs == other.costs
            && self.herds == other.herds
    }

    /// Whether an image captured now would equal this one, compared in place
    /// over the node ids the capture covered.
    pub(super) fn matches(&self, graph: &ArenaGraph, owner: Option<&ArenaGraph>) -> bool {
        let unchanged = self.costs == routing_cost_bits(graph)
            && self.herds.len() == graph.nodes.len()
            && self.herds.iter().zip(&graph.nodes).all(|(saved, node)| {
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
            && self
                .graph
                .matches_live_with(graph, all_node_ids(graph.nodes.len()))
            && match (&self.owner, owner) {
                (Some(saved), Some(owner)) => {
                    saved.matches_live_with(owner, all_node_ids(owner.nodes.len()))
                }
                (None, None) => true,
                _ => false,
            };
        #[cfg(feature = "diagnostic-traces")]
        if verify_image() || verify() {
            assert_eq!(
                unchanged,
                self.same(&Self::capture_eager(graph, owner)),
                "in-place sized quiet image comparison differs from a capture"
            );
        }
        unchanged
    }
}

#[cfg(feature = "diagnostic-traces")]
fn verify_image() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_SIZED_SCORE_IMAGE")
}

#[derive(Clone, Copy, Default)]
struct QuietEntry {
    // Zero stamps match no state (epochs start at 1).
    no_swap: Stamp,
    no_transpose: Stamp,
}

/// optimizerQuietNode per graph node.
#[derive(Default)]
pub(super) struct SizedQuiet {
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
    #[inline(always)]
    pub(super) fn count(&mut self, _event: &'static str) {}
}

impl SizedQuiet {
    fn entry(&mut self, node: NodeId) -> &mut QuietEntry {
        let index = node.0 as usize;
        if self.entries.len() <= index {
            self.entries.resize(index + 1, QuietEntry::default());
        }
        &mut self.entries[index]
    }

    pub(super) fn swap_known_empty(&mut self, node: NodeId, stamp: Option<Stamp>) -> bool {
        stamp.is_some_and(|stamp| self.entry(node).no_swap == stamp)
    }

    pub(super) fn record_no_swap(&mut self, node: NodeId, stamp: Stamp) {
        self.entry(node).no_swap = stamp;
    }

    pub(super) fn transpose_known_failed(&mut self, node: NodeId, stamp: Option<Stamp>) -> bool {
        stamp.is_some_and(|stamp| self.entry(node).no_transpose == stamp)
    }

    pub(super) fn record_no_transpose(&mut self, node: NodeId, stamp: Stamp) {
        self.entry(node).no_transpose = stamp;
    }
}

/// Diagnostic cross-check: with `D2RS_VERIFY_SIZED_QUIET` set, skipped
/// operations run anyway and must find nothing and change nothing, every
/// score memo hit is checked against a fresh evaluation, and every state the
/// memo names by one epoch and clock is checked to be the same state.
#[cfg(feature = "diagnostic-traces")]
pub(super) fn verify() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_SIZED_QUIET")
}

#[cfg(not(feature = "diagnostic-traces"))]
pub(super) const fn verify() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Graph, Node, Point, Size};

    #[test]
    fn recaptured_image_tracks_dense_coverage_and_exact_owner_geometry() {
        let mut input = Graph::default();
        let node = input.add_node(Node::new(
            "owner",
            Size {
                width: 20.0,
                height: 30.0,
            },
        ));
        let mut owner = ArenaGraph::from_input(&input);
        let empty = ArenaGraph::from_input(&Graph::default());
        let mut image = QuietImage::default();
        let bound = owner.allocate_owner_node_point(Some(Point { x: 0.0, y: 0.0 }));
        owner.bind_owner_node_point(node, bound.clone()).unwrap();
        image.capture(&empty, Some(&owner));
        assert!(image.matches(&empty, Some(&owner)));
        assert!(!image.matches(&empty, None));
        assert!(!image.matches(&empty, Some(&empty)));

        let moved = Point { x: -0.0, y: 0.0 };
        owner.write_owner_point(&bound, moved).unwrap();
        assert!(!image.matches(&empty, Some(&owner)));
        image.capture(&empty, Some(&owner));
        assert!(image.matches(&empty, Some(&owner)));

        let replacement = owner.allocate_owner_node_point(Some(moved));
        owner.bind_owner_node_point(node, replacement).unwrap();
        assert!(!image.matches(&empty, Some(&owner)));

        image.capture(&empty, Some(&empty));
        assert!(image.matches(&empty, Some(&empty)));
        assert!(!image.matches(&empty, Some(&owner)));
        image.capture(&empty, None);
        assert!(image.matches(&empty, None));
    }
}
