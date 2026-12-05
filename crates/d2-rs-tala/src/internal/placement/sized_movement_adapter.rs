// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Uncharged numerical publication after authoritative candidate movement.
use super::{ArenaGraph, NodeId, OwnerScoreSession};

/// The edge scorer's ordinary endpoint boxes, route probes, Nears, herd and
/// common-uncle geometry already come from its OwnerScoreFrame. Container
/// alignment positions come from that frame as well. Table row ordering still
/// reads workspace neighbors, so column edges retain the eager bridge.
/// Flow continuity reads canonical endpoint rays through the score frame.
/// Aggregate scopes retain their projected-frame bookkeeping.
pub(super) fn owner_edge_score_without_publication(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    node: NodeId,
) -> bool {
    owner_edge_score_with_inert_external(workspace, session, node, false)
}

/// Nil external projections have no translation to replay. Mutation-capable
/// contexts retain the original admission rule when deferring publication.
pub(in crate::internal) fn owner_edge_score_with_inert_external(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    node: NodeId,
    allow_inert_nil: bool,
) -> bool {
    owner_edge_score_can_read_positions(workspace, node)
        && workspace_positions_present(workspace)
        // Skipping intermediate publications must not change rounding of an
        // implicit descendant's accumulated translations.
        && complete_position_projection(workspace, session, allow_inert_nil)
}

fn owner_edge_score_can_read_positions(workspace: &ArenaGraph, node: NodeId) -> bool {
    let record = &workspace.nodes[node.0 as usize];
    !record.scoring_is_aggregate_vessel
        && workspace.clusters.is_empty()
        && workspace.sequences.is_empty()
        && workspace
            .active_edge_ids(node)
            .iter()
            .all(|edge| !workspace.edge_records[edge.0 as usize].is_between_table_columns())
}

pub(super) fn mirror(workspace: &mut ArenaGraph, session: &OwnerScoreSession<'_>) {
    // An ordinary scope is a complete numerical projection: every box that
    // movement can touch is overwritten from its canonical owner below. There
    // is no aggregate frame or external child whose relative translation must
    // be reconstructed. Go candidate_movement.go moves these owners once;
    // replaying that movement through the projected Containers hierarchy does
    // no useful work. Keep the legacy bridge for scopes with implicit geometry.
    if complete_position_projection(workspace, session, true) {
        publish_complete_positions(workspace, session);
        return;
    }
    mirror_with_descendants(workspace, session);
}

pub(super) fn publish_complete_positions(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
) {
    publish_positions::<false>(workspace, session);
    publish_external_positions(workspace, session);
}

/// Check whether a complete publication into an untouched workspace
/// changes any of its original position bits.
pub(super) fn complete_positions_match(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
) -> bool {
    let owner = session.owner();
    session
        .current_mapping()
        .nodes()
        .iter()
        .enumerate()
        .all(|(index, &canonical)| {
            position_bits(workspace.position(NodeId(index as u32)))
                == position_bits(owner.position(canonical))
        })
        && workspace
            .transaction_external_containers
            .iter()
            .chain(
                workspace
                    .transaction_external_container_children
                    .values()
                    .flatten(),
            )
            .chain(
                workspace
                    .transaction_external_aggregate_children
                    .values()
                    .flatten(),
            )
            .all(|node| {
                node.owner_geometry_source.is_none_or(|canonical| {
                    position_bits(node.position) == position_bits(owner.position(canonical))
                })
            })
}

/// `mirror` for the publications of one candidate loop. With `complete`,
/// the loop's context cannot mutate the graph, so between publications only
/// the owner positions of moved nodes change, by translation. A complete
/// projection stays complete, and a mapped owner with a nil position
/// prevents completeness for the whole loop. An external carrier can
/// become inert after a descendant replay clears its position.
pub(super) fn mirror_known(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    known: Option<&mut KnownMirror>,
) {
    let Some(known) = known else {
        mirror(workspace, session);
        return;
    };
    if known.status != PositionProjectionStatus::Incomplete
        && (super::quiet::verify()
            || crate::internal::trace_env_enabled("D2RS_VERIFY_POSITION_COUNT")
            || crate::internal::trace_env_enabled("D2RS_VERIFY_UX_PERF")
            || crate::internal::trace_env_enabled("D2RS_VERIFY_SIZED_UNDO_LOG"))
    {
        assert_eq!(
            known.status == PositionProjectionStatus::Complete,
            complete_position_projection(workspace, session, true),
            "mirror: position projection completeness changed within a candidate loop"
        );
    }
    if known.status == PositionProjectionStatus::Incomplete {
        known.status = position_projection_status(workspace, session, true);
    }
    if known.status == PositionProjectionStatus::Complete {
        let KnownMirror {
            captured,
            projection,
            log,
            ..
        } = known;
        let mut log = log.as_mut();
        if let Some(projection) = projection {
            publish_moved_positions(workspace, session, &projection.local, &mut log);
            if crate::internal::trace_env_enabled("D2RS_VERIFY_UX_PERF") {
                verify_positions_published(workspace, session);
            }
            publish_moved_external_positions(workspace, session, &projection.external, &mut log);
            if crate::internal::trace_env_enabled("D2RS_VERIFY_PERF_ARROW")
                || crate::internal::trace_env_enabled("D2RS_VERIFY_UX_PERF")
            {
                verify_external_positions_published(workspace, session);
            }
        } else {
            *projection = Some(publish_positions_and_collect_moves(
                workspace, session, captured, &mut log,
            ));
        }
        return;
    }
    // The undo log covers complete publications only; the descendant replay
    // writes through move_active_node_abs_with_children.
    known.log_broken |= known.log.is_some();
    #[cfg(feature = "diagnostic-traces")]
    crate::internal::call_counts::count!(SizedMirrorDescendants);
    mirror_with_descendants(workspace, session);
}

type PositionBits = Option<(u64, u64)>;

fn position_bits(point: Option<crate::Point>) -> PositionBits {
    point.map(|point| (point.x.to_bits(), point.y.to_bits()))
}

/// A workspace box position that a complete publication writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum LogSlot {
    Local(u32),
    External(ExternalSlot),
}

/// Positions published by consecutive owner-direct searches in a sized pass.
/// Once both graphs agree, the captured movement set is also the set of
/// canonical points whose projections can change (candidate_movement.go).
#[derive(Default)]
pub(super) struct PublishedPositions {
    current: bool,
}

impl PublishedPositions {
    pub(super) fn invalidate(&mut self) {
        self.current = false;
    }

