// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use super::{NodeId, OptimizationError, OptimizationWorkGuard, OptimizerSpatialIndex};
use super::{OwnerScoreSession, Point, generation};

/// optimizer_move.go: a prepared scan can count consecutive proposals while
/// the graph is stationary. Flush before a move, a live scan, or the final
/// context check. A rejected bulk charge leaves the guard ready to replay.
pub(super) struct CandidateWork<'a> {
    points: &'a [Point],
    current: Point,
    fixed_origin: Option<Point>,
    start: usize,
    units: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum FlushBefore {
    LiveCheck,
    Move,
    Observation,
}

impl<'a> CandidateWork<'a> {
    pub(super) fn new(points: &'a [Point], current: Point, fixed_origin: Option<Point>) -> Self {
        Self {
            points,
            current,
            fixed_origin,
            start: 0,
            units: 0,
        }
    }

    pub(super) fn add(&mut self, units: u64) {
        // Candidate and graph sizes bound the total well below u64::MAX.
        self.units += units;
    }

    #[inline]
    pub(super) fn flush(
        &mut self,
        spatial: &mut OptimizerSpatialIndex,
        session: &mut OwnerScoreSession<'_>,
        guard: &mut OptimizationWorkGuard<'_>,
        node: NodeId,
        end: usize,
        before: FlushBefore,
    ) -> Result<(), OptimizationError> {
        if self.units == 0 {
            return Ok(());
        }
        let start = std::mem::replace(&mut self.start, end);
        let units = std::mem::take(&mut self.units);
        #[cfg(feature = "diagnostic-traces")]
        if super::quiet::verify() {
            // The stepped comparison must not poll or charge the live guard.
            let mut stepped =
                OptimizationWorkGuard::new(Some(&Uncancelled), guard.location(), u64::MAX)?;
            let first_admitted = self.replay(
                spatial,
                session,
                &mut stepped,
                node,
                &self.points[start..end],
                before,
            )?;
            assert_eq!(
                first_admitted,
                (before == FlushBefore::Move).then(|| end - start - 1)
            );
            assert_eq!(
                stepped.used(),
                units,
                "counted sized candidate work differs from the stepped checks"
            );
            crate::internal::call_counts::count!(SizedMoveWorkBatchVerified);
        }
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(SizedMoveWorkBatch);

        if generation::charge_or_replay(session.owner_mut(), guard, units)? {
            self.replay(
                spatial,
                session,
                guard,
                node,
                &self.points[start..end],
                before,
            )?;
        }
        Ok(())
    }

    #[cold]
    fn replay(
        &self,
        spatial: &mut OptimizerSpatialIndex,
        session: &mut OwnerScoreSession<'_>,
        guard: &mut OptimizationWorkGuard<'_>,
        node: NodeId,
        points: &[Point],
        before: FlushBefore,
    ) -> Result<Option<usize>, OptimizationError> {
        let receiver = session.current_view();
        let owner = session.owner_mut();
        let mut first_admitted = None;
        for (i, point) in points.iter().enumerate() {
            #[cfg(feature = "diagnostic-traces")]
            guard.step_with_owner(owner)?;
            #[cfg(not(feature = "diagnostic-traces"))]
            guard.step()?;
            if (before == FlushBefore::LiveCheck && i + 1 == points.len())
                || self
                    .fixed_origin
                    .is_some_and(|origin| point.x < origin.x || point.y < origin.y)
            {
                continue;
            }
            if *point == self.current
                || spatial.can_move(owner, receiver, Some(node), Some(point), guard)?
            {
                first_admitted.get_or_insert(i);
            }
        }
        Ok(first_admitted)
    }
}

#[cfg(any(test, feature = "diagnostic-traces"))]
struct Uncancelled;

#[cfg(any(test, feature = "diagnostic-traces"))]
impl crate::internal::limits::Context for Uncancelled {
    fn done(&self) -> Option<bool> {
        None
    }

    fn error(&self) -> Option<crate::internal::limits::ContextError> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::{ArenaGraph, CanonicalScoreMapping, OwnerGraphId};
    use crate::{Graph, Node, Size};

    #[test]
    fn rejected_charge_replays_to_the_first_work_limit() {
        let mut input = Graph::default();
        let size = Size {
            width: 20.,
            height: 20.,
        };
        let node = input.add_node(Node::new("moving", size));
        let sibling = input.add_node(Node::new("stationary", size));
        let current = Point { x: 0., y: 0. };
        let occupied = Point { x: 80., y: 0. };
        let mut owner = ArenaGraph::from_input(&input);
        owner.set_position(node, current);
        owner.set_position(sibling, occupied);
        let receiver = OwnerGraphId(0);
        let mapping = CanonicalScoreMapping::new(
            owner.topology_arena_id().unwrap(),
            vec![node, sibling],
            vec![],
        );
        let mut session = OwnerScoreSession::new(&mut owner, receiver, mapping, None).unwrap();
        let mut spatial = OptimizerSpatialIndex::default();
        let mut exact =
            OptimizationWorkGuard::new(Some(&Uncancelled), "LocalOptimize", u64::MAX).unwrap();
        assert!(
            !spatial
                .can_move(
                    session.owner_mut(),
                    receiver,
                    Some(node),
                    Some(&occupied),
                    &mut exact
                )
                .unwrap()
        );
        // The first proposal fails the origin check, the second hits a
        // stationary node, and the last bypasses the scan at the original point.
        let points = [Point { x: -40., y: 0. }, occupied, current];
        let total = exact.used() + 3;
        let guard_for =
            |limit| OptimizationWorkGuard::new(Some(&Uncancelled), "LocalOptimize", limit).unwrap();
        for limit in 0..=total {
            let mut work = CandidateWork::new(&points, current, Some(current));
            work.add(total);
            let mut batched = guard_for(limit);
            let mut stepped = guard_for(limit);
            let expected = work.replay(
                &mut spatial,
                &mut session,
                &mut stepped,
                node,
                &points,
                FlushBefore::Move,
            );
            let result = work.flush(
                &mut spatial,
                &mut session,
                &mut batched,
                node,
                points.len(),
                FlushBefore::Move,
            );
            assert_eq!(batched.used(), stepped.used(), "limit {limit}");
            assert_eq!(
                result.map_err(|e| e.to_string()),
                expected.map(|_| ()).map_err(|e| e.to_string())
            );
            assert_eq!(session.owner().position(node), Some(current));
        }
    }
}
