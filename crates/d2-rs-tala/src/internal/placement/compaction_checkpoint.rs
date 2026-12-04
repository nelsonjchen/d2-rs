// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! compaction.go / types.go: arm rollback only after the complete live
//! position snapshot. Validation and interrupted capture are outside the defer.
use super::shared_topology::{OwnerMemberHeader, OwnerNodePointSnapshot};
use super::*;

#[derive(Debug)]
struct CapturedPosition {
    node: NodeId,
    receiver: Option<OwnerGraphId>,
    position: Option<Point>,
    origin: Point,
}

#[derive(Debug, Default)]
pub(super) struct CapturedCompactionPositions {
    positions: Vec<CapturedPosition>,
    // Bound nils need restoration too. Keep bindings in discovery order.
    bindings: Vec<(usize, OwnerNodePointSnapshot)>,
    seen: Vec<bool>,
}
fn invalid(error: impl std::fmt::Display) -> limits::Error {
    limits::Error::Invalid(error.to_string())
}
impl CapturedCompactionPositions {
    pub(super) fn capture_selected(
        &mut self,
        graph: &mut ArenaGraph,
        roots: &[NodeId],
        context: &dyn limits::Context,
    ) -> Result<(), limits::Error> {
        // The caller's subgraph is already a stable slice. Validate it before
        // the first context poll, as allocation of the old header did.
        graph.initialize_shared_topology();
        for &node in roots {
            graph
                .topology_node(node)
                .ok_or_else(|| invalid(OwnerTopologyError::UnknownNode(node)))?;
        }
        self.capture(graph, roots.iter().copied().map(Some), context)
    }

    fn capture(
        &mut self,
        graph: &ArenaGraph,
        roots: impl Iterator<Item = Option<NodeId>>,
        context: &dyn limits::Context,
    ) -> Result<(), limits::Error> {
        // Function arguments in Go retain Graph.Nodes before NewWorkGuard
        // polls the context. Keep that same live backing and logical length.
        let mut guard =
            limits::WorkGuard::new(Some(context), "Compaction", limits::MAX_ENGINE_WORK_UNITS)?;
        self.seen.resize(graph.nodes.len(), false);
        self.positions
            .reserve(roots.size_hint().0.min(graph.nodes.len()));
        for node in roots {
            let receiver = node.and_then(|node| graph.topology_node_owner(node));
            self.enqueue(graph, node, receiver, &mut guard)?;
        }
        let mut index = 0;
        while let Some(&CapturedPosition { node, receiver, .. }) = self.positions.get(index) {
            index += 1;
            let Some(receiver) = receiver else { continue };
            if graph.nodes[node.0 as usize].is_container {
                let children = graph
                    .with_owner_container_entry(receiver, Some(node), |slice| slice.cloned())
                    .ok_or_else(|| invalid(OwnerTopologyError::UnknownGraph(receiver)))?;
                if let Some(children) = children {
                    for i in 0..children.len() {
                        let child = children.get(i).expect("retained child slot");
                        self.enqueue(graph, child, Some(receiver), &mut guard)?;
                    }
                }
            }
            for kind in [
                owner_groups::OwnerGroupKind::Cluster,
                owner_groups::OwnerGroupKind::Sequence,
            ] {
                if kind == owner_groups::OwnerGroupKind::Cluster
                    && !graph.owner_is_cluster_vessel(node)
                {
                    continue;
                }
                if let Some(group) = graph
                    .owner_graph_group_entry(receiver, kind, Some(node))
                    .map_err(invalid)?
                    .flatten()
                {
                    let children = graph.owner_group_fields(group).map_err(invalid)?.nodes;
                    for i in 0..children.len() {
                        let child = children.get(i).expect("retained group slot");
                        self.enqueue(graph, child, Some(receiver), &mut guard)?;
                    }
                }
            }
        }
        guard.finish()?;
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            crate::internal::call_counts::count!(CompactionPositionCaptureVerified);
        }
        Ok(())
    }

    fn enqueue(
        &mut self,
        graph: &ArenaGraph,
        node: Option<NodeId>,
        receiver: Option<OwnerGraphId>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<(), limits::Error> {
        let Some(node) = node else { return Ok(()) };
        let index = node.0 as usize;
        let seen = self.seen.get(index) == Some(&true);
        #[cfg(feature = "diagnostic-traces")]
        let verify = crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE");
        #[cfg(feature = "diagnostic-traces")]
        if verify {
            assert_eq!(seen, self.positions.iter().any(|saved| saved.node == node));
        }
        if seen {
            return Ok(());
        }
        if self.positions.len() >= 10_000 {
            return Err(limits::Error::Invalid(
                "TALA Compaction unique node count exceeds limit 10000".into(),
            ));
        }
        guard.step()?;
        let live = graph
            .topology_node(node)
            .ok_or_else(|| invalid(OwnerTopologyError::UnknownNode(node)))?;
        let binding = if graph.has_bound_points() {
            match graph.owner_node_point(node) {
                Ok(point) => Some(point.snapshot()),
                Err(OwnerTopologyError::UnboundNodePoint(_)) => None,
                Err(error) => return Err(invalid(error)),
            }
        } else {
            None
        };
        let position = binding
            .as_ref()
            .map_or(live.position, OwnerNodePointSnapshot::captured_value);
        #[cfg(feature = "diagnostic-traces")]
        if verify {
            let bits = |point: Point| (point.x.to_bits(), point.y.to_bits());
            assert_eq!(position.map(bits), graph.position(node).map(bits));
            match (&binding, graph.owner_node_point(node)) {
                (Some(actual), Ok(expected)) => assert!(actual.same_state(&expected.snapshot())),
                (None, Err(OwnerTopologyError::UnboundNodePoint(_))) => {}
                _ => panic!("compaction point binding differs from eager capture"),
            }
        }
        if let Some(binding) = binding {
            self.bindings.push((self.positions.len(), binding));
        }
        self.positions.push(CapturedPosition {
            node,
            receiver,
            position,
            origin: live.rect.origin,
        });
        self.seen[index] = true;
        Ok(())
    }

    pub(super) fn restore(&self, graph: &mut ArenaGraph) {
        let mut bindings = self.bindings.iter().peekable();
        for (
            index,
            &CapturedPosition {
                node,
                position,
                origin,
                ..
            },
        ) in self.positions.iter().enumerate()
        {
            if bindings.peek().is_some_and(|(slot, _)| *slot == index) {
                let (_, point) = bindings.next().expect("captured binding slot");
                graph
                    .restore_owner_node_point(node, point)
                    .expect("captured point scope");
            } else {
                graph.nodes[node.0 as usize].position = position;
            }
            graph.nodes[node.0 as usize].rect.origin = origin;
        }
    }

    pub(super) fn release(&mut self) {
        self.positions.clear();
        self.bindings.clear();
        self.seen.clear();
    }

    #[cfg(test)]
    pub(super) fn captured_nodes(&self) -> impl Iterator<Item = NodeId> + '_ {
        self.positions.iter().map(|saved| saved.node)
    }
}