    // The early return keeps the diagnostic-traces check on the true path.
    #[allow(clippy::needless_bool)]
    pub(super) fn members_are_current(
        &self,
        workspace: &ArenaGraph,
        session: &OwnerScoreSession<'_>,
    ) -> bool {
        if !self.current || workspace.has_bound_points() || session.owner().has_bound_points() {
            return false;
        }
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE") {
            crate::internal::call_counts::count!(SizedDirtyMemberSyncVerified);
            verify_positions_published(workspace, session);
        }
        true
    }

    pub(super) fn allows_owner_score(
        &self,
        workspace: &ArenaGraph,
        session: &OwnerScoreSession<'_>,
        node: NodeId,
        allow_inert_nil: bool,
    ) -> bool {
        if self.current && allow_inert_nil {
            let allowed = owner_edge_score_can_read_positions(workspace, node);
            #[cfg(feature = "diagnostic-traces")]
            if crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE") {
                crate::internal::call_counts::count!(SizedDirtyProjectionAdmissionVerified);
                verify_positions_published(workspace, session);
                verify_external_positions_published(workspace, session);
                assert_eq!(
                    allowed,
                    owner_edge_score_with_inert_external(workspace, session, node, true),
                    "maintained sized position projection admission"
                );
            }
            allowed
        } else {
            owner_edge_score_with_inert_external(workspace, session, node, allow_inert_nil)
        }
    }

    /// The caller has checked that all captured owner points are back on
    /// their starting bits. Check whether the workspace publication is exact.
    pub(super) fn matches(&self, workspace: &ArenaGraph, session: &OwnerScoreSession<'_>) -> bool {
        if self.current {
            #[cfg(feature = "diagnostic-traces")]
            if crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE") {
                crate::internal::call_counts::count!(SizedDirtyProjectionExactnessVerified);
                assert!(complete_positions_match(workspace, session));
            }
            true
        } else {
            complete_positions_match(workspace, session)
        }
    }

    /// The owner capture bounds the writes between two complete publications.
    /// If every captured point is exact and the workspace was current, the
    /// previous publication already holds all of the final positions.
    pub(super) fn publish(
        &mut self,
        workspace: &mut ArenaGraph,
        session: &OwnerScoreSession<'_>,
        exact: bool,
        mut moved: impl Iterator<Item = NodeId>,
    ) {
        if self.current && exact {
            #[cfg(feature = "diagnostic-traces")]
            if crate::internal::trace_env_enabled("D2RS_VERIFY_FLAT_STATE") {
                crate::internal::call_counts::count!(SizedDirtyPublicationVerified);
                verify_positions_published(workspace, session);
                verify_external_positions_published(workspace, session);
            }
        } else if self.current {
            self.current = moved.all(|source| session.owner().position(source).is_none_or(finite));
            publish_complete_positions(workspace, session);
        } else if !workspace.has_bound_points() && !session.owner().has_bound_points() {
            // Numeric equality in member synchronization treats a NaN as a
            // move. Keep non-finite coordinates on the original path.
            self.current = publish_positions::<true>(workspace, session);
            publish_external_positions(workspace, session);
        } else {
            publish_complete_positions(workspace, session);
        }
    }
}

fn finite(point: crate::Point) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

/// The undo log of one candidate loop's workspace position writes: an
/// (slot, previous bits) entry for every write that changed a slot's bits.
/// A slot's first entry holds its bits from before the loop, so the loop
/// left every workspace position on its starting bits exactly when each
/// logged slot is back on its first entry's bits. This replaces taking an
/// image of every workspace position before the loop and comparing it with
/// every position after it (Go positionsExact compares only the moved nodes).
#[derive(Default)]
pub(super) struct PositionUndoLog {
    entries: Vec<(LogSlot, PositionBits)>,
}

impl PositionUndoLog {
    #[inline]
    fn record(&mut self, slot: LogSlot, previous: PositionBits, next: PositionBits) {
        if previous != next {
            self.entries.push((slot, previous));
        }
    }

    /// Whether every workspace position is back on its bits from before the
    /// loop.
    pub(super) fn restored(&mut self, workspace: &ArenaGraph) -> bool {
        if self.entries.is_empty() {
            return true;
        }
        // A stable sort keeps each slot's first entry first in its run.
        self.entries.sort_by_key(|&(slot, _)| slot);
        self.entries.dedup_by_key(|&mut (slot, _)| slot);
        self.entries
            .iter()
            .all(|&(slot, start)| slot_bits(workspace, slot) == start)
    }
}

fn slot_bits(workspace: &ArenaGraph, slot: LogSlot) -> PositionBits {
    match slot {
        LogSlot::Local(index) => position_bits(workspace.position(NodeId(index))),
        LogSlot::External(slot) => position_bits(external_node(workspace, slot).position),
    }
}

fn external_node(workspace: &ArenaGraph, slot: ExternalSlot) -> &crate::internal::ArenaNode {
    match slot {
        ExternalSlot::Container(index) => &workspace.transaction_external_containers[index],
        ExternalSlot::ContainerChild(key, index) => {
            &workspace.transaction_external_container_children[&key][index]
        }
        ExternalSlot::AggregateChild(key, index) => {
            &workspace.transaction_external_aggregate_children[&key][index]
        }
    }
}

/// The candidate loop's `mirror_known` state. `captured` is the loop's
/// movement set (candidate_movement.go snapshotNodePositions): the only
/// owner nodes whose TopLeft the loop translates. Once one complete
/// publication has refreshed every external projection, a later one only
/// rereads the projections whose owner point that movement can change.
pub(super) struct KnownMirror {
    status: PositionProjectionStatus,
    captured: Vec<NodeId>,
    projection: Option<MovedProjection>,
    // The loop's undo log, when the caller tracks exactness by it.
    log: Option<PositionUndoLog>,
    // A publication the log does not cover ran.
    log_broken: bool,
}

impl KnownMirror {
    pub(super) fn new(captured: impl IntoIterator<Item = NodeId>) -> Self {
        Self {
            status: PositionProjectionStatus::Incomplete,
            captured: captured.into_iter().collect(),
            projection: None,
            log: None,
            log_broken: false,
        }
    }

    /// Records this loop's workspace position writes in an undo log; the
    /// caller seeds completeness first, so that every publication is a
    /// complete one the log covers.
    pub(super) fn track_writes(&mut self) {
        self.log = Some(PositionUndoLog::default());
    }

    /// With `track_writes`: Some(whether every workspace position is back on
    /// its starting bits), or None when a publication the log does not cover
    /// ran.
    pub(super) fn writes_restored(&mut self, workspace: &ArenaGraph) -> Option<bool> {
        if self.log_broken {
            return None;
        }
        self.log.as_mut().map(|log| log.restored(workspace))
    }

    /// Stops tracking; later publications are not logged.
    pub(super) fn stop_tracking(&mut self) {
        self.log = None;
        self.log_broken = false;
    }

