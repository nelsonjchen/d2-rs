// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
// Included in shared_topology; the field/header scope cannot be forged.
#[derive(Clone, Debug)]
pub(super) struct OwnerNodePoint {
    arena: OwnerArenaId,
    scope: MemberScopeId,
    point: Option<SharedOwnerPoint>,
}
impl OwnerNodePoint {
    /// The same geo.Point allocation used by route endpoints and node origins.
    pub(super) fn shared_point(&self) -> Option<SharedOwnerPoint> {
        self.point.clone()
    }
    pub(super) fn get(&self) -> Option<Point> {
        self.point.as_ref().map(SharedOwnerPoint::get)
    }
    pub(super) fn same_allocation(&self, other: &Self) -> bool {
        match (&self.point, &other.point) {
            (Some(a), Some(b)) => a.same_allocation(b),
            (None, None) => true,
            _ => false,
        }
    }
    pub(super) fn snapshot(&self) -> OwnerNodePointSnapshot {
        OwnerNodePointSnapshot {
            header: self.clone(),
            value: self.get(),
        }
    }
}
#[derive(Clone, Debug)]
pub(super) struct OwnerNodePointSnapshot {
    header: OwnerNodePoint,
    value: Option<Point>,
}
impl OwnerNodePointSnapshot {
    pub(super) fn captured_value(&self) -> Option<Point> {
        self.value
    }
    /// Same binding (arena, scope and allocation) holding the same bits.
    pub(super) fn same_state(&self, other: &Self) -> bool {
        self.header.arena == other.header.arena
            && self.header.scope == other.header.scope
            && self.header.same_allocation(&other.header)
            && match (self.value, other.value) {
                (Some(a), Some(b)) => {
                    a.x.to_bits() == b.x.to_bits() && a.y.to_bits() == b.y.to_bits()
                }
                (None, None) => true,
                _ => false,
            }
    }
}
impl ArenaGraph {
    pub(super) fn unpositioned_node_count(&self) -> usize {
        let mut count = self.nodes.unpositioned();
        // A binding shadows the inline slot even when its point is nil.
        if self.has_bound_points() {
            for (node, bound) in self.shared_topology.points.iter() {
                if let Some(record) = self.nodes.get(node.0 as usize) {
                    count += usize::from(bound.is_none());
                    count -= usize::from(record.position.is_none());
                }
            }
        }
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_POSITION_COUNT") {
            let rescanned = (0..self.nodes.len())
                .filter(|&index| self.position(NodeId(index as u32)).is_none())
                .count();
            assert_eq!(count, rescanned, "arena unpositioned node count");
        }
        count
    }

    /// Materialize an inline production TopLeft before entering the pointer
    /// kernel. Existing explicit bindings retain their allocation unchanged.
    pub(super) fn materialize_owner_node_point(
        &mut self,
        node: NodeId,
    ) -> Result<bool, OwnerTopologyError> {
        self.require_topology_node(node)?;
        if self.shared_topology.points.contains_key(&node) {
            return Ok(false);
        }
        self.shared_topology.points.insert(
            node,
            self.nodes[node.0 as usize]
                .position
                .map(SharedOwnerPoint::new),
        );
        Ok(true)
    }
    pub(super) fn release_materialized_owner_node_point(&mut self, node: NodeId) {
        let value = self.position(node);
        self.trial_geometry_writes.record_node(node);
        self.shared_topology.points.remove(&node);
        self.nodes.edit_position(node, |record| {
            record.position = value;
            if let Some(value) = value {
                record.rect.origin = value;
            }
        });
    }
    #[inline]
    fn validate_owner_point(&self, point: &OwnerNodePoint) -> Result<(), OwnerTopologyError> {
        if Some(point.arena) != self.topology_arena_id() {
            return Err(OwnerTopologyError::ForeignArena {
                expected: self.topology_arena_id(),
                actual: Some(point.arena),
            });
        }
        if !MemberScopeId::same_scope(&point.scope, &self.shared_topology.member_scope) {
            return Err(OwnerTopologyError::ForeignPointScope);
        }
        Ok(())
    }
    fn wrap_owner_point(&self, point: Option<SharedOwnerPoint>) -> OwnerNodePoint {
        OwnerNodePoint {
            arena: self.topology_arena_id().expect("initialized owner"),
            scope: self.shared_topology.member_scope,
            point,
        }
    }
    pub(super) fn allocate_owner_node_point(&mut self, value: Option<Point>) -> OwnerNodePoint {
        self.initialize_shared_topology();
        self.wrap_owner_point(value.map(SharedOwnerPoint::new))
    }
    pub(super) fn owner_node_point(
        &self,
        node: NodeId,
    ) -> Result<OwnerNodePoint, OwnerTopologyError> {
        self.require_topology_node(node)?;
        Ok(self.wrap_owner_point(
            self.shared_topology
                .points
                .get(&node)
                .ok_or(OwnerTopologyError::UnboundNodePoint(node))?
                .clone(),
        ))
    }
    pub(super) fn bind_owner_node_point(
        &mut self,
        node: NodeId,
        point: OwnerNodePoint,
    ) -> Result<(), OwnerTopologyError> {
        self.require_topology_node(node)?;
        self.validate_owner_point(&point)?;
        self.trial_geometry_writes.record_node(node);
        self.shared_topology.points.insert(node, point.point);
        self.nodes.edit_position(node, |record| record.position = None);
        Ok(())
    }
    #[track_caller]
    pub(super) fn write_owner_point(
        &mut self,
        point: &OwnerNodePoint,
        value: Point,
    ) -> Result<(), OwnerTopologyError> {
        self.validate_owner_point(point)?;
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_value("D2RS_TRACE_OWNER_POINT_MUTATION").is_some()
            && let Some(backing) = point.point.as_ref()
        {
            for (node, bound) in self
                .shared_topology
                .points
                .iter()
                .collect::<std::collections::BTreeMap<_, _>>()
            {
                if bound
                    .as_ref()
                    .is_some_and(|bound| bound.same_allocation(backing))
                {
                    self.trace_owner_point_write(node, "write", point.get(), Some(value));
                }
            }
        }
        point
            .point
            .as_ref()
            .expect("runtime error: invalid memory address or nil pointer dereference")
            .set(value);
        Ok(())
    }
    #[inline]
    pub(super) fn restore_owner_node_point(
        &mut self,
        node: NodeId,
        snapshot: &OwnerNodePointSnapshot,
    ) -> Result<(), OwnerTopologyError> {
        self.validate_owner_point(&snapshot.header)?;
        if let Some(value) = snapshot.value {
            snapshot.header.point.as_ref().unwrap().set(value);
        }
        self.require_topology_node(node)?;
        self.trial_geometry_writes.record_node(node);
        // Equality here compares allocations and distinguishes an unbound slot
        // from a bound nil. Restore the saved value even if the binding survived.
        if self.shared_topology.points.get(&node) != Some(&snapshot.header.point) {
            self.shared_topology
                .points
                .insert(node, snapshot.header.point.clone());
        }
        self.nodes.edit_position(node, |record| record.position = None);
        Ok(())
    }
    #[cfg(any(test, feature = "diagnostic-traces"))]
    pub(super) fn owner_bound_point_address(&self, node: NodeId) -> Option<Option<usize>> {
        self.shared_topology
            .points
            .get(&node)
            .map(|p| p.as_ref().map(SharedOwnerPoint::point_address))
    }
    /// The bound TopLeft allocation's alias-class key, or `None` for an
    /// unbound slot or a bound nil point. Only compared for equality.
    /// Whether any node of this graph has a bound TopLeft point.
    pub(super) fn has_bound_points(&self) -> bool {
        !self.shared_topology.points.is_empty()
    }

    /// Snapshot explicit TopLeft bindings, including bound nils, in NodeId order.
    pub(super) fn bound_point_snapshots(
        &self,
    ) -> impl Iterator<Item = (NodeId, OwnerNodePointSnapshot)> + '_ {
        self.shared_topology
            .points
            .iter()
            .take_while(|(node, _)| (node.0 as usize) < self.nodes.len())
            .map(|(node, point)| {
                let header = self.wrap_owner_point(point.clone());
                let value = header.get();
                (node, OwnerNodePointSnapshot { header, value })
            })
    }

    pub(super) fn owner_bound_point_allocation(&self, node: NodeId) -> Option<usize> {
        self.shared_topology
            .points
            .get(&node)
            .and_then(|p| p.as_ref().map(SharedOwnerPoint::allocation_key))
    }
    pub(super) fn owner_bound_point_value(&self, node: NodeId) -> Option<Option<Point>> {
        self.shared_topology
            .points
            .get(&node)
            .map(|p| p.as_ref().map(SharedOwnerPoint::get))
    }
    pub(super) fn replace_bound_point_value(&mut self, node: NodeId, value: Option<Point>) -> bool {
        if let Some(point) = self.shared_topology.points.get_mut(&node) {
            *point = value.map(SharedOwnerPoint::new);
            true
        } else {
            false
        }
    }
    #[cfg(feature = "diagnostic-traces")]
    #[track_caller]
    fn trace_owner_point_write(
        &self,
        node: NodeId,
        operation: &str,
        previous: Option<Point>,
        next: Option<Point>,
    ) {
        if crate::internal::trace_env_value("D2RS_TRACE_OWNER_POINT_MUTATION").is_some_and(|ids| {
            ids.split(',')
                .any(|id| id.parse::<i64>().ok() == Some(self.nodes[node.0 as usize].tala_id))
        }) {
            eprintln!(
                "OWNER_POINT_MUTATION operation={} caller={} canonical={} tala={} previous={:?} next={:?}",
                operation,
                std::panic::Location::caller(),
                node.0,
                self.nodes[node.0 as usize].tala_id,
                previous,
                next
            );
        }
    }
    #[track_caller]
    #[inline]
    pub(super) fn translate_owner_point(&mut self, node: NodeId, dx: f64, dy: f64) {
        #[cfg(feature = "diagnostic-traces")]
        self.trace_owner_point_write(
            node,
            "translate",
            self.position(node),
            self.position(node).map(|point| Point {
                x: point.x + dx,
                y: point.y + dy,
            }),
        );
        self.trial_geometry_writes.record_node(node);
        let (inline, origin) = self.nodes.point_and_origin_mut(node);
        if let Some(point) = self.shared_topology.points.get(&node) {
            let point = point
                .as_ref()
                .expect("runtime error: invalid memory address or nil pointer dereference");
            *origin = point.translate(dx, dy);
        } else {
            let point = inline
                .expect("runtime error: invalid memory address or nil pointer dereference");
            point.x += dx;
            point.y += dy;
            *origin = *point;
        }
    }
}
