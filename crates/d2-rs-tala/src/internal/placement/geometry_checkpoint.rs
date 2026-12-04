// SPDX-License-Identifier: MPL-2.0
//! Geometry-only GraphState sharing from transaction.go:647, 1420.
//! Operations, overlap exceptions and the request guard belong to the caller.
use super::*;

pub(super) struct GeometryCheckpoint {
    prior: Arc<trial_geometry::TrialGeometrySnapshot>,
    spare: Option<Arc<trial_geometry::TrialGeometrySnapshot>>,
}
impl GeometryCheckpoint {
    pub(super) fn validate_commit(
        &self,
        graph: &ArenaGraph,
        overlaps: &BTreeSet<(NodeId, NodeId)>,
        exact_overlaps: &BTreeSet<(NodeId, NodeId)>,
        context: &dyn limits::Context,
        guard: &mut limits::WorkGuard<'_>,
        scratch: &mut binpack_guard::CommitCandidateScratch,
    ) -> Result<bool, limits::Error> {
        self.prior
            .validate_commit(graph, overlaps, exact_overlaps, context, guard, scratch)
    }
    /// NewRequestTransaction with an existing aggregate guard first checks
    /// ensureTransactionWorkGuard, then newTransactionWithOptionsContext.
    /// capture() alone corresponds only to GraphState.updateContext.
    pub(super) fn capture_request(
        graph: &ArenaGraph,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<Self, limits::Error> {
        guard.finish()?;
        guard.finish()?;
        Self::capture(graph, guard)
    }
    pub(super) fn capture(
        graph: &ArenaGraph,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<Self, limits::Error> {
        let mut captured = None;
        graph.capture_trial_geometry_with_guard(guard, &mut captured)?;
        Ok(Self {
            prior: captured.expect("successful geometry capture"),
            spare: None,
        })
    }
    pub(super) fn from_snapshot(prior: trial_geometry::TrialGeometrySnapshot) -> Self {
        Self {
            prior: Arc::new(prior),
            spare: None,
        }
    }
    pub(super) fn preserve(&self) -> Self {
        Self {
            prior: Arc::clone(&self.prior),
            spare: None,
        }
    }
    pub(super) fn clone_geometry(
        &self,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<Self, limits::Error> {
        guard.finish()?;
        Ok(self.preserve())
    }
    pub(super) fn update(
        &mut self,
        graph: &mut ArenaGraph,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<(), limits::Error> {
        // Go's UpdateState captures into a spare GraphState. A failed
        // capture or a preserved checkpoint must keep its prior image.
        if let Err(error) = graph.capture_trial_geometry_with_guard(guard, &mut self.spare) {
            self.spare = None;
            self.rollback(graph);
            return Err(error);
        }
        let updated = self.spare.take().expect("successful geometry capture");
        let mut previous = std::mem::replace(&mut self.prior, updated);
        if Arc::get_mut(&mut previous).is_some() {
            self.spare = Some(previous);
        }
        Ok(())
    }
    pub(super) fn rollback(&self, graph: &mut ArenaGraph) {
        graph.restore_trial_geometry_snapshot_ref(&self.prior);
    }
    pub(super) fn original_size(&self, node: NodeId) -> Option<Size> {
        self.prior.original_size(node)
    }
    pub(super) fn original_position(&self, node: NodeId) -> Option<Point> {
        self.prior.original_position(node)
    }
    #[cfg(test)]
    pub(super) fn shares_prior(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.prior, &other.prior)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Background;
    impl limits::Context for Background {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<limits::ContextError> {
            None
        }
    }

    #[test]
    fn refresh_reuses_private_image_and_preserves_shared_and_failed_rollback() {
        let mut input = crate::Graph::default();
        for name in ["first", "second"] {
            input.add_node(crate::Node::new(
                name,
                Size {
                    width: 30.,
                    height: 20.,
                },
            ));
        }
        let mut graph = ArenaGraph::from_input(&input);
        let first = NodeId(0);
        let second = NodeId(1);
        let before = Point { x: -0., y: 5. };
        let accepted = Point { x: 80., y: 5. };
        let mut guard = limits::WorkGuard::new(Some(&Background), "Transaction", 1000).unwrap();
        let initial_binding = graph.allocate_owner_node_point(Some(before));
        graph.bind_owner_node_point(first, initial_binding).unwrap();
        graph.set_position(second, before);
        let mut checkpoint = GeometryCheckpoint::capture(&graph, &mut guard).unwrap();
        let initial_image = Arc::as_ptr(&checkpoint.prior);
        let per_capture_work = guard.used();

        let accepted_binding = graph.allocate_owner_node_point(Some(accepted));
        graph
            .bind_owner_node_point(first, accepted_binding.clone())
            .unwrap();
        checkpoint.update(&mut graph, &mut guard).unwrap();
        let preserved = checkpoint.preserve();

        let nil_binding = graph.allocate_owner_node_point(None);
        graph
            .bind_owner_node_point(first, nil_binding.clone())
            .unwrap();
        checkpoint.update(&mut graph, &mut guard).unwrap();
        assert_eq!(Arc::as_ptr(&checkpoint.prior), initial_image);
        assert!(checkpoint.spare.is_none());
        assert_eq!(guard.used(), 3 * per_capture_work);
        assert_eq!(checkpoint.original_position(first), None);

        checkpoint.update(&mut graph, &mut guard).unwrap();
        assert!(checkpoint.spare.is_some());
        graph.set_position(second, accepted);
        let mut reject = limits::WorkGuard::new(Some(&Background), "Transaction", 1).unwrap();
        assert!(checkpoint.update(&mut graph, &mut reject).is_err());
        assert_eq!(graph.position(first), None);
        assert_eq!(
            graph.position(second).unwrap().x.to_bits(),
            before.x.to_bits()
        );
        assert!(
            graph
                .owner_node_point(first)
                .unwrap()
                .same_allocation(&nil_binding)
        );

        preserved.rollback(&mut graph);
        assert_eq!(graph.position(first), Some(accepted));
        assert!(
            graph
                .owner_node_point(first)
                .unwrap()
                .same_allocation(&accepted_binding)
        );
    }
}