    /// The caller has just found the projection complete (the admission of
    /// `owner_edge_score_with_inert_external`) in the state this loop starts
    /// from; only translations of `captured` follow, so it stays complete.
    pub(super) fn seed_complete(&mut self) {
        self.status = PositionProjectionStatus::Complete;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum ExternalSlot {
    Container(usize),
    ContainerChild(i64, usize),
    AggregateChild(i64, usize),
}

struct MovedProjection {
    local: Vec<NodeId>,
    external: Vec<ExternalSlot>,
}

fn publish_positions_and_collect_moves(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    captured: &[NodeId],
    log: &mut Option<&mut PositionUndoLog>,
) -> MovedProjection {
    let owner = session.owner();
    let mut captured_cells = Vec::new();
    if owner.has_bound_points() {
        captured_cells.extend(
            captured
                .iter()
                .filter_map(|&node| owner.owner_bound_point_allocation(node)),
        );
    }
    // The local and external publications read the same owner point bindings.
    // Still publish every box once, since the workspace may start stale.
    let moves = |node| {
        captured.contains(&node)
            || (!captured_cells.is_empty()
                && owner
                    .owner_bound_point_allocation(node)
                    .is_some_and(|cell| captured_cells.contains(&cell)))
    };
    let local = publish_positions_collecting(workspace, session, moves, log);
    let external = publish_external_positions_collecting(workspace, session, moves, log);
    #[cfg(feature = "diagnostic-traces")]
    if crate::internal::trace_env_enabled("D2RS_VERIFY_SIZED_UNDO_LOG") {
        assert_eq!(local, moved_local_nodes(session, captured), "moved locals");
        assert_eq!(
            external,
            moved_external_slots(workspace, session, captured),
            "moved external slots"
        );
    }
    MovedProjection { local, external }
}

/// External projections whose `owner_geometry_source` position a translation
/// of `captured` changes: a captured node itself (bound or not), or a node
/// bound to the same TopLeft allocation as a captured node.
#[cfg(feature = "diagnostic-traces")]
fn moved_external_slots(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    captured: &[NodeId],
) -> Vec<ExternalSlot> {
    let owner = session.owner();
    let captured_cells = captured
        .iter()
        .filter_map(|&node| owner.owner_bound_point_allocation(node))
        .collect::<Vec<_>>();
    let moves = |node: &crate::internal::ArenaNode| {
        node.owner_geometry_source.is_some_and(|source| {
            captured.contains(&source)
                || owner
                    .owner_bound_point_allocation(source)
                    .is_some_and(|cell| captured_cells.contains(&cell))
        })
    };
    let mut slots = Vec::new();
    for (index, node) in workspace.transaction_external_containers.iter().enumerate() {
        if moves(node) {
            slots.push(ExternalSlot::Container(index));
        }
    }
    for (&key, children) in &workspace.transaction_external_container_children {
        for (index, node) in children.iter().enumerate() {
            if moves(node) {
                slots.push(ExternalSlot::ContainerChild(key, index));
            }
        }
    }
    for (&key, children) in &workspace.transaction_external_aggregate_children {
        for (index, node) in children.iter().enumerate() {
            if moves(node) {
                slots.push(ExternalSlot::AggregateChild(key, index));
            }
        }
    }
    slots
}

fn publish_moved_external_positions(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    slots: &[ExternalSlot],
    log: &mut Option<&mut PositionUndoLog>,
) {
    for &slot in slots {
        let node = match slot {
            ExternalSlot::Container(index) => &mut workspace.transaction_external_containers[index],
            ExternalSlot::ContainerChild(key, index) => &mut workspace
                .transaction_external_container_children
                .get_mut(&key)
                .expect("candidate loop keeps external container keys")[index],
            ExternalSlot::AggregateChild(key, index) => &mut workspace
                .transaction_external_aggregate_children
                .get_mut(&key)
                .expect("candidate loop keeps external aggregate keys")[index],
        };
        refresh_external_position_logged(node, session, LogSlot::External(slot), log);
    }
}

/// D2RS_VERIFY_PERF_ARROW: after an incremental publication, the complete
/// walk would change no external projection.
fn verify_external_positions_published(workspace: &ArenaGraph, session: &OwnerScoreSession<'_>) {
    for node in workspace
        .transaction_external_containers
        .iter()
        .chain(
            workspace
                .transaction_external_container_children
                .values()
                .flatten(),
        )
        .chain(
            workspace
                .transaction_external_aggregate_children
                .values()
                .flatten(),
        )
    {
        let mut refreshed = node.clone();
        refresh_external_position(&mut refreshed, session);
        let bits = |point: Option<crate::Point>| point.map(|p| (p.x.to_bits(), p.y.to_bits()));
        assert!(
            bits(refreshed.position) == bits(node.position)
                && bits(Some(refreshed.rect.origin)) == bits(Some(node.rect.origin)),
            "perf-arrow: incremental external publication missed TALA {}",
            node.tala_id
        );
    }
}

pub(super) fn complete_position_projection(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    allow_inert_nil: bool,
) -> bool {
    position_projection_status(workspace, session, allow_inert_nil)
        == PositionProjectionStatus::Complete
}

#[derive(Debug, PartialEq, Eq)]
enum PositionProjectionStatus {
    Complete,
    MissingOwnerPosition,
    Incomplete,
}

fn position_projection_status(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    allow_inert_nil: bool,
) -> PositionProjectionStatus {
    let owner = session.owner();
    // TopLeft is inline unless the arena has point bindings. In the common
    // inline case, avoid probing the binding slots for every projected node.
    let has_bindings = owner.has_bound_points();
    let owner_positioned = |node: NodeId| {
        if has_bindings {
            owner.position(node).is_some()
        } else {
            owner.nodes[node.0 as usize].position.is_some()
        }
    };
    let status = position_projection_status_with(
        workspace,
        session,
        allow_inert_nil,
        owner_positioned,
        |mapped| {
            if owner.unpositioned_node_count() == 0 {
                #[cfg(feature = "diagnostic-traces")]
                crate::internal::call_counts::count!(PositionCountFast);
                true
            } else {
                #[cfg(feature = "diagnostic-traces")]
                crate::internal::call_counts::count!(PositionCountSubsetScan);
                mapped.iter().copied().all(owner_positioned)
            }
        },
    );
    #[cfg(feature = "diagnostic-traces")]
    if crate::internal::trace_env_enabled("D2RS_VERIFY_POSITION_COUNT") {
        assert_eq!(
            status,
            position_projection_status_with(
                workspace,
                session,
                allow_inert_nil,
                |node| owner.position(node).is_some(),
                |mapped| mapped.iter().all(|&node| owner.position(node).is_some()),
            ),
            "owner position projection differs from logical point scan"
        );
    }
    status
}

fn workspace_positions_present(workspace: &ArenaGraph) -> bool {
    let logical_scan = || {
        (0..workspace.nodes.len()).all(|index| workspace.position(NodeId(index as u32)).is_some())
    };
    let present = if workspace.has_bound_points() {
        logical_scan()
    } else {
        workspace.nodes.iter().all(|node| node.position.is_some())
    };
    #[cfg(feature = "diagnostic-traces")]
    if crate::internal::trace_env_enabled("D2RS_VERIFY_POSITION_COUNT") {
        assert_eq!(present, logical_scan(), "workspace position scan differs");
    }
    present
}

fn position_projection_status_with(
    workspace: &ArenaGraph,
    session: &OwnerScoreSession<'_>,
    allow_inert_nil: bool,
    owner_positioned: impl Fn(NodeId) -> bool,
    mapped_positioned: impl FnOnce(&[NodeId]) -> bool,
) -> PositionProjectionStatus {
    let mapped = session.current_mapping().nodes();
    if mapped.len() != workspace.nodes.len()
        || !workspace.clusters.is_empty()
        || !workspace.sequences.is_empty()
    {
        return PositionProjectionStatus::Incomplete;
    }
    let mut external = workspace
        .transaction_external_containers
        .iter()
        .chain(
            workspace
                .transaction_external_container_children
                .values()
                .flatten(),
        )
        .chain(
            workspace
                .transaction_external_aggregate_children
                .values()
                .flatten(),
        );
    // A positioned carrier with a nil owner needs descendant replay
    // before clearing it. An already-nil external carrier is inert.
    if !external.all(|node| {
        node.owner_geometry_source.is_some_and(|source| {
            owner_positioned(source) || (allow_inert_nil && node.position.is_none())
        })
    }) {
        return PositionProjectionStatus::Incomplete;
    }
    if mapped_positioned(mapped) {
        PositionProjectionStatus::Complete
    } else {
        PositionProjectionStatus::MissingOwnerPosition
    }
}

/// Workspace nodes whose canonical owner position a translation of
/// `captured` changes: a captured node itself, or one bound to the same
/// TopLeft allocation as a captured node (as moved_external_slots). Every
/// other workspace box already holds its owner's position after a complete
/// publication, and publishing writes only the written node's own slot
/// (`set_position` gives a bound point a fresh cell), so republishing them
/// would rewrite identical values.
#[cfg(feature = "diagnostic-traces")]
fn moved_local_nodes(session: &OwnerScoreSession<'_>, captured: &[NodeId]) -> Vec<NodeId> {
    let owner = session.owner();
    let captured_cells = captured
        .iter()
        .filter_map(|&node| owner.owner_bound_point_allocation(node))
        .collect::<Vec<_>>();
    session
        .current_mapping()
        .nodes()
        .iter()
        .enumerate()
        .filter(|&(_, &canonical)| {
            captured.contains(&canonical)
                || owner
                    .owner_bound_point_allocation(canonical)
                    .is_some_and(|cell| captured_cells.contains(&cell))
        })
        .map(|(index, _)| NodeId(index as u32))
        .collect()
}

/// `publish_positions` restricted to `locals`, in the same order.
fn publish_moved_positions(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    locals: &[NodeId],
    log: &mut Option<&mut PositionUndoLog>,
) {
    let mapping = session.current_mapping().nodes();
    for &local in locals {
        publish_local(
            workspace,
            local,
            session.owner().position(mapping[local.0 as usize]),
            log,
        );
    }
}

#[inline]
fn publish_local(
    workspace: &mut ArenaGraph,
    local: NodeId,
    point: Option<crate::Point>,
    log: &mut Option<&mut PositionUndoLog>,
) {
    if let Some(log) = log {
        log.record(
            LogSlot::Local(local.0),
            position_bits(workspace.position(local)),
            position_bits(point),
        );
    }
    match point {
        Some(point) => workspace.set_position(local, point),
        None => workspace.clear_position(local),
    }
}

/// `publish_positions` followed by `moved_local_nodes`, in one walk: the
/// moved test reads only the owner, which publishing does not write.
fn publish_positions_collecting(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    moves: impl Fn(NodeId) -> bool,
    log: &mut Option<&mut PositionUndoLog>,
) -> Vec<NodeId> {
    let owner = session.owner();
    let mut moved = Vec::new();
    for (index, &canonical) in session.current_mapping().nodes().iter().enumerate() {
        let local = NodeId(index as u32);
        #[cfg(feature = "diagnostic-traces")]
        let previous = position_bits(workspace.position(local));
        publish_local(workspace, local, owner.position(canonical), log);
        if moves(canonical) {
            moved.push(local);
        } else {
            #[cfg(feature = "diagnostic-traces")]
            if previous != position_bits(workspace.position(local)) {
                crate::internal::call_counts::count!(SizedFirstPublishStale);
            }
        }
    }
    moved
}

/// D2RS_VERIFY_UX_PERF: after an incremental publication, the complete
/// walk would change no workspace position.
fn verify_positions_published(workspace: &ArenaGraph, session: &OwnerScoreSession<'_>) {
    let bits = |point: Option<crate::Point>| point.map(|p| (p.x.to_bits(), p.y.to_bits()));
    for (index, &canonical) in session.current_mapping().nodes().iter().enumerate() {
        let local = NodeId(index as u32);
        let expected = session.owner().position(canonical);
        let record = &workspace.nodes[index];
        assert_eq!(
            bits(workspace.position(local)),
            bits(expected),
            "ux: incremental publication missed workspace node {}",
            record.tala_id
        );
        if let Some(point) = expected {
            assert_eq!(bits(Some(record.rect.origin)), bits(Some(point)));
            assert!(record.unpositioned_scope_translation.is_none());
        }
    }
}

fn publish_positions<const CHECK_FINITE: bool>(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
) -> bool {
    let mut all_finite = true;
    for (index, &canonical) in session.current_mapping().nodes().iter().enumerate() {
        let local = NodeId(index as u32);
        match session.owner().position(canonical) {
            Some(point) => {
                if CHECK_FINITE {
                    all_finite &= finite(point);
                }
                workspace.set_position(local, point);
            }
            None => {
                all_finite = false;
                workspace.clear_position(local);
            }
        }
    }
    all_finite
}

fn mirror_with_descendants(workspace: &mut ArenaGraph, session: &OwnerScoreSession<'_>) {
    let owner = session.owner();
    let mapping = session.current_mapping().nodes();
    // Preserve the adapter's aggregate frame bookkeeping, then overwrite each
    // explicit point from its actual owner. No adapter walk writes the owner.
    for local in workspace.graph_node_order() {
        let canonical = mapping[local.0 as usize];
        if let Some(point) = owner.position(canonical) {
            workspace.move_active_node_abs_with_children(local, point);
        }
    }
    publish_positions::<false>(workspace, session);
    for local in workspace.graph_node_order() {
        let canonical = mapping[local.0 as usize];
        if let Some(point) = owner.position(canonical) {
            if let Some(index) = workspace.active_cluster_index(local) {
                if workspace.clusters[index].members.first() == Some(&local) {
                    workspace
                        .pending_cluster_vessel_positions
                        .insert(index, point);
                }
            }
            if let Some(index) = workspace.nodes[local.0 as usize].sequence {
                if workspace.sequences[index].members.first() == Some(&local) {
                    workspace
                        .serialized_vessel_positions_by_tala
                        .insert(workspace.sequences[index].vessel_tala_id, point);
                }
            }
        }
    }
    publish_external_positions(workspace, session);
}

fn refresh_external_position(
    node: &mut crate::internal::ArenaNode,
    session: &OwnerScoreSession<'_>,
) {
    if let Some(source) = node.owner_geometry_source {
        match session.owner().position(source) {
            Some(point) => {
                node.position = Some(point);
                node.rect.origin = point;
            }
            None => node.position = None,
        }
    }
}

fn publish_external_positions(workspace: &mut ArenaGraph, session: &OwnerScoreSession<'_>) {
    for node in &mut workspace.transaction_external_containers {
        refresh_external_position(node, session);
    }
    for children in workspace
        .transaction_external_container_children
        .values_mut()
    {
        for node in children {
            refresh_external_position(node, session);
        }
    }
    for children in workspace
        .transaction_external_aggregate_children
        .values_mut()
    {
        for node in children {
            refresh_external_position(node, session);
        }
    }
}

fn refresh_external_position_logged(
    node: &mut crate::internal::ArenaNode,
    session: &OwnerScoreSession<'_>,
    slot: LogSlot,
    log: &mut Option<&mut PositionUndoLog>,
) {
    let previous = position_bits(node.position);
    refresh_external_position(node, session);
    if let Some(log) = log {
        log.record(slot, previous, position_bits(node.position));
    }
}

/// `publish_external_positions` followed by `moved_external_slots`, in one
/// walk: the moved test reads the projection's owner source and the owner,
/// which publishing does not write.
fn publish_external_positions_collecting(
    workspace: &mut ArenaGraph,
    session: &OwnerScoreSession<'_>,
    moves: impl Fn(NodeId) -> bool,
    log: &mut Option<&mut PositionUndoLog>,
) -> Vec<ExternalSlot> {
    let mut slots = Vec::new();
    for (index, node) in workspace
        .transaction_external_containers
        .iter_mut()
        .enumerate()
    {
        let slot = ExternalSlot::Container(index);
        #[cfg(feature = "diagnostic-traces")]
        let previous = position_bits(node.position);
        refresh_external_position_logged(node, session, LogSlot::External(slot), log);
        if node.owner_geometry_source.is_some_and(&moves) {
            slots.push(slot);
        } else {
            #[cfg(feature = "diagnostic-traces")]
            if previous != position_bits(node.position) {
                crate::internal::call_counts::count!(SizedFirstPublishStale);
            }
        }
    }
    for (&key, children) in &mut workspace.transaction_external_container_children {
        for (index, node) in children.iter_mut().enumerate() {
            let slot = ExternalSlot::ContainerChild(key, index);
            #[cfg(feature = "diagnostic-traces")]
            let previous = position_bits(node.position);
            refresh_external_position_logged(node, session, LogSlot::External(slot), log);
            if node.owner_geometry_source.is_some_and(&moves) {
                slots.push(slot);
            } else {
                #[cfg(feature = "diagnostic-traces")]
                if previous != position_bits(node.position) {
                    crate::internal::call_counts::count!(SizedFirstPublishStale);
                }
            }
        }
    }
    for (&key, children) in &mut workspace.transaction_external_aggregate_children {
        for (index, node) in children.iter_mut().enumerate() {
            let slot = ExternalSlot::AggregateChild(key, index);
            #[cfg(feature = "diagnostic-traces")]
            let previous = position_bits(node.position);
            refresh_external_position_logged(node, session, LogSlot::External(slot), log);
            if node.owner_geometry_source.is_some_and(&moves) {
                slots.push(slot);
            } else {
                #[cfg(feature = "diagnostic-traces")]
                if previous != position_bits(node.position) {
                    crate::internal::call_counts::count!(SizedFirstPublishStale);
                }
            }
        }
    }
    slots
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internal::{CanonicalScoreMapping, OwnerGraphId};
    use crate::{Graph, Node, Point, Size};

    #[test]
    fn ordinary_edge_score_uses_owner_with_stale_carrier_boxes() {
        use crate::internal::scoring::SizedEdgeLengthScorer;
        use crate::internal::scoring_context::ScoreContext;
        let mut input = Graph::default();
        for index in 0..5 {
            input.add_node(Node::new(
                format!("n{index}"),
                Size {
                    width: 30.,
                    height: 20.,
                },
            ));
        }
        for (from, to) in [(0, 1), (0, 2), (1, 3), (2, 4)] {
            input.add_edge(crate::Edge {
                source: NodeId(from),
                target: NodeId(to),
            });
        }
        let mut owner = ArenaGraph::from_input(&input);
        let mut workspace = ArenaGraph::from_input(&input);
        owner.cell_size = 99.;
        workspace.cell_size = 99.;
        owner
            .set_owner_graph_cell_size(OwnerGraphId(0), 99.)
            .unwrap();
        for (index, point) in [
            Point { x: 0., y: 0. },
            Point { x: 0., y: 0. },
            Point { x: 0., y: 150. },
            Point { x: 240., y: 0. },
            Point { x: 0., y: 300. },
        ]
        .into_iter()
        .enumerate()
        {
            owner.set_position(NodeId(index as u32), point);
            workspace.set_position(NodeId(index as u32), point);
        }
        // Ordinary containers exercise the carrier alignment term as well as
        // endpoint distance and routing. Their size and topology stay fixed.
        for index in 0..2 {
            owner.nodes[index].is_container = true;
            workspace.nodes[index].is_container = true;
            workspace.nodes[index].scoring_is_container = true;
        }
        let mapping = CanonicalScoreMapping::new(
            owner.topology_arena_id().unwrap(),
            (0..5).map(NodeId).collect(),
            (0..4).map(crate::EdgeId).collect(),
        );
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        assert!(owner_edge_score_without_publication(
            &workspace,
            &session,
            NodeId(0)
        ));
        let mut scorer = SizedEdgeLengthScorer::new(NodeId(0), true);
        scorer.use_owner_carrier_positions();
        scorer.use_stable_owner_topology();
        let mut scores = Vec::new();
        // Reuse the same lazy scorer across owner moves, including a return
        // to the starting point. No publication is needed to refresh it.
        for point in [
            Point { x: 60., y: 90. },
            Point {
                x: -99.25,
                y: 300.5,
            },
            Point { x: 0., y: 0. },
        ] {
            session.owner_mut().set_position(NodeId(0), point);
            // Retained route filters classify topology only. Move a potential
            // obstruction too, so its live bounds and segments must refresh.
            session.owner_mut().set_position(
                NodeId(3),
                Point {
                    x: point.x * 0.5,
                    y: point.y * 0.5,
                },
            );
            let mut eager = workspace.clone();
            mirror(&mut eager, &session);
            let actual = session
                .with_frame(|frame| {
                    scorer.score_owner_routes(
                        &workspace,
                        None,
                        frame.owner(),
                        NodeId(0),
                        Some(frame),
                        ScoreContext::none(),
                    )
                })
                .unwrap()
                .unwrap();
            let expected = session
                .with_frame(|frame| {
                    SizedEdgeLengthScorer::new(NodeId(0), true).score_owner_routes(
                        &eager,
                        None,
                        frame.owner(),
                        NodeId(0),
                        Some(frame),
                        ScoreContext::none(),
                    )
                })
                .unwrap()
                .unwrap();
            assert_eq!(actual.to_bits(), expected.to_bits());
            scores.push(actual.to_bits());
            assert_eq!(workspace.position(NodeId(0)), Some(Point { x: 0., y: 0. }));
        }
        assert_ne!(scores[0], scores[1], "owner movement must affect the score");
        workspace.nodes[0].is_container = false;
        workspace.nodes[0].scoring_is_container = false;
        assert!(owner_edge_score_without_publication(
            &workspace,
            &session,
            NodeId(0)
        ));
        workspace.nodes[0].is_container = true;
        workspace.nodes[0].scoring_is_container = true;
        workspace.nodes[0].scoring_is_aggregate_vessel = true;
        assert!(!owner_edge_score_without_publication(
            &workspace,
            &session,
            NodeId(0)
        ));
        workspace.nodes[0].scoring_is_aggregate_vessel = false;
        workspace.edge_records[0].source_table_column = Some(0);
        workspace.edge_records[0].target_table_column = Some(1);
        assert!(!owner_edge_score_without_publication(
            &workspace,
            &session,
            NodeId(0)
        ));
        workspace.edge_records[0].source_table_column = None;
        workspace.edge_records[0].target_table_column = None;
        session.owner_mut().clear_position(NodeId(4));
        assert!(!owner_edge_score_without_publication(
            &workspace,
            &session,
            NodeId(0)
        ));
    }

    #[test]
    fn active_flow_uses_live_remapped_owners_across_reused_scores() {
        use crate::internal::scoring::SizedEdgeLengthScorer;
        use crate::internal::scoring_context::ScoreContext;
        let nodes = || {
            (0..4)
                .map(|index| {
                    Node::new(
                        format!("n{index}"),
                        Size {
                            width: 30.,
                            height: 20.,
                        },
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut input = Graph::default();
        for node in nodes() {
            input.add_node(node);
        }
        let pairs = [(0, 1), (1, 2), (1, 3), (2, 1)];
        for (from, to) in pairs {
            input.add_edge(crate::Edge {
                source: NodeId(from),
                target: NodeId(to),
            });
        }
        let mut owner = ArenaGraph::from_input(&input);
        let mapping_nodes = vec![NodeId(2), NodeId(0), NodeId(3), NodeId(1)];
        let inverse = [1, 3, 0, 2];
        let mut local = Graph::default();
        for &canonical in &mapping_nodes {
            local.add_node(nodes()[canonical.0 as usize].clone());
        }
        for (from, to) in pairs {
            local.add_edge(crate::Edge {
                source: NodeId(inverse[from as usize]),
                target: NodeId(inverse[to as usize]),
            });
        }
        let mut workspace = ArenaGraph::from_input(&local);
        for edge in &mut owner.edge_records {
            edge.target_arrow = true;
        }
        for edge in &mut workspace.edge_records {
            edge.target_arrow = true;
        }
        owner.initialize_shared_topology();
        owner.cell_size = 99.;
        workspace.cell_size = 99.;
        owner.restore_routing_costs((1., 99., 2.));
        workspace.restore_routing_costs((1., 99., 2.));
        owner
            .restore_owner_graph_routing_costs(OwnerGraphId(0), (1., 99., 2.))
            .unwrap();
        owner
            .set_owner_graph_cell_size(OwnerGraphId(0), 99.)
            .unwrap();
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), mapping_nodes.clone())
            .unwrap();
        for (index, point) in [
            Point { x: 0., y: 0. },
            Point { x: 100., y: 0. },
            Point { x: 200., y: 0. },
            Point { x: 100., y: 200. },
        ]
        .into_iter()
        .enumerate()
        {
            owner.set_position(NodeId(index as u32), point);
            let mapped = inverse[index];
            workspace.set_position(NodeId(mapped), point);
        }
        let mapping = CanonicalScoreMapping::new(
            owner.topology_arena_id().unwrap(),
            mapping_nodes,
            (0..4).map(crate::EdgeId).collect(),
        );
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let receiver = NodeId(3);
        assert!(owner_edge_score_without_publication(
            &workspace, &session, receiver
        ));
        let mut scorer = SizedEdgeLengthScorer::new(receiver, true);
        scorer.use_owner_carrier_positions();
        let mut observed_stale_flow = false;
        for point in [
            Point { x: 100., y: 40. },
            Point { x: 60., y: 120. },
            Point { x: 100., y: 0. },
        ] {
            session.owner_mut().set_position(NodeId(1), point);
            let mut eager = workspace.clone();
            mirror(&mut eager, &session);
            let evaluate = |graph: &ArenaGraph, scorer: &mut SizedEdgeLengthScorer| {
                session
                    .with_frame(|frame| {
                        scorer.score_owner_routes(
                            graph,
                            None,
                            frame.owner(),
                            NodeId(1),
                            Some(frame),
                            ScoreContext::none(),
                        )
                    })
                    .unwrap()
                    .unwrap()
            };
            let actual = evaluate(&workspace, &mut scorer);
            let expected = evaluate(&eager, &mut SizedEdgeLengthScorer::new(receiver, true));
            let stale = evaluate(&workspace, &mut SizedEdgeLengthScorer::new(receiver, true));
            assert_eq!(actual.to_bits(), expected.to_bits());
            observed_stale_flow |= stale.to_bits() != expected.to_bits();
            assert_eq!(workspace.position(receiver), Some(Point { x: 100., y: 0. }));
        }
        assert!(
            observed_stale_flow,
            "the witness must distinguish live and stale flow rays"
        );
    }

    fn input() -> Graph {
        let mut input = Graph::default();
        for index in 0..4 {
            let mut node = Node::new(
                format!("n{index}"),
                Size {
                    width: 30.,
                    height: 20.,
                },
            );
            node.parent = (index > 0).then(|| NodeId(index - 1));
            input.add_node(node);
        }
        input
    }

    #[test]
    fn exact_movement_reuses_complete_publication_until_invalidated() {
        let input = input();
        let mut owner = ArenaGraph::from_input(&input);
        let mapping_nodes = vec![NodeId(3), NodeId(1), NodeId(0), NodeId(3)];
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), mapping_nodes.clone())
            .unwrap();
        for node in [NodeId(0), NodeId(1), NodeId(3)] {
            owner.set_position(node, Point { x: 30., y: 40. });
        }
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), mapping_nodes, vec![]);
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut workspace = ArenaGraph::from_input(&input);
        let mut child = workspace.nodes[0].clone();
        child.owner_geometry_source = Some(NodeId(3));
        let mut unplaced = workspace.nodes[1].clone();
        unplaced.owner_geometry_source = Some(NodeId(2));
        workspace
            .transaction_external_container_children
            .insert(1, vec![child, unplaced]);
        let mut published = PublishedPositions::default();
        published.publish(&mut workspace, &session, false, std::iter::empty());
        assert!(published.current);

        session
            .owner_mut()
            .set_position(NodeId(3), Point { x: -0., y: 70. });
        published.publish(&mut workspace, &session, false, [NodeId(3)].into_iter());
        published.publish(&mut workspace, &session, true, std::iter::empty());
        let expected = position_bits(session.owner().position(NodeId(3)));
        for local in [NodeId(0), NodeId(3)] {
            assert_eq!(position_bits(workspace.position(local)), expected);
        }
        let children = &workspace.transaction_external_container_children[&1];
        assert_eq!(position_bits(children[0].position), expected);
        assert!(children[1].position.is_none());

        workspace.transaction_external_container_children.clear();
        session
            .owner_mut()
            .set_position(NodeId(0), Point { x: 51., y: 62. });
        published.invalidate();
        assert!(!published.matches(&workspace, &session));
        published.publish(&mut workspace, &session, false, std::iter::empty());
        assert!(published.matches(&workspace, &session));
    }

