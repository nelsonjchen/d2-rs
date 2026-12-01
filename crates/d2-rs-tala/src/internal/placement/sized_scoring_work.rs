// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! optimization_guard.go530–546: charge legacy optimizer scoring scans.
//! `len(node.Edges)+1` and `len(node.Graph.Nodes)` are slice-header fields.
//! A context whose polls cannot replace those headers reuses one direct read
//! for every charge of that node, including a score-memo hit. Contexts that
//! can mutate the owner keep the validating header reads.
use crate::internal::limits::{
    OptimizationError, OptimizationResourceLimitDetail, OptimizationWorkGuard,
};
use crate::internal::{ArenaGraph, NodeId, OwnerGraphId, OwnerTopologyError};

/// Incident and member lengths of one node, read once while a sweep's polls
/// cannot replace the slice headers. `edges` is `len(incident)+1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ScoringChargeLens {
    node: NodeId,
    graph: OwnerGraphId,
    edges: u64,
    members: u64,
}

impl ScoringChargeLens {
    /// `None` when the node has no graph. The charge then reports that error
    /// itself, from a live read.
    pub(super) fn prepare(owner: &ArenaGraph, node: NodeId) -> Option<Self> {
        let graph = owner.topology_node_owner(node)?;
        let (edges, members) = direct_lengths(owner, node, graph).ok()?;
        Some(Self {
            node,
            graph,
            edges,
            members,
        })
    }
}

pub(super) fn charge(
    owner: &mut ArenaGraph,
    node: Option<NodeId>,
    abductions: usize,
    symmetry: bool,
    guard: &mut OptimizationWorkGuard<'_>,
    lens: Option<&ScoringChargeLens>,
) -> Result<(), OptimizationError> {
    let missing = || {
        OptimizationError::Invalid(format!(
            "TALA {} scoring requires a node with a graph",
            guard.location()
        ))
    };
    let Some(node) = node else {
        return Err(missing());
    };
    // The charge's own poll runs after these lengths are taken, so a context
    // that only cancels cannot change them. A context that can mutate the
    // owner re-reads the validating headers, including on a score-memo hit.
    let context = guard.context();
    let stable = context.stable_sized_owner() || context.polls_cannot_move_nodes();
    let (edges, members) =
        if let Some(lens) = lens.filter(|candidate| stable && candidate.node == node) {
            #[cfg(feature = "diagnostic-traces")]
            verify_lengths(owner, lens.node, lens.graph, lens.edges, lens.members);
            (lens.edges, lens.members)
        } else if stable {
            let graph = owner.topology_node_owner(node).ok_or_else(missing)?;
            let lengths = direct_lengths(owner, node, graph)?;
            #[cfg(feature = "diagnostic-traces")]
            verify_lengths(owner, node, graph, lengths.0, lengths.1);
            lengths
        } else {
            let graph = owner.topology_node_owner(node).ok_or_else(missing)?;
            header_lengths(owner, node, graph)?
        };
    let mut search = members.wrapping_add(abductions as u64).wrapping_add(1);
    if symmetry {
        search = search
            .checked_add(edges)
            .ok_or_else(|| OptimizationError::ResourceLimit {
                location: guard.location().into(),
                detail: OptimizationResourceLimitDetail::ScoringArithmeticOverflow,
            })?;
    }
    #[cfg(feature = "diagnostic-traces")]
    {
        guard.add_product_with_owner(edges, search, owner)
    }
    #[cfg(not(feature = "diagnostic-traces"))]
    {
        guard.add_product(edges, search)
    }
}

fn direct_lengths(
    owner: &ArenaGraph,
    node: NodeId,
    graph: OwnerGraphId,
) -> Result<(u64, u64), OptimizationError> {
    let members = owner
        .owner_graph_view(graph)
        .ok_or_else(|| {
            OptimizationError::Invalid(OwnerTopologyError::UnknownGraph(graph).to_string())
        })?
        .nodes
        .len() as u64;
    let edges = (owner.owner_node_incident_count(node) as u64).wrapping_add(1);
    Ok((edges, members))
}

fn header_lengths(
    owner: &ArenaGraph,
    node: NodeId,
    graph: OwnerGraphId,
) -> Result<(u64, u64), OptimizationError> {
    let edges = (owner
        .owner_node_incident_header(node)
        .map_err(|error| OptimizationError::Invalid(error.to_string()))?
        .len() as u64)
        .wrapping_add(1);
    let members = owner
        .owner_graph_member_header(graph)
        .map_err(|error| OptimizationError::Invalid(error.to_string()))?
        .len() as u64;
    Ok((edges, members))
}