// Outer compaction additionally restores the receiver's routing costs;
// selected-root trial snapshots restore only points, exactly as types.go does.
pub(super) struct CapturedCompactionState {
    receiver: OwnerGraphId,
    positions: CapturedCompactionPositions,
    routing: (f64, f64, f64),
}
impl CapturedCompactionState {
    pub(super) fn capture(
        graph: &mut ArenaGraph,
        receiver: OwnerGraphId,
        context: &dyn limits::Context,
    ) -> Result<Self, limits::Error> {
        let routing = graph.owner_graph_routing_costs(receiver).map_err(invalid)?;
        let roots = graph.owner_graph_member_header(receiver).map_err(invalid)?;
        let mut positions = CapturedCompactionPositions::default();
        positions.capture(graph, retained_slots(&roots), context)?;
        Ok(Self {
            receiver,
            positions,
            routing,
        })
    }
    pub(super) fn restore(&self, graph: &mut ArenaGraph) {
        self.positions.restore(graph);
        graph
            .restore_owner_graph_routing_costs(self.receiver, self.routing)
            .expect("captured routing receiver");
    }
}

fn retained_slots(roots: &OwnerMemberHeader) -> impl ExactSizeIterator<Item = Option<NodeId>> + '_ {
    (0..roots.len()).map(|index| roots.get(index).expect("retained root slot"))
}

pub(super) struct CompactionCheckpoint<'a> {
    graph: &'a mut ArenaGraph,
    state: CapturedCompactionState,
    complete: bool,
}
impl<'a> CompactionCheckpoint<'a> {
    pub(super) fn capture(
        graph: &'a mut ArenaGraph,
        receiver: OwnerGraphId,
        context: &dyn limits::Context,
    ) -> Result<Self, limits::Error> {
        let state = CapturedCompactionState::capture(graph, receiver, context)?;
        Ok(Self {
            graph,
            state,
            complete: false,
        })
    }
    pub(super) fn graph(&mut self) -> &mut ArenaGraph {
        self.graph
    }
    pub(super) fn commit(&mut self) {
        self.complete = true;
    }
}
impl Drop for CompactionCheckpoint<'_> {
    fn drop(&mut self) {
        if !self.complete {
            self.state.restore(self.graph);
        }
    }
}