    // Publication follows explicit canonical correspondence, including a nil
    // point and an owner mutation outside the candidate's own movement set.
    // Nested children must not be translated again through the projection.
    #[test]
    fn ordinary_publication_reads_live_remapped_owners_without_replaying_descendants() {
        let input = input();
        let mut owner = ArenaGraph::from_input(&input);
        let mapping_nodes = vec![NodeId(3), NodeId(1), NodeId(0), NodeId(2)];
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), mapping_nodes.clone())
            .unwrap();
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), mapping_nodes, vec![]);
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut workspace = ArenaGraph::from_input(&input);
        for index in 0..4 {
            workspace.set_position(
                NodeId(index),
                Point {
                    x: index as f64 * 11.,
                    y: -40.,
                },
            );
            session.owner_mut().set_position(
                NodeId(index),
                Point {
                    x: 70. + index as f64 * 11.,
                    y: -0.0,
                },
            );
        }
        mirror(&mut workspace, &session);
        for (local, &canonical) in session.current_mapping().nodes().iter().enumerate() {
            let expected = session.owner().position(canonical);
            assert_eq!(workspace.position(NodeId(local as u32)), expected);
            if let Some(expected) = expected {
                assert_eq!(
                    workspace.nodes[local].rect.origin.x.to_bits(),
                    expected.x.to_bits()
                );
                assert_eq!(
                    workspace.nodes[local].rect.origin.y.to_bits(),
                    expected.y.to_bits()
                );
            }
        }
        session
            .owner_mut()
            .set_position(NodeId(0), Point { x: -39.25, y: 1.5 });
        mirror(&mut workspace, &session);
        assert_eq!(
            workspace.position(NodeId(2)),
            Some(Point { x: -39.25, y: 1.5 })
        );
        // Nil is not a complete box projection: clearing a carrier preserves
        // the rect origin produced by the ancestor replay. Keep that behavior.
        session.owner_mut().clear_position(NodeId(1));
        session
            .owner_mut()
            .set_position(NodeId(3), Point { x: 400., y: 500. });
        let mut expected = workspace.clone();
        mirror_with_descendants(&mut expected, &session);
        mirror(&mut workspace, &session);
        for (actual, expected) in workspace.nodes.iter().zip(&expected.nodes) {
            assert_eq!(actual.position, expected.position);
            assert_eq!(actual.rect, expected.rect);
        }
    }

    #[test]
    fn explicit_external_child_reads_its_owner_outside_the_dense_mapping() {
        let input = input();
        let mut owner = ArenaGraph::from_input(&input);
        owner.set_position(NodeId(0), Point { x: 100., y: 200. });
        owner.set_position(NodeId(3), Point { x: -70.5, y: 82.25 });
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), vec![NodeId(0)])
            .unwrap();
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), vec![NodeId(0)], vec![]);
        let session = OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut local = Graph::default();
        local.add_node(Node::new(
            "container",
            Size {
                width: 100.,
                height: 80.,
            },
        ));
        let mut workspace = ArenaGraph::from_input(&local);
        workspace.set_position(NodeId(0), Point { x: 10., y: 20. });
        let mut child = workspace.nodes[0].clone();
        child.tala_id += 1;
        child.owner_geometry_source = Some(NodeId(3));
        child.position = Some(Point { x: 30., y: 40. });
        child.rect.origin = child.position.unwrap();
        workspace
            .transaction_external_container_children
            .insert(workspace.nodes[0].tala_id, vec![child]);
        mirror(&mut workspace, &session);
        let child = &workspace
            .transaction_external_container_children
            .values()
            .next()
            .unwrap()[0];
        assert_eq!(child.position, session.owner().position(NodeId(3)));
        assert_eq!(child.rect.origin, child.position.unwrap());
    }

    #[test]
    fn incremental_publication_follows_owner_point_aliases() {
        let input = input();
        let mut owner = ArenaGraph::from_input(&input);
        let initial = Point { x: 80., y: 40. };
        let shared = owner.allocate_owner_node_point(Some(initial));
        for id in [NodeId(0), NodeId(1), NodeId(3)] {
            owner.bind_owner_node_point(id, shared.clone()).unwrap();
        }
        let mapping_nodes = vec![NodeId(0), NodeId(1)];
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), mapping_nodes.clone())
            .unwrap();
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), mapping_nodes, vec![]);
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut local = Graph::default();
        for name in ["container", "nearby"] {
            local.add_node(Node::new(
                name,
                Size {
                    width: 100.,
                    height: 80.,
                },
            ));
        }
        let mut workspace = ArenaGraph::from_input(&local);
        let mut child = workspace.nodes[0].clone();
        child.owner_geometry_source = Some(NodeId(3));
        let key = workspace.nodes[0].tala_id;
        workspace
            .transaction_external_container_children
            .insert(key, vec![child]);

        let mut known = KnownMirror::new([NodeId(0)]);
        for next in [initial, Point { x: 120., y: -0.0 }] {
            session
                .owner_mut()
                .write_owner_point(&shared, next)
                .unwrap();
            mirror_known(&mut workspace, &session, Some(&mut known));
            let child = &workspace.transaction_external_container_children[&key][0];
            assert_eq!(
                position_bits(workspace.position(NodeId(1))),
                position_bits(Some(next))
            );
            assert_eq!(position_bits(child.position), position_bits(Some(next)));
        }
    }

    #[test]
    fn projection_admission_uses_bound_nil_over_inline_position() {
        let mut input = Graph::default();
        let node = input.add_node(Node::new(
            "node",
            Size {
                width: 10.,
                height: 8.,
            },
        ));
        let point = Point { x: 10., y: 20. };
        let mut owner = ArenaGraph::from_input(&input);
        owner.set_position(node, point);
        let mut workspace = owner.clone();
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), vec![node], vec![]);
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        assert!(complete_position_projection(&workspace, &session, true));

        let owner = session.owner_mut();
        let nil = owner.allocate_owner_node_point(None);
        owner.bind_owner_node_point(node, nil).unwrap();
        // Projection frame writes can leave an inline coordinate shadowed by
        // a nil TopLeft binding.
        owner.nodes[node.0 as usize].position = Some(point);
        assert!(!complete_position_projection(&workspace, &session, true));
        let mut known = KnownMirror::new([]);
        for _ in 0..2 {
            mirror_known(&mut workspace, &session, Some(&mut known));
            assert_eq!(known.status, PositionProjectionStatus::MissingOwnerPosition);
            assert_eq!(workspace.position(node), None);
        }

        session.owner_mut().set_position(node, point);
        assert!(complete_position_projection(&workspace, &session, true));
    }

    #[test]
    fn nil_external_projection_preserves_its_origin_while_owner_moves() {
        let mut input = Graph::default();
        input.add_node(Node::new(
            "container",
            Size {
                width: 100.,
                height: 80.,
            },
        ));
        input.add_node(Node::new(
            "child",
            Size {
                width: 10.,
                height: 8.,
            },
        ));
        let mut owner = ArenaGraph::from_input(&input);
        owner.set_position(NodeId(0), Point { x: 100., y: 200. });
        owner.clear_position(NodeId(1));
        owner
            .set_owner_view_node_mapping(OwnerGraphId(0), vec![NodeId(0)])
            .unwrap();
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), vec![NodeId(0)], vec![]);
        let mut session =
            OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut local = Graph::default();
        local.add_node(Node::new(
            "container",
            Size {
                width: 100.,
                height: 80.,
            },
        ));
        let mut workspace = ArenaGraph::from_input(&local);
        workspace.set_position(NodeId(0), Point { x: 10., y: 20. });
        let mut child = workspace.nodes[0].clone();
        child.tala_id += 1;
        child.owner_geometry_source = Some(NodeId(1));
        child.position = None;
        child.rect.origin = Point { x: -0., y: 40.25 };
        workspace
            .transaction_external_container_children
            .insert(workspace.nodes[0].tala_id, vec![child]);
        assert!(!complete_position_projection(&workspace, &session, false));
        assert!(complete_position_projection(&workspace, &session, true));
        for point in [Point { x: 100., y: 200. }, Point { x: -15.5, y: 3.25 }] {
            session.owner_mut().set_position(NodeId(0), point);
            let mut expected = workspace.clone();
            mirror_with_descendants(&mut expected, &session);
            mirror(&mut workspace, &session);
            let actual = workspace
                .transaction_external_container_children
                .values()
                .next()
                .unwrap()
                .first()
                .unwrap();
            let reference = expected
                .transaction_external_container_children
                .values()
                .next()
                .unwrap()
                .first()
                .unwrap();
            assert_eq!(actual.position, None);
            assert_eq!(actual.rect.origin.x.to_bits(), (-0.0f64).to_bits());
            assert_eq!(
                actual.rect.origin.y.to_bits(),
                reference.rect.origin.y.to_bits()
            );
            assert_eq!(workspace.position(NodeId(0)), expected.position(NodeId(0)));
        }
        // A still-positioned external carrier must replay translation before
        // clearing its point, so it cannot use the new admission rule.
        workspace
            .transaction_external_container_children
            .values_mut()
            .next()
            .unwrap()[0]
            .position = Some(Point { x: 1., y: 2. });
        assert!(!complete_position_projection(&workspace, &session, true));
        let mut expected = workspace.clone();
        session
            .owner_mut()
            .set_position(NodeId(0), Point { x: 10., y: 20. });
        mirror_with_descendants(&mut expected, &session);
        let mut known = KnownMirror::new([NodeId(0)]);
        mirror_known(&mut workspace, &session, Some(&mut known));
        assert_eq!(known.status, PositionProjectionStatus::Incomplete);
        mirror_known(&mut workspace, &session, Some(&mut known));
        assert_eq!(known.status, PositionProjectionStatus::Complete);
        let actual = &workspace
            .transaction_external_container_children
            .values()
            .next()
            .unwrap()[0];
        let reference = &expected
            .transaction_external_container_children
            .values()
            .next()
            .unwrap()[0];
        assert_eq!(actual.position, None);
        assert_eq!(actual.rect.origin, reference.rect.origin);
    }

    // An external child without a canonical source still needs the enclosing
    // frame's relative translation. It must keep the original bridge.
    #[test]
    fn incomplete_projection_keeps_external_child_translation() {
        let mut input = Graph::default();
        input.add_node(Node::new(
            "container",
            Size {
                width: 100.,
                height: 80.,
            },
        ));
        let mut owner = ArenaGraph::from_input(&input);
        owner.set_position(NodeId(0), Point { x: 100., y: 200. });
        let mapping =
            CanonicalScoreMapping::new(owner.topology_arena_id().unwrap(), vec![NodeId(0)], vec![]);
        let session = OwnerScoreSession::new(&mut owner, OwnerGraphId(0), mapping, None).unwrap();
        let mut workspace = ArenaGraph::from_input(&input);
        workspace.set_position(NodeId(0), Point { x: 10., y: 20. });
        let mut child = workspace.nodes[0].clone();
        child.tala_id += 1;
        child.position = Some(Point { x: 30., y: 40. });
        child.rect.origin = child.position.unwrap();
        child.owner_geometry_source = None;
        workspace
            .transaction_external_container_children
            .insert(workspace.nodes[0].tala_id, vec![child]);
        mirror(&mut workspace, &session);
        let child = &workspace
            .transaction_external_container_children
            .values()
            .next()
            .unwrap()[0];
        assert_eq!(child.position, Some(Point { x: 120., y: 220. }));
        assert_eq!(child.rect.origin, child.position.unwrap());
    }
}