#[cfg(feature = "diagnostic-traces")]
fn verify_lengths(owner: &ArenaGraph, node: NodeId, graph: OwnerGraphId, edges: u64, members: u64) {
    if !crate::internal::trace_env_enabled("D2RS_VERIFY_SCORING_VIEW") || std::thread::panicking() {
        return;
    }
    let (live_edges, live_members) =
        header_lengths(owner, node, graph).expect("scoring charge lens node");
    assert_eq!(
        edges, live_edges,
        "scoring charge incident length for {node:?}"
    );
    assert_eq!(
        members, live_members,
        "scoring charge member length for {node:?}"
    );
    crate::internal::call_counts::count!(ScoringViewChargeLensVerified);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::limits::{Context, ContextError};
    use crate::{Edge, Graph, Node, Size};

    struct ChargeContext {
        stable: bool,
        polls: bool,
    }

    impl Context for ChargeContext {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<ContextError> {
            None
        }
        fn stable_sized_owner(&self) -> bool {
            self.stable
        }
        fn polls_cannot_move_nodes(&self) -> bool {
            self.polls
        }
    }

    fn owner() -> ArenaGraph {
        let mut graph = Graph::default();
        let a = graph.add_node(Node::new(
            "a",
            Size {
                width: 40.0,
                height: 20.0,
            },
        ));
        let b = graph.add_node(Node::new(
            "b",
            Size {
                width: 40.0,
                height: 20.0,
            },
        ));
        let c = graph.add_node(Node::new(
            "c",
            Size {
                width: 40.0,
                height: 20.0,
            },
        ));
        graph.add_edge(Edge {
            source: a,
            target: b,
        });
        graph.add_edge(Edge {
            source: a,
            target: c,
        });
        ArenaGraph::from_input(&graph)
    }

    fn used(
        owner: &mut ArenaGraph,
        node: NodeId,
        stable: bool,
        polls: bool,
        symmetry: bool,
        abductions: usize,
        lens: Option<&ScoringChargeLens>,
    ) -> u64 {
        let context = ChargeContext { stable, polls };
        let mut guard =
            OptimizationWorkGuard::new(Some(&context), "charge-test", u64::MAX).unwrap();
        charge(owner, Some(node), abductions, symmetry, &mut guard, lens).unwrap();
        guard.used()
    }

    #[test]
    fn stable_charge_matches_header_reads_and_ignores_a_foreign_lens() {
        let mut owner = owner();
        let node = NodeId(0);
        let other = NodeId(1);
        let lens = ScoringChargeLens::prepare(&owner, node).unwrap();
        let foreign = ScoringChargeLens::prepare(&owner, other).unwrap();
        assert_ne!(lens, foreign);
        for symmetry in [false, true] {
            for abductions in [0, 4] {
                let header = used(&mut owner, node, false, false, symmetry, abductions, None);
                let direct = used(&mut owner, node, true, false, symmetry, abductions, None);
                let cached = used(
                    &mut owner,
                    node,
                    true,
                    false,
                    symmetry,
                    abductions,
                    Some(&lens),
                );
                let cancellation = used(&mut owner, node, false, true, symmetry, abductions, None);
                let ignored = used(
                    &mut owner,
                    node,
                    true,
                    false,
                    symmetry,
                    abductions,
                    Some(&foreign),
                );
                assert_eq!(header, direct, "direct length read");
                assert_eq!(header, cached, "prepared lens");
                assert_eq!(header, cancellation, "cancellation-only poll");
                assert_eq!(header, ignored, "lens of another node");
                assert_ne!(header, 0);
            }
        }
        // a has two incidents, b has one: a foreign lens must not be applied.
        let other_header = used(&mut owner, other, false, false, false, 0, None);
        assert_ne!(
            used(&mut owner, node, false, false, false, 0, None),
            other_header
        );
    }

    #[test]
    fn unstable_charge_ignores_a_stale_lens_after_an_incident_append() {
        let mut owner = owner();
        let node = NodeId(0);
        let lens = ScoringChargeLens::prepare(&owner, node).unwrap();
        let before = used(&mut owner, node, false, false, false, 0, None);
        owner
            .append_owner_incident_slot(node, None)
            .expect("incident slot");
        let header = used(&mut owner, node, false, false, false, 0, None);
        let stale_under_unstable = used(&mut owner, node, false, false, false, 0, Some(&lens));
        let fresh = ScoringChargeLens::prepare(&owner, node).unwrap();
        let cached = used(&mut owner, node, true, false, false, 0, Some(&fresh));
        let direct = used(&mut owner, node, true, false, true, 0, None);
        let header_symmetry = used(&mut owner, node, false, false, true, 0, None);
        assert_ne!(before, header, "append changes the incident factor");
        assert_eq!(header, stale_under_unstable, "mutating context re-reads");
        assert_eq!(header, cached, "fresh lens matches the new header");
        assert_ne!(lens, fresh);
        assert_eq!(direct, header_symmetry, "symmetry uses the new length");
    }

    #[test]
    fn missing_node_error_is_unchanged_for_stable_and_unstable_contexts() {
        let mut owner = owner();
        let cases = [(false, false), (true, false), (false, true)];
        let mut errors = Vec::new();
        for (stable, polls) in cases {
            let context = ChargeContext { stable, polls };
            let mut guard =
                OptimizationWorkGuard::new(Some(&context), "charge-test", u64::MAX).unwrap();
            errors.push(charge(&mut owner, None, 0, false, &mut guard, None).unwrap_err());
            errors
                .push(charge(&mut owner, Some(NodeId(99)), 0, true, &mut guard, None).unwrap_err());
        }
        assert!(errors.iter().all(|error| error == &errors[0]));
        assert_eq!(
            errors[0],
            OptimizationError::Invalid(
                "TALA charge-test scoring requires a node with a graph".to_string()
            )
        );
    }
}
