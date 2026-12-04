// SPDX-License-Identifier: MPL-2.0
//! layoutgraph/transaction.go::Commit validation for the live packing trial.
//! Candidate lists are actual sweep results consumed by directional validation.
use super::*;
use crate::internal::owner_groups::OwnerGroupKind;
use crate::internal::transactions::TransactionOverlapBox;
const NIL: &str = "runtime error: invalid memory address or nil pointer dereference";
type PairSet = BTreeSet<(NodeId, NodeId)>;

/// Original overlap exceptions shared by the request's geometry trials.
#[derive(Default)]
pub(in crate::internal) struct CommitOverlaps {
    pairs: PairSet,
    exact: PairSet,
    rows: std::sync::OnceLock<OverlapRows>,
}

impl CommitOverlaps {
    pub(in crate::internal) fn new(pairs: PairSet, exact: PairSet) -> Self {
        Self {
            pairs,
            exact,
            rows: Default::default(),
        }
    }

    pub(in crate::internal) fn pairs(&self) -> &PairSet {
        &self.pairs
    }

    pub(in crate::internal) fn refit_partners(
        &self,
        node: NodeId,
    ) -> impl Iterator<Item = NodeId> + '_ {
        let row = self.rows().row(node);
        let canonical = row
            .iter()
            .filter(|partner| partner.canonical)
            .map(|partner| partner.node);
        #[cfg(feature = "diagnostic-traces")]
        if verify_commit_validation() {
            let expected = self.pairs.iter().filter_map(|&(a, b)| {
                if a >= b {
                    None
                } else if a == node {
                    Some(b)
                } else if b == node {
                    Some(a)
                } else {
                    None
                }
            });
            assert!(
                canonical.clone().eq(expected),
                "refit overlap row for {node:?}"
            );
        }
        canonical
    }

    fn rows(&self) -> &OverlapRows {
        self.rows
            .get_or_init(|| OverlapRows::new(&self.pairs, &self.exact))
    }

    #[cfg(feature = "diagnostic-traces")]
    fn verify_rows(&self) {
        let rows = self.rows();
        let mut expected = BTreeMap::<_, Vec<_>>::new();
        for &(a, b) in &self.pairs {
            expected.entry(a).or_default().push(b);
            expected.entry(b).or_default().push(a);
        }
        assert_eq!(rows.ends.len(), expected.len());
        let mut start = 0;
        for ((a, neighbors), &(row, end)) in expected.into_iter().zip(&rows.ends) {
            assert_eq!(a, row);
            assert_eq!(neighbors.len(), end - start);
            for (b, partner) in neighbors.into_iter().zip(&rows.partners[start..end]) {
                assert_eq!(partner.node, b);
                assert_eq!(partner.exact, self.exact.contains(&(a.min(b), a.max(b))));
            }
            start = end;
        }
        assert_eq!(start, rows.partners.len());
    }

    /// A pair that overlapped only with padding at request capture must
    /// still have no exact overlap. Keep the stepped validation order even
    /// when a context callback can observe work or move a node.
    fn check_regressions(
        &self,
        graph: &ArenaGraph,
        same_order: bool,
        is_changed: impl Fn(NodeId) -> bool,
        operation_context: Option<&dyn limits::Context>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<bool, limits::Error> {
        let rows = self.rows();
        let mut start = 0;
        for &(a, end) in &rows.ends {
            guard.step()?;
            guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
            let check_all = !same_order || is_changed(a);
            for &OverlapPartner {
                node: b,
                exact: was_exact,
                ..
            } in &rows.partners[start..end]
            {
                if !check_all && !is_changed(b) {
                    continue;
                }
                guard.step()?;
                guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
                if !was_exact && exact(graph, PackingNodeRef::Node(a), PackingNodeRef::Node(b)) {
                    return Ok(false);
                }
            }
            start = end;
        }
        guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
        guard.finish()?;
        Ok(true)
    }
}

#[derive(Clone, Copy)]
struct OverlapPartner {
    node: NodeId,
    exact: bool,
    canonical: bool,
}

#[derive(Default)]
struct OverlapRows {
    ends: Vec<(NodeId, usize)>,
    partners: Vec<OverlapPartner>,
}

impl OverlapRows {
    fn row(&self, node: NodeId) -> &[OverlapPartner] {
        let Ok(index) = self.ends.binary_search_by_key(&node, |&(id, _)| id) else {
            return &[];
        };
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1].1
        };
        &self.partners[start..self.ends[index].1]
    }

    fn new(pairs: &PairSet, exact: &PairSet) -> Self {
        let Some(max_id) = pairs.iter().map(|&(a, b)| a.0.max(b.0)).max() else {
            return Self::default();
        };
        // Size the temporary arrays by the actual pair count on sparse IDs.
        if max_id as usize >= pairs.len().saturating_mul(8).max(1024) {
            return Self::sparse(pairs, exact);
        }
        let size = max_id as usize + 1;
        let mut offsets = vec![0usize; size + 1];
        for &(a, b) in pairs {
            offsets[a.0 as usize + 1] += 1;
            offsets[b.0 as usize + 1] += 1;
        }
        for index in 0..size {
            offsets[index + 1] += offsets[index];
        }
        let mut partners = vec![
            OverlapPartner {
                node: NodeId(0),
                exact: false,
                canonical: false,
            };
            offsets[size]
        ];
        let mut cursor = offsets[..size].to_vec();
        // Preserve the traversal of the ordered pair set inside each row.
        for &(a, b) in pairs {
            let exact = exact.contains(&(a.min(b), a.max(b)));
            for (node, partner) in [(a, b), (b, a)] {
                let index = &mut cursor[node.0 as usize];
                partners[*index] = OverlapPartner {
                    node: partner,
                    exact,
                    canonical: a < b,
                };
                *index += 1;
            }
        }
        let ends = offsets
            .windows(2)
            .enumerate()
            .filter_map(|(i, row)| (row[0] != row[1]).then_some((NodeId(i as u32), row[1])))
            .collect();
        Self { ends, partners }
    }

    fn sparse(pairs: &PairSet, exact: &PairSet) -> Self {
        let mut rows = BTreeMap::<_, Vec<_>>::new();
        for &(a, b) in pairs {
            let exact = exact.contains(&(a.min(b), a.max(b)));
            for (node, partner) in [(a, b), (b, a)] {
                rows.entry(node).or_default().push(OverlapPartner {
                    node: partner,
                    exact,
                    canonical: a < b,
                });
            }
        }
        let mut ends = Vec::with_capacity(rows.len());
        let mut partners = Vec::with_capacity(pairs.len() * 2);
        for (node, row) in rows {
            partners.extend(row);
            ends.push((node, partners.len()));
        }
        Self { ends, partners }
    }
}

/// `D2RS_VERIFY_COMMIT_VALIDATION=1` (diagnostic builds) runs the per-read
/// commit validation beside the stable-context one and asserts equal results
/// and equal work.
#[cfg(feature = "diagnostic-traces")]
fn verify_commit_validation() -> bool {
    crate::internal::trace_env_enabled("D2RS_VERIFY_COMMIT_VALIDATION")
}
#[derive(Clone)]
pub(in crate::internal) struct CommitState {
    order: Vec<PackingNodeRef>,
    geometry: crate::internal::IdHashMap<PackingNodeRef, (Option<Point>, Size)>,
    has_fixed: bool,
    /// `geometry` by `order` index, built on first use.
    ordered: std::sync::OnceLock<Vec<Option<(Option<Point>, Size)>>>,
}
impl CommitState {
    pub(in crate::internal) fn begin_capture(graph: &ArenaGraph) -> Self {
        let order = primary(graph);
        let mut geometry = crate::internal::IdHashMap::default();
        geometry.reserve(order.len());
        Self {
            order,
            geometry,
            has_fixed: false,
            ordered: Default::default(),
        }
    }
    /// A state that records nothing, for snapshots that only roll back and
    /// never validate a commit.
    pub(in crate::internal) fn unrecorded() -> Self {
        Self {
            order: Vec::new(),
            geometry: Default::default(),
            has_fixed: false,
            ordered: Default::default(),
        }
    }
    pub(in crate::internal) fn recapture(&mut self, graph: &ArenaGraph) {
        self.order.clear();
        self.order.extend(primary_nodes(graph));
        self.geometry.clear();
        self.geometry.reserve(self.order.len());
        self.has_fixed = false;
        self.ordered.take();
        #[cfg(feature = "diagnostic-traces")]
        if crate::internal::trace_env_enabled("D2RS_VERIFY_TRIAL_RESTORE") {
            assert_eq!(self.order, primary(graph));
            assert!(self.geometry.is_empty() && !self.has_fixed && self.ordered.get().is_none());
        }
    }
    pub(in crate::internal) fn record_geometry(
        &mut self,
        graph: &ArenaGraph,
        node: PackingNodeRef,
    ) {
        let (point, size, metadata) = graph.packing_bounds_geometry(node);
        self.geometry.insert(node, (point, size));
        self.ordered.take();
        self.has_fixed |= metadata.is_some_and(|node| node.fixed_top_left.is_some());
    }
    fn ordered_geometry(&self) -> &[Option<(Option<Point>, Size)>] {
        self.ordered.get_or_init(|| {
            self.order
                .iter()
                .map(|n| self.geometry.get(n).copied())
                .collect()
        })
    }
    pub(super) fn capture(graph: &ArenaGraph, geometry: PackingCommitGeometry) -> Self {
        let order = primary(graph);
        Self {
            order,
            geometry: geometry.by_node,
            has_fixed: geometry.has_fixed,
            ordered: Default::default(),
        }
    }
    pub(super) fn recycle_geometry(self) -> PackingCommitGeometry {
        let mut by_node = self.geometry;
        by_node.clear();
        PackingCommitGeometry {
            by_node,
            has_fixed: false,
        }
    }
}
fn primary(graph: &ArenaGraph) -> Vec<PackingNodeRef> {
    primary_nodes(graph).collect()
}
fn primary_nodes(graph: &ArenaGraph) -> impl ExactSizeIterator<Item = PackingNodeRef> + '_ {
    graph
        .node_order
        .iter()
        .map(|&n| graph.packing_effective_node(n))
}
fn physical(node: PackingNodeRef) -> Option<NodeId> {
    if let PackingNodeRef::Node(n) = node {
        Some(n)
    } else {
        None
    }
}
fn raw_group(graph: &ArenaGraph, node: PackingNodeRef, kind: OwnerGroupKind) -> bool {
    if let Some(n) = physical(node) {
        match graph.owner_node_group_vessel(n, kind) {
            Ok(p) => p.is_some(),
            Err(_) => match kind {
                OwnerGroupKind::Cluster => graph.nodes[n.0 as usize].cluster.is_some(),
                OwnerGroupKind::Sequence => graph.nodes[n.0 as usize].sequence.is_some(),
            },
        }
    } else {
        false
    }
}
fn parent(graph: &ArenaGraph, node: PackingNodeRef, active: bool) -> Option<PackingNodeRef> {
    let Some(n) = physical(node) else {
        return graph.packing_raw_container(node);
    };
    if !active {
        if let Some(c) = graph.nodes[n.0 as usize].container {
            return Some(PackingNodeRef::Node(c));
        }
    }
    for kind in [OwnerGroupKind::Cluster, OwnerGroupKind::Sequence] {
        match graph.owner_node_group_vessel(n, kind) {
            Ok(Some(v)) => {
                if active {
                    let v = v.expect(NIL);
                    if graph.topology_node_owner(v).is_some() {
                        return graph.nodes[v.0 as usize]
                            .container
                            .map(PackingNodeRef::Node);
                    }
                } else {
                    return v.map(PackingNodeRef::Node);
                }
            }
            Ok(None) => {}
            Err(_) => {
                let index = match kind {
                    OwnerGroupKind::Cluster => graph.nodes[n.0 as usize].cluster,
                    OwnerGroupKind::Sequence => graph.nodes[n.0 as usize].sequence,
                };
                if let Some(i) = index {
                    let vessel = graph.packing_vessel(kind == OwnerGroupKind::Cluster, i);
                    if !active {
                        return Some(vessel);
                    }
                    if graph.packing_group_active(kind == OwnerGroupKind::Cluster, i) {
                        return graph.packing_raw_container(vessel);
                    }
                }
            }
        }
    }
    graph.nodes[n.0 as usize]
        .container
        .map(PackingNodeRef::Node)
}
fn pair(graph: &ArenaGraph, a: PackingNodeRef, b: PackingNodeRef) -> (NodeId, NodeId) {
    let carrier = |n| match n {
        PackingNodeRef::Node(n) => n,
        PackingNodeRef::Cluster(i) => graph.clusters[i].members[0],
        PackingNodeRef::Sequence(i) => graph.sequences[i].members[0],
    };
    let (a, b) = (carrier(a), carrier(b));
    if a < b { (a, b) } else { (b, a) }
}
fn finite(graph: &ArenaGraph, n: PackingNodeRef) -> bool {
    let (p, s, _) = graph.packing_bounds_geometry(n);
    p.is_some_and(|p| finite_bounds(p, s))
}
fn finite_bounds(p: Point, s: Size) -> bool {
    p.x.is_finite()
        && p.y.is_finite()
        && s.width.is_finite()
        && s.height.is_finite()
        && s.width >= 0.
        && s.height >= 0.
        && (p.x + s.width).is_finite()
        && (p.y + s.height).is_finite()
}

/// Post-state overlap candidates in graph order, rebuilt for each commit.
#[derive(Default)]
pub(in crate::internal) struct CommitCandidateScratch {
    rows: Vec<Vec<usize>>,
    filled: Vec<usize>,
    invalid: Vec<bool>,
    sweep: Vec<(usize, TransactionOverlapBox)>,
}

impl CommitCandidateScratch {
    fn reset(&mut self, count: usize) {
        // A rejected or interrupted build can leave partially filled rows.
        // Clear them before changing the active row count.
        for index in self.filled.drain(..) {
            self.rows[index].clear();
        }
        if self.rows.len() < count {
            self.rows.resize_with(count, Vec::new);
        }
        self.invalid.clear();
        self.sweep.clear();
    }
}

fn candidates(
    graph: &ArenaGraph,
    nodes: &[PackingNodeRef],
    geometry: &[(Option<Point>, Size)],
    dirty: &[bool],
    dirty_only: bool,
    operation_context: Option<&dyn limits::Context>,
    guard: &mut limits::WorkGuard<'_>,
    scratch: &mut CommitCandidateScratch,
) -> Result<(), limits::Error> {
    if nodes.len() > 10000 {
        return Err(limits::Error::Invalid(
            "TALA transaction node count exceeds limit 10000".into(),
        ));
    }
    scratch.reset(nodes.len());
    let CommitCandidateScratch {
        rows,
        filled,
        invalid,
        sweep,
    } = scratch;
    let interacts_at = |i: usize, j: usize| {
        if nodes[i] == nodes[j] {
            return false;
        }
        let ((pa, sa), (pb, sb)) = (geometry[i], geometry[j]);
        let (Some(pa), Some(pb)) = (pa, pb) else {
            return false;
        };
        !(pa.x > pb.x + sb.width + 500.
            || pa.x + sa.width + 500. < pb.x
            || pa.y > pb.y + sb.height + 500.
            || pa.y + sa.height + 500. < pb.y)
    };
    let sparse = dirty_only && dirty.iter().filter(|&&changed| changed).count() * 4 < nodes.len();
    if !sparse {
        invalid.resize(nodes.len(), false);
        sweep.reserve(nodes.len());
    }
    for (i, &bounds) in geometry.iter().enumerate() {
        guard.step()?;
        guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
        if sparse {
            continue;
        }
        let (Some(p), s) = bounds else {
            continue;
        };
        if !finite_bounds(p, s) {
            invalid[i] = true
        } else {
            sweep.push((i, TransactionOverlapBox::new(p, s)));
        }
    }
    let mut retained = 0usize;
    let mut add = |a: usize, b: usize| -> Result<(), limits::Error> {
        if retained > 4000000 - 2 {
            return Err(limits::Error::Invalid(
                "TALA transaction overlap references exceed limit 4000000".into(),
            ));
        }
        if rows[a].is_empty() {
            filled.push(a);
        }
        rows[a].push(b);
        if rows[b].is_empty() {
            filled.push(b);
        }
        rows[b].push(a);
        retained += 2;
        Ok(())
    };
    if sparse {
        for (i, &a) in nodes.iter().enumerate() {
            if !dirty[i] || geometry[i].0.is_none() {
                continue;
            }
            for (j, &b) in nodes.iter().enumerate() {
                guard.step()?;
                if i == j || a == b || geometry[j].0.is_none() || (dirty[j] && j < i) {
                    continue;
                }
                if interacts_at(i, j) {
                    add(i, j)?
                }
            }
        }
    } else {
        sweep.sort_unstable_by(|&(i, a), &(j, b)| {
            a.position
                .x
                .partial_cmp(&b.position.x)
                .expect("finite left edges")
                .then_with(|| {
                    graph
                        .packing_ref_id(nodes[i])
                        .cmp(&graph.packing_ref_id(nodes[j]))
                        .then(i.cmp(&j))
                })
        });
        // The consumed prefix holds the active window and the suffix stays sorted.
        let mut active_len = 0;
        for cursor in 0..sweep.len() {
            let (i, current) = sweep[cursor];
            guard.step()?;
            let mut kept = 0;
            for index in 0..active_len {
                guard.step()?;
                let (j, other) = sweep[index];
                if other.right + 500. < current.position.x {
                    continue;
                }
                sweep[kept] = (j, other);
                kept += 1;
                if nodes[j] == nodes[i]
                    || other.excludes(current)
                    || (dirty_only && !dirty[j] && !dirty[i])
                {
                    continue;
                }
                add(j, i)?
            }
            sweep[kept] = (i, current);
            active_len = kept + 1;
        }
        if invalid.iter().any(|&v| v) {
            for i in 0..nodes.len() {
                for j in i + 1..nodes.len() {
                    if !invalid[i] && !invalid[j] || dirty_only && !dirty[i] && !dirty[j] {
                        continue;
                    }
                    guard.step()?;
                    if interacts_at(i, j) {
                        add(i, j)?
                    }
                }
            }
        }
    }
    filled.sort_unstable();
    for &index in filled.iter() {
        rows[index].sort_unstable();
    }
    // Charge every row even when only the filled lists need sorting. A
    // custom context can consume shared transaction work during a poll.
    for _ in nodes {
        guard.step()?;
    }
    guard.finish()
}
#[derive(Default)]
struct ExceptionScratch {
    seen_ancestors: crate::internal::IdHashSet<PackingNodeRef>,
    stack: Vec<PackingNodeRef>,
}

/// Marks the current candidate row's exceptions. A new row has a new
/// generation, so canonical slots need no clearing between walks.
struct ExceptionMarks {
    slots: Vec<u32>,
    other: crate::internal::IdHashSet<PackingNodeRef>,
}

impl ExceptionMarks {
    fn new(node_count: usize) -> Self {
        Self {
            slots: vec![0; node_count],
            other: Default::default(),
        }
    }

    fn begin_row(&mut self) {
        self.other.clear();
    }

    #[inline]
    fn insert(&mut self, node: PackingNodeRef, generation: u32) -> bool {
        if let Some(slot) = physical(node).and_then(|id| self.slots.get_mut(id.0 as usize)) {
            if *slot == generation {
                return false;
            }
            *slot = generation;
            true
        } else {
            self.other.insert(node)
        }
    }

    #[inline]
    fn contains(&self, node: PackingNodeRef, generation: u32) -> bool {
        if let Some(&slot) = physical(node).and_then(|id| self.slots.get(id.0 as usize)) {
            slot == generation
        } else {
            self.other.contains(&node)
        }
    }
}

fn walk_descendants(
    graph: &ArenaGraph,
    root: PackingNodeRef,
    stack: &mut Vec<PackingNodeRef>,
    guard: &mut limits::WorkGuard<'_>,
    mut mark: impl FnMut(PackingNodeRef) -> bool,
) -> Result<(), limits::Error> {
    // Source descendant walks retain raw member pointers. Projecting a
    // member back to its vessel collapses distinct objects into the root,
    // skips emitted descendants and undercharges the real traversal.
    let push = |parent: PackingNodeRef,
                stack: &mut Vec<PackingNodeRef>,
                guard: &mut limits::WorkGuard<'_>|
     -> Result<(), limits::Error> {
        for (i, group) in graph.sequences.iter().enumerate() {
            if graph.packing_vessel(false, i) == parent {
                for &n in group.members.iter().rev() {
                    guard.step()?;
                    stack.push(PackingNodeRef::Node(n));
                }
            }
        }
        for (i, group) in graph.clusters.iter().enumerate() {
            if graph.packing_vessel(true, i) == parent {
                for &n in group.members.iter().rev() {
                    guard.step()?;
                    stack.push(PackingNodeRef::Node(n));
                }
            }
        }
        if let Some(n) = physical(parent) {
            if graph.nodes[n.0 as usize].is_container {
                for n in graph
                    .containers
                    .get(&Some(n))
                    .unwrap_or_default()
                    .into_iter()
                    .rev()
                {
                    guard.step()?;
                    stack.push(PackingNodeRef::Node(n));
                }
            }
        }
        Ok(())
    };
    push(root, stack, guard)?;
    let mut retained = 0;
    while let Some(n) = stack.pop() {
        guard.step()?;
        if !mark(n) {
            continue;
        }
        retained += 1;
        push(n, stack, guard)?;
    }
    // Charge the retained entries after the walk, as the legacy set insertion did.
    for _ in 0..retained {
        guard.step()?;
    }
    guard.finish()
}
fn has_descendant_children(graph: &ArenaGraph, node: PackingNodeRef) -> bool {
    let is_vessel = graph
        .sequences
        .iter()
        .enumerate()
        .any(|(i, _)| graph.packing_vessel(false, i) == node)
        || graph
            .clusters
            .iter()
            .enumerate()
            .any(|(i, _)| graph.packing_vessel(true, i) == node);
    let is_container = physical(node).is_some_and(|n| graph.nodes[n.0 as usize].is_container);
    is_container || is_vessel
}
fn exceptions(
    graph: &ArenaGraph,
    node: PackingNodeRef,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<BTreeSet<PackingNodeRef>, limits::Error> {
    let mut result = if has_descendant_children(graph, node) {
        let mut seen = crate::internal::IdHashSet::default();
        seen.insert(node);
        let mut nodes = Vec::new();
        walk_descendants(graph, node, &mut Vec::new(), guard, |n| {
            let first_visit = seen.insert(n);
            if first_visit {
                nodes.push(n);
            }
            first_visit
        })?;
        nodes.into_iter().collect()
    } else {
        BTreeSet::new()
    };
    let needs = graph.packing_raw_container(node).is_some()
        || raw_group(graph, node, OwnerGroupKind::Cluster)
        || raw_group(graph, node, OwnerGroupKind::Sequence);
    if needs {
        let mut seen = BTreeSet::new();
        let mut current = Some(node);
        let mut ancestors = Vec::new();
        while let Some(n) = current {
            guard.step()?;
            if !seen.insert(n) {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: cycle in transaction ancestry".into(),
                ));
            }
            if seen.len() > 10000 {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: transaction ancestry exceeds node limit".into(),
                ));
            }
            if n != node {
                ancestors.push(n)
            }
            current = parent(graph, n, false);
        }
        guard.finish()?;
        for n in ancestors {
            guard.step()?;
            result.insert(n);
        }
    }
    Ok(result)
}
/// Stamp exceptions as they are visited, keeping the work charges of exceptions().
fn collect_exceptions(
    graph: &ArenaGraph,
    node: PackingNodeRef,
    scratch: &mut ExceptionScratch,
    marks: &mut ExceptionMarks,
    generation: u32,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<(), limits::Error> {
    marks.begin_row();
    if has_descendant_children(graph, node) {
        // The row also marks its root to break descendant cycles. A node
        // never overlaps itself, whether or not its row needed a walk.
        marks.insert(node, generation);
        walk_descendants(graph, node, &mut scratch.stack, guard, |n| {
            marks.insert(n, generation)
        })?;
    }
    let needs = graph.packing_raw_container(node).is_some()
        || raw_group(graph, node, OwnerGroupKind::Cluster)
        || raw_group(graph, node, OwnerGroupKind::Sequence);
    if needs {
        // An ancestor may also have appeared in the descendant walk. Track
        // ancestry independently so an earlier descent does not count as a cycle.
        scratch.seen_ancestors.clear();
        let mut current = Some(node);
        while let Some(n) = current {
            guard.step()?;
            if !scratch.seen_ancestors.insert(n) {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: cycle in transaction ancestry".into(),
                ));
            }
            if scratch.seen_ancestors.len() > 10000 {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: transaction ancestry exceeds node limit".into(),
                ));
            }
            if n != node {
                marks.insert(n, generation);
            }
            current = parent(graph, n, false);
        }
        guard.finish()?;
        for _ in 1..scratch.seen_ancestors.len() {
            guard.step()?;
        }
    }
    Ok(())
}
fn delta(
    graph: &ArenaGraph,
    a: PackingNodeRef,
    b: PackingNodeRef,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<f64, limits::Error> {
    let mut connected = false;
    let mut width = f64::NEG_INFINITY;
    let mut height = f64::NEG_INFINITY;
    let stable_incidents = guard.context().polls_runtime_cancellation();
    let incomplete = || {
        limits::Error::Invalid(
            "layout invariant violated: spacing check encountered an incomplete edge".into(),
        )
    };
    let mut visit = |edge: Option<EdgeId>| {
        guard.step()?;
        let edge = edge.ok_or_else(incomplete)?;
        let Ok((Some(from), Some(to))) = graph.owner_edge_endpoint_pair(edge) else {
            return Err(incomplete());
        };
        let from = graph.packing_effective_node(from);
        let to = graph.packing_effective_node(to);
        if (if from == a { to } else { from }) == b {
            connected = true;
            let e = &graph.edge_records[edge.0 as usize];
            width = width.max(e.min_width);
            height = height.max(e.min_height);
        }
        Ok(())
    };
    if stable_incidents
        && let PackingNodeRef::Node(node) = a
        && let Some(node) = graph.topology_node(node)
    {
        node.edges
            .with_header(|header| header.borrowed_slots().try_for_each(&mut visit))?;
    } else {
        // A custom poll can change an incident slot through a retained header.
        graph
            .packing_segment_incidents(a)
            .into_iter()
            .try_for_each(visit)?;
    }
    let (pa, sa, ma) = graph.packing_bounds_geometry(a);
    let (pb, sb, mb) = graph.packing_bounds_geometry(b);
    let pa = pa.expect(NIL);
    let pb = pb.expect(NIL);
    let table = ma.is_some_and(|n| n.shape == ShapeKind::SqlTable)
        || mb.is_some_and(|n| n.shape == ShapeKind::SqlTable);
    let margin_a = ma.map_or(Insets::uniform(0.0), |n| n.layout_margins);
    let margin_b = mb.map_or(Insets::uniform(0.0), |n| n.layout_margins);
    let loops_a = ma.and_then(|n| n.loop_offsets.as_ref());
    let loops_b = mb.and_then(|n| n.loop_offsets.as_ref());
    let metrics = (connected, width, height);
    // Node.deltaToCounted returns the common axis gap before orientation.
    if margin_a == Insets::uniform(0.0)
        && margin_b == Insets::uniform(0.0)
        && loops_a.is_none_or(|offsets| offsets.is_empty())
        && loops_b.is_none_or(|offsets| offsets.is_empty())
    {
        let (horizontal, vertical) = ArenaGraph::spacing_axis_deltas(table, metrics);
        if horizontal == vertical {
            return Ok(horizontal);
        }
    }
    let d = graph.spacing_delta_for_geometry(pa, sa, pb, sb, table, margin_a, margin_b, metrics);
    Ok(ArenaGraph::spacing_delta_with_loop_geometry(
        d, pa, sa, pb, sb, loops_a, loops_b,
    ))
}
fn exact(graph: &ArenaGraph, a: PackingNodeRef, b: PackingNodeRef) -> bool {
    if a == b {
        return false;
    }
    let (pa, sa, _) = graph.packing_bounds_geometry(a);
    let (pb, sb, _) = graph.packing_bounds_geometry(b);
    let (Some(pa), Some(pb)) = (pa, pb) else {
        return false;
    };
    pa.x < pb.x + sb.width
        && pa.x + sa.width > pb.x
        && pa.y < pb.y + sb.height
        && pa.y + sa.height > pb.y
}
impl CommitState {
    pub(super) fn validate(
        &self,
        graph: &ArenaGraph,
        overlaps: &CommitOverlaps,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<bool, limits::Error> {
        self.validate_with_context_options(
            graph,
            overlaps,
            true,
            None,
            guard,
            &mut CommitCandidateScratch::default(),
        )
    }
    pub(super) fn original_point(&self, node: NodeId) -> Option<Point> {
        self.geometry
            .get(&PackingNodeRef::Node(node))
            .and_then(|v| v.0)
    }
    pub(super) fn validate_with_options(
        &self,
        graph: &ArenaGraph,
        overlaps: &CommitOverlaps,
        ignore_container_escape: bool,
        guard: &mut limits::WorkGuard<'_>,
        scratch: &mut CommitCandidateScratch,
    ) -> Result<bool, limits::Error> {
        self.validate_with_context_options(
            graph,
            overlaps,
            ignore_container_escape,
            None,
            guard,
            scratch,
        )
    }
    pub(in crate::internal) fn validate_with_context_options(
        &self,
        graph: &ArenaGraph,
        overlaps: &CommitOverlaps,
        ignore_container_escape: bool,
        operation_context: Option<&dyn limits::Context>,
        guard: &mut limits::WorkGuard<'_>,
        scratch: &mut CommitCandidateScratch,
    ) -> Result<bool, limits::Error> {
        #[cfg(feature = "diagnostic-traces")]
        crate::internal::call_counts::count!(TransactionValidate);
        // A context whose polls only notice cancellation cannot move a node
        // (Go's poll.done != nil fast paths). Any other context may change
        // geometry through a retained point handle and keeps the per-read
        // path.
        let stable = guard.context().polls_cannot_move_nodes()
            && operation_context.is_none_or(|context| context.polls_cannot_move_nodes());
        if !stable {
            return self.validate_legacy(
                graph,
                overlaps,
                ignore_container_escape,
                operation_context,
                guard,
            );
        }
        #[cfg(feature = "diagnostic-traces")]
        if verify_commit_validation() {
            let start = guard.used();
            let legacy = self.validate_legacy(
                graph,
                overlaps,
                ignore_container_escape,
                operation_context,
                guard,
            );
            let legacy_used = guard.used();
            guard.verify_restore_used(start);
            let stable = self.validate_stable(
                graph,
                overlaps,
                ignore_container_escape,
                operation_context,
                guard,
                scratch,
            );
            // A live token can be canceled between the two validations; each
            // then legitimately stops at a different poll. Only completed
            // validations are comparable.
            let cancelled = |result: &Result<bool, limits::Error>| {
                matches!(result, Err(limits::Error::Context { .. }))
            };
            if cancelled(&legacy) || cancelled(&stable) {
                return stable;
            }
            assert_eq!(
                format!("{legacy:?}"),
                format!("{stable:?}"),
                "D2RS_VERIFY_COMMIT_VALIDATION: stable commit validation result differs"
            );
            assert_eq!(
                legacy_used,
                guard.used(),
                "D2RS_VERIFY_COMMIT_VALIDATION: stable commit validation work differs"
            );
            return stable;
        }
        self.validate_stable(
            graph,
            overlaps,
            ignore_container_escape,
            operation_context,
            guard,
            scratch,
        )
    }
    /// validate_legacy for a context whose polls cannot move a node: every
    /// node's bounds are read once (the graph is borrowed shared), the
    /// captured geometry is read by order index, the structural loop skips
    /// the parent walk when no fixed origin exists (Go's onlyFixedTopLeft),
    /// and overlap exceptions use slot marks. Work units and polls are
    /// those of validate_legacy, in the same order.
    fn validate_stable(
        &self,
        graph: &ArenaGraph,
        overlaps: &CommitOverlaps,
        ignore_container_escape: bool,
        operation_context: Option<&dyn limits::Context>,
        guard: &mut limits::WorkGuard<'_>,
        scratch: &mut CommitCandidateScratch,
    ) -> Result<bool, limits::Error> {
        let nodes = primary(graph);
        let same_order = nodes == self.order;
        let mut metas = Vec::with_capacity(nodes.len());
        let geometry = nodes
            .iter()
            .map(|&n| {
                let (point, size, meta) = graph.packing_bounds_geometry(n);
                metas.push(meta);
                (point, size)
            })
            .collect::<Vec<_>>();
        let mut dirty = vec![true; nodes.len()];
        let mut changed_nodes = vec![false; graph.nodes.len()];
        let mut changed = crate::internal::IdHashSet::default();
        if same_order {
            let original = self.ordered_geometry();
            for (i, &n) in nodes.iter().enumerate() {
                guard.step()?;
                guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
                let (p, s) = geometry[i];
                dirty[i] = original[i].is_none_or(|(op, os)| op != p || os != s);
                if dirty[i] {
                    match n {
                        PackingNodeRef::Node(id) if (id.0 as usize) < changed_nodes.len() => {
                            changed_nodes[id.0 as usize] = true;
                        }
                        _ => {
                            changed.insert(n);
                        }
                    }
                }
            }
            guard.finish()?;
        }
        let mut origins = BTreeMap::new();
        if self.has_fixed {
            for (i, &n) in nodes.iter().enumerate() {
                guard.step()?;
                guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
                if let (Some(p), Some(f)) = (geometry[i].0, metas[i].and_then(|m| m.fixed_top_left))
                {
                    origins.entry(parent(graph, n, true)).or_insert(Point {
                        x: p.x - f.x,
                        y: p.y - f.y,
                    });
                }
            }
        }
        guard.finish()?;
        for (i, &n) in nodes.iter().enumerate() {
            guard.step()?;
            guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
            let (p, size) = geometry[i];
            let Some(p) = p else { continue };
            guard.step()?;
            let fixed = metas[i].is_some_and(|m| m.fixed_top_left.is_some());
            if ignore_container_escape && origins.is_empty() && !fixed {
                // Only the checks below could reject; none applies.
                continue;
            }
            if raw_group(graph, n, OwnerGroupKind::Cluster) {
                continue;
            }
            if !ignore_container_escape
                && containment_bad(graph, n, Some(Rect { origin: p, size }), guard)?
            {
                return Ok(false);
            }
            if !origins.is_empty()
                && origins
                    .get(&parent(graph, n, true))
                    .is_some_and(|o| p.x < o.x || p.y < o.y)
            {
                return Ok(false);
            }
            if fixed {
                let original = self.geometry.get(&n).and_then(|v| v.0).unwrap_or_default();
                if p.x != original.x || p.y != original.y {
                    return Ok(false);
                }
            }
        }
        candidates(
            graph,
            &nodes,
            &geometry,
            &dirty,
            same_order,
            operation_context,
            guard,
            scratch,
        )?;
        let mut except = ExceptionScratch::default();
        let mut marks = ExceptionMarks::new(graph.nodes.len());
        for &i in &scratch.filled {
            let n = nodes[i];
            guard.step()?;
            guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
            let (p, size) = geometry[i];
            let Some(p) = p else { continue };
            if raw_group(graph, n, OwnerGroupKind::Cluster) {
                continue;
            }
            // candidates() bounds the row count. Zero is reserved for unmarked slots.
            let generation = i as u32 + 1;
            collect_exceptions(graph, n, &mut except, &mut marks, generation, guard)?;
            let right = p.x + size.width;
            let bottom = p.y + size.height;
            for &j in &scratch.rows[i] {
                guard.step()?;
                let other = nodes[j];
                if overlaps.pairs().contains(&pair(graph, n, other))
                    || marks.contains(other, generation)
                {
                    continue;
                }
                let (q, s) = geometry[j];
                let Some(q) = q else {
                    continue;
                };
                if n == other
                    || p.x > q.x + s.width + 500.
                    || p.x + size.width + 500. < q.x
                    || p.y > q.y + s.height + 500.
                    || p.y + size.height + 500. < q.y
                {
                    continue;
                }
                let d = delta(graph, n, other, guard)?;
                if p.x < q.x + s.width + d
                    && right + d > q.x
                    && p.y < q.y + s.height + d
                    && bottom + d > q.y
                {
                    return Ok(false);
                }
            }
            guard.finish()?;
        }
        let is_changed = |n: NodeId| match changed_nodes.get(n.0 as usize) {
            Some(&flag) => flag,
            None => changed.contains(&PackingNodeRef::Node(n)),
        };
        overlaps.check_regressions(graph, same_order, is_changed, operation_context, guard)
    }
    fn validate_legacy(
        &self,
        graph: &ArenaGraph,
        overlaps: &CommitOverlaps,
        ignore_container_escape: bool,
        operation_context: Option<&dyn limits::Context>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<bool, limits::Error> {
        let nodes = primary(graph);
        let same_order = nodes == self.order;
        let mut dirty = vec![true; nodes.len()];
        // Changed canonical nodes as dense flags; vessels and out-of-range
        // refs keep the hash set. Membership is all the overlap pass asks.
        let mut changed_nodes = vec![false; graph.nodes.len()];
        let mut changed = crate::internal::IdHashSet::default();
        if same_order {
            for (i, &n) in nodes.iter().enumerate() {
                guard.step()?;
                guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
                let (p, s, _) = graph.packing_bounds_geometry(n);
                dirty[i] = self
                    .geometry
                    .get(&n)
                    .is_none_or(|&(op, os)| op != p || os != s);
                if dirty[i] {
                    match n {
                        PackingNodeRef::Node(id) if (id.0 as usize) < changed_nodes.len() => {
                            changed_nodes[id.0 as usize] = true;
                        }
                        _ => {
                            changed.insert(n);
                        }
                    }
                }
            }
            guard.finish()?;
        }
        let mut origins = BTreeMap::new();
        if self.has_fixed {
            for &n in &nodes {
                guard.step()?;
                guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
                let (p, _, meta) = graph.packing_bounds_geometry(n);
                if let (Some(p), Some(f)) = (p, meta.and_then(|m| m.fixed_top_left)) {
                    origins.entry(parent(graph, n, true)).or_insert(Point {
                        x: p.x - f.x,
                        y: p.y - f.y,
                    });
                }
            }
        }
        guard.finish()?;
        let stable_geometry =
            !ignore_container_escape && guard.context().polls_runtime_cancellation();
        for &n in &nodes {
            guard.step()?;
            guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
            let (p, size, meta) = graph.packing_bounds_geometry(n);
            let Some(p) = p else { continue };
            guard.step()?;
            if raw_group(graph, n, OwnerGroupKind::Cluster) {
                continue;
            }
            if !ignore_container_escape
                && containment_bad(
                    graph,
                    n,
                    stable_geometry.then_some(Rect { origin: p, size }),
                    guard,
                )?
            {
                return Ok(false);
            }
            if origins
                .get(&parent(graph, n, true))
                .is_some_and(|o| p.x < o.x || p.y < o.y)
            {
                return Ok(false);
            }
            if meta.is_some_and(|m| m.fixed_top_left.is_some()) {
                let original = self.geometry.get(&n).and_then(|v| v.0).unwrap_or_default();
                if p.x != original.x || p.y != original.y {
                    return Ok(false);
                }
            }
        }
        // Each node's bounds, read once by the candidate sweep.
        let geometry = nodes
            .iter()
            .map(|&n| {
                let (point, size, _) = graph.packing_bounds_geometry(n);
                (point, size)
            })
            .collect::<Vec<_>>();
        let mut scratch = CommitCandidateScratch::default();
        candidates(
            graph,
            &nodes,
            &geometry,
            &dirty,
            same_order,
            operation_context,
            guard,
            &mut scratch,
        )?;
        for (i, &n) in nodes.iter().enumerate() {
            if scratch.rows[i].is_empty() {
                continue;
            }
            guard.step()?;
            guard.check_context_with(operation_context.unwrap_or_else(|| guard.context()))?;
            let (p, size, _) = graph.packing_bounds_geometry(n);
            let Some(p) = p else { continue };
            if raw_group(graph, n, OwnerGroupKind::Cluster) {
                continue;
            }
            let except = exceptions(graph, n, guard)?;
            let right = p.x + size.width;
            let bottom = p.y + size.height;
            for &j in &scratch.rows[i] {
                guard.step()?;
                let other = nodes[j];
                if overlaps.pairs().contains(&pair(graph, n, other)) || except.contains(&other) {
                    continue;
                }
                // interacts(n, other) with n's bounds already in hand; the
                // graph is not mutated in this loop.
                let (q, s, _) = graph.packing_bounds_geometry(other);
                let Some(q) = q else {
                    continue;
                };
                if n == other
                    || p.x > q.x + s.width + 500.
                    || p.x + size.width + 500. < q.x
                    || p.y > q.y + s.height + 500.
                    || p.y + size.height + 500. < q.y
                {
                    continue;
                }
                let d = delta(graph, n, other, guard)?;
                if p.x < q.x + s.width + d
                    && right + d > q.x
                    && p.y < q.y + s.height + d
                    && bottom + d > q.y
                {
                    return Ok(false);
                }
            }
            guard.finish()?;
        }
        let is_changed = |n: NodeId| match changed_nodes.get(n.0 as usize) {
            Some(&flag) => flag,
            None => changed.contains(&PackingNodeRef::Node(n)),
        };
        #[cfg(feature = "diagnostic-traces")]
        if verify_commit_validation() {
            overlaps.verify_rows();
        }
        overlaps.check_regressions(graph, same_order, is_changed, operation_context, guard)
    }
}

/// layoutgraph/graph.go::isBadStateContext with a nil GraphState. This path
/// intentionally scans Graph.Nodes rather than Commit's sweep candidates.
pub(super) fn standalone_bad_state(
    graph: &ArenaGraph,
    node: PackingNodeRef,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<bool, limits::Error> {
    let (point, size, _) = graph.packing_bounds_geometry(node);
    let Some(point) = point else {
        return Err(limits::Error::Invalid(
            "layout invariant violated: transaction bad-state check received an incomplete node"
                .into(),
        ));
    };
    guard.step()?;
    if raw_group(graph, node, OwnerGroupKind::Cluster) {
        return guard.finish().map(|()| false);
    }
    let bounds = checked_body_snapshot(guard, point, size);
    if containment_bad(graph, node, bounds, guard)? {
        return Ok(true);
    }
    let container = physical(node).is_some_and(|n| graph.nodes[n.0 as usize].is_container);
    let owning = parent(graph, node, true);
    let origin = primary(graph).into_iter().find_map(|n| {
        // Only a fixed node yields an origin, so test that before the
        // parent walk; every check here is a pure read.
        let PackingNodeRef::Node(id) = n else {
            return None;
        };
        if graph.nodes[id.0 as usize].fixed_top_left.is_none() || parent(graph, n, true) != owning {
            return None;
        }
        let (p, _, meta) = graph.packing_bounds_geometry(n);
        let fixed = meta?.fixed_top_left?;
        let p = p?;
        Some(Point {
            x: p.x - fixed.x,
            y: p.y - fixed.y,
        })
    });
    let point = bounds.map_or_else(
        || graph.packing_bounds_geometry(node).0.expect(NIL),
        |r| r.origin,
    );
    if origin.is_some_and(|origin| point.x < origin.x || point.y < origin.y) {
        return Ok(true);
    }
    let is_vessel = graph
        .sequences
        .iter()
        .enumerate()
        .any(|(i, _)| graph.packing_vessel(false, i) == node)
        || graph
            .clusters
            .iter()
            .enumerate()
            .any(|(i, _)| graph.packing_vessel(true, i) == node);
    let mut exceptions = if container || is_vessel {
        graph.packing_descendants_checked(node, guard)?
    } else {
        Vec::new()
    };
    if graph.packing_raw_container(node).is_some()
        || raw_group(graph, node, OwnerGroupKind::Cluster)
        || raw_group(graph, node, OwnerGroupKind::Sequence)
    {
        let mut seen = BTreeSet::new();
        let mut current = Some(node);
        while let Some(n) = current {
            guard.step()?;
            if !seen.insert(n) {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: cycle in transaction ancestry".into(),
                ));
            }
            if seen.len() > 10000 {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: transaction ancestry exceeds node limit".into(),
                ));
            }
            if n != node {
                exceptions.push(n);
            }
            current = parent(graph, n, false);
        }
        guard.finish()?;
    }
    let (p, size, _) = graph.packing_bounds_geometry(node);
    let p = p.expect(NIL);
    let right = p.x + size.width;
    let bottom = p.y + size.height;
    let mut except = BTreeSet::new();
    for exception in exceptions {
        guard.step()?;
        except.insert(exception);
    }
    // `interacts(node, other)` against the moved node's bounds. Nothing in
    // the loop mutates the graph, so each node's geometry is read once.
    let near = |q: Point, s: Size| {
        !(p.x > q.x + s.width + 500.
            || p.x + size.width + 500. < q.x
            || p.y > q.y + s.height + 500.
            || p.y + size.height + 500. < q.y)
    };
    for other in primary(graph) {
        guard.step()?;
        if other == node {
            continue;
        }
        let (q, s, _) = graph.packing_bounds_geometry(other);
        let Some(q) = q else {
            continue;
        };
        if !near(q, s) || except.contains(&other) {
            continue;
        }
        let d = delta(graph, node, other, guard)?;
        if p.x < q.x + s.width + d
            && right + d > q.x
            && p.y < q.y + s.height + d
            && bottom + d > q.y
        {
            return Ok(true);
        }
    }
    guard.finish().map(|()| false)
}

// Match Node.Surrounds with zero padding using the body geometry read by validation.
fn surrounds(outer: Rect, inner: Rect) -> bool {
    inner.origin.x > outer.origin.x
        && inner.origin.y > outer.origin.y
        && inner.origin.x + inner.size.width < outer.origin.x + outer.size.width
        && inner.origin.y + inner.size.height < outer.origin.y + outer.size.height
}

fn checked_body_snapshot(guard: &limits::WorkGuard<'_>, origin: Point, size: Size) -> Option<Rect> {
    guard
        .context()
        .polls_runtime_cancellation()
        .then_some(Rect { origin, size })
}

fn containment_bad(
    graph: &ArenaGraph,
    node: PackingNodeRef,
    bounds: Option<Rect>,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<bool, limits::Error> {
    // Custom context polls can change coordinates through shared point handles.
    let body = || {
        bounds.unwrap_or_else(|| {
            let (origin, size, _) = graph.packing_bounds_geometry(node);
            Rect {
                origin: origin.expect(NIL),
                size,
            }
        })
    };
    if let Some(container) = parent(graph, node, true) {
        let (origin, size, _) = graph.packing_bounds_geometry(container);
        if let Some(origin) = origin
            && !surrounds(Rect { origin, size }, body())
        {
            return Ok(true);
        }
    }
    let container = physical(node).is_some_and(|n| graph.nodes[n.0 as usize].is_container);
    if container {
        for child in graph.packing_direct_refs(physical(node)) {
            guard.step()?;
            let (origin, size, _) = graph.packing_bounds_geometry(child);
            let Some(origin) = origin else {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: transaction container has an incomplete child"
                        .into(),
                ));
            };
            if !surrounds(body(), Rect { origin, size }) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

// Source pre-sync validation retains GraphState fixed positions and overlap exceptions.
pub(super) fn transaction_container_bad_state(
    graph: &ArenaGraph,
    node: PackingNodeRef,
    original_point: Option<Point>,
    overlaps: &PairSet,
    ignore_container_escape: bool,
    guard: &mut limits::WorkGuard<'_>,
) -> Result<bool, limits::Error> {
    let (point, size, _) = graph.packing_bounds_geometry(node);
    let Some(point) = point else {
        return Err(limits::Error::Invalid(
            "layout invariant violated: transaction bad-state check received an incomplete node"
                .into(),
        ));
    };
    guard.step()?;
    if raw_group(graph, node, OwnerGroupKind::Cluster) {
        return guard.finish().map(|()| false);
    }
    let bounds = checked_body_snapshot(guard, point, size);
    if !ignore_container_escape && containment_bad(graph, node, bounds, guard)? {
        return Ok(true);
    }
    let container = physical(node).is_some_and(|n| graph.nodes[n.0 as usize].is_container);
    let owning = parent(graph, node, true);
    // Graph.Nodes, read once for the origin search and the overlap scan.
    let primary = transaction_primary(graph);
    let origin = primary.iter().copied().find_map(|id| {
        // Only a fixed node yields an origin, so test that before the
        // parent walk; every check here is a pure read.
        let n = PackingNodeRef::Node(id);
        if graph.nodes[id.0 as usize].fixed_top_left.is_none() || parent(graph, n, true) != owning {
            return None;
        }
        let fixed = graph.nodes[id.0 as usize].fixed_top_left?;
        let p = transaction_node_geometry(graph, id).0?;
        Some(Point {
            x: p.x - fixed.x,
            y: p.y - fixed.y,
        })
    });
    let point = bounds.map_or_else(
        || graph.packing_bounds_geometry(node).0.expect(NIL),
        |r| r.origin,
    );
    if origin.is_some_and(|origin| point.x < origin.x || point.y < origin.y) {
        return Ok(true);
    }
    if physical(node).is_some_and(|n| graph.nodes[n.0 as usize].fixed_top_left.is_some())
        && point != original_point.unwrap_or_default()
    {
        return Ok(true);
    }
    let is_vessel = graph
        .sequences
        .iter()
        .enumerate()
        .any(|(i, _)| graph.packing_vessel(false, i) == node)
        || graph
            .clusters
            .iter()
            .enumerate()
            .any(|(i, _)| graph.packing_vessel(true, i) == node);
    let mut exceptions = if container || is_vessel {
        graph.packing_descendants_checked(node, guard)?
    } else {
        Vec::new()
    };
    if graph.packing_raw_container(node).is_some()
        || raw_group(graph, node, OwnerGroupKind::Cluster)
        || raw_group(graph, node, OwnerGroupKind::Sequence)
    {
        let mut seen = BTreeSet::new();
        let mut current = Some(node);
        while let Some(n) = current {
            guard.step()?;
            if !seen.insert(n) {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: cycle in transaction ancestry".into(),
                ));
            }
            if seen.len() > 10000 {
                return Err(limits::Error::Invalid(
                    "layout invariant violated: transaction ancestry exceeds node limit".into(),
                ));
            }
            if n != node {
                exceptions.push(n);
            }
            current = parent(graph, n, false);
        }
        guard.finish()?;
    }
    let (p, size, _) = graph.packing_bounds_geometry(node);
    let p = p.expect(NIL);
    let right = p.x + size.width;
    let bottom = p.y + size.height;
    let mut except = BTreeSet::new();
    for exception in exceptions {
        guard.step()?;
        except.insert(exception);
    }
    // `interacts(node, other)` against the moved node's bounds. Nothing in
    // the loop mutates the graph, so each node's geometry is read once.
    let near = |q: Point, s: Size| {
        !(p.x > q.x + s.width + 500.
            || p.x + size.width + 500. < q.x
            || p.y > q.y + s.height + 500.
            || p.y + size.height + 500. < q.y)
    };
    for other_id in primary {
        guard.step()?;
        let other = PackingNodeRef::Node(other_id);
        if other == node {
            continue;
        }
        let (q, s) = transaction_node_geometry(graph, other_id);
        let Some(q) = q else {
            continue;
        };
        if !near(q, s) || overlaps.contains(&pair(graph, node, other)) || except.contains(&other) {
            continue;
        }
        let d = delta(graph, node, other, guard)?;
        if p.x < q.x + s.width + d
            && right + d > q.x
            && p.y < q.y + s.height + d
            && bottom + d > q.y
        {
            return Ok(true);
        }
    }
    guard.finish().map(|()| false)
}

// transaction.go validates the actual Graph.Nodes pointers. Packing's
// primary() follows dense carrier members and substitutes virtual vessels;
// those are a different inventory after AddCluster/AddSequence publication.
fn transaction_primary(graph: &ArenaGraph) -> Vec<NodeId> {
    graph
        .owner_graph_member_header(super::shared_topology::OwnerGraphId(0))
        .expect("transaction receiver Nodes")
        .visible_slots()
        .into_iter()
        .map(|node| node.expect(NIL))
        .collect()
}

// Transaction.Graph.Nodes contains canonical node pointers, including retained
// vessels. It never contains packing's virtual cluster/sequence references.
// Read these concrete nodes directly, preserving each live owner-point read.
fn transaction_node_geometry(graph: &ArenaGraph, node: NodeId) -> (Option<Point>, Size) {
    (graph.position(node), graph.nodes[node.0 as usize].rect.size)
}
include!("binpack_prefilter.rs");

#[cfg(test)]
mod containment_tests {
    use super::*;
    use crate::internal::owner_pointer_slices::SharedEdgeSlice;
    use crate::internal::owner_points::SharedOwnerPoint;
    use std::cell::Cell;

    #[test]
    fn original_overlap_rows_reuse_exceptions_and_read_live_geometry() {
        let mut input = crate::Graph::default();
        let size = Size {
            width: 10.0,
            height: 10.0,
        };
        let a = input.add_node(crate::Node::new("a", size));
        let far = input.add_node(crate::Node::new("far", size));
        let b = input.add_node(crate::Node::new("b", size));
        let moved = input.add_node(crate::Node::new("moved", size));
        let mut graph = ArenaGraph::from_input(&input);
        for (node, x) in [(a, 0.0), (far, 1000.0), (b, 5.0), (moved, 20.0)] {
            graph.set_position(node, Point { x, y: 0.0 });
        }
        let mut capture = limits::WorkGuard::new(Some(&PackingContext), "capture", 100).unwrap();
        let (pairs, exact) = graph
            .transaction_overlap_snapshot_checked(&mut capture)
            .unwrap();
        assert_eq!(pairs, BTreeSet::from([(a, b), (a, moved), (b, moved)]));
        assert_eq!(exact, BTreeSet::from([(a, b)]));
        let overlaps = CommitOverlaps::new(pairs, exact);
        let check = |graph: &ArenaGraph, same_order, limit| {
            let mut guard =
                limits::WorkGuard::new(Some(&PackingContext), "regression", limit).unwrap();
            let result =
                overlaps.check_regressions(graph, same_order, |id| id == moved, None, &mut guard);
            (result, guard.used())
        };

        let (result, used) = check(&graph, true, 2);
        assert!(matches!(result, Err(limits::Error::Limit { .. })));
        assert_eq!(used, 3);
        let (result, used) = check(&graph, true, 100);
        assert!(result.unwrap());
        assert_eq!(used, 7);

        graph.set_position(moved, Point { x: 8.0, y: 0.0 });
        let (result, used) = check(&graph, true, 100);
        assert!(!result.unwrap());
        assert_eq!(used, 2);
        let (result, used) = check(&graph, false, 100);
        assert!(!result.unwrap());
        assert_eq!(used, 3);
    }

    #[test]
    fn candidate_rows_can_be_reused_after_an_interrupted_sweep() {
        let input = crate::internal::graphjson::graphjson_to_graph(
            br#"{"nodes":[{"id":1},{"id":2},{"id":3}],"edges":[],"containers":{"0":[1,2,3]}}"#,
        )
        .unwrap();
        let graph = ArenaGraph::from_input(&input);
        let nodes = primary(&graph);
        let geometry = [
            (Some(Point { x: 0., y: 0. }), Size::default()),
            (Some(Point { x: 1., y: 0. }), Size::default()),
            (Some(Point { x: 2., y: 0. }), Size::default()),
        ];
        let mut scratch = CommitCandidateScratch::default();
        let mut guard = limits::WorkGuard::new(Some(&PackingContext), "candidates", 6).unwrap();
        assert!(matches!(
            candidates(
                &graph,
                &nodes,
                &geometry,
                &[true; 3],
                true,
                None,
                &mut guard,
                &mut scratch
            ),
            Err(limits::Error::Limit { .. })
        ));
        assert_eq!(guard.used(), 7);
        assert_eq!(scratch.filled, [0, 1]);

        let mut guard = limits::WorkGuard::new(Some(&PackingContext), "candidates", 100).unwrap();
        candidates(
            &graph,
            &nodes[..1],
            &geometry[..1],
            &[false],
            true,
            None,
            &mut guard,
            &mut scratch,
        )
        .unwrap();
        assert!(scratch.filled.is_empty());
        assert_eq!(guard.used(), 2);
        candidates(
            &graph,
            &nodes,
            &geometry,
            &[true; 3],
            true,
            None,
            &mut guard,
            &mut scratch,
        )
        .unwrap();
        assert_eq!(scratch.filled, [0, 1, 2]);
        assert_eq!(scratch.rows, [vec![1, 2], vec![0, 2], vec![0, 1]]);
    }

    #[test]
    fn exception_marks_preserve_vessel_identity_and_expire_between_rows() {
        let mut marks = ExceptionMarks::new(2);
        let member = PackingNodeRef::Node(NodeId(0));
        let other_member = PackingNodeRef::Node(NodeId(1));
        let outside_arena = PackingNodeRef::Node(NodeId(2));
        let cluster = PackingNodeRef::Cluster(0);
        let sequence = PackingNodeRef::Sequence(0);

        assert!(marks.insert(member, 1));
        assert!(marks.insert(outside_arena, 1));
        assert!(marks.insert(cluster, 1));
        assert!(!marks.insert(member, 1));
        assert!(!marks.insert(cluster, 1));
        assert!(marks.contains(member, 1));
        assert!(marks.contains(outside_arena, 1));
        assert!(marks.contains(cluster, 1));
        assert!(!marks.contains(other_member, 1));
        assert!(!marks.contains(sequence, 1));

        marks.begin_row();
        assert!(marks.insert(other_member, 2));
        assert!(marks.insert(sequence, 2));
        assert!(!marks.contains(member, 2));
        assert!(!marks.contains(outside_arena, 2));
        assert!(!marks.contains(cluster, 2));
        assert!(marks.contains(other_member, 2));
        assert!(marks.contains(sequence, 2));
    }

    #[test]
    fn exception_walk_preserves_membership_and_work_limits() {
        let input = crate::internal::graphjson::graphjson_to_graph(
            br#"{
                "nodes": [{"id":1},{"id":2},{"id":3},{"id":4}],
                "edges": [],
                "containers": {"0":[1,4],"1":[2],"2":[3]}
            }"#,
        )
        .unwrap();
        let graph = ArenaGraph::from_input(&input);
        let outer = PackingNodeRef::Node(NodeId(0));
        let inner = PackingNodeRef::Node(NodeId(1));
        let child = PackingNodeRef::Node(NodeId(2));
        let unrelated = PackingNodeRef::Node(NodeId(3));
        let mut marks = ExceptionMarks::new(graph.nodes.len());
        let mut scratch = ExceptionScratch::default();

        for limit in 0..=6 {
            let generation = limit as u32 + 1;
            let mut legacy =
                limits::WorkGuard::new(Some(&PackingContext), "exceptions", limit).unwrap();
            let mut stable =
                limits::WorkGuard::new(Some(&PackingContext), "exceptions", limit).unwrap();
            let expected = exceptions(&graph, inner, &mut legacy);
            let actual = collect_exceptions(
                &graph,
                inner,
                &mut scratch,
                &mut marks,
                generation,
                &mut stable,
            );
            assert_eq!(legacy.used(), stable.used());
            match expected {
                Ok(expected) => {
                    actual.unwrap();
                    assert_eq!(expected, BTreeSet::from([outer, child]));
                    assert!(marks.contains(outer, generation));
                    assert!(marks.contains(child, generation));
                    assert!(!marks.contains(unrelated, generation));
                }
                Err(error) => {
                    assert!(limit < 6);
                    assert_eq!(actual.unwrap_err().to_string(), error.to_string());
                    // A validation returns on failure and discards its scratch.
                    scratch = ExceptionScratch::default();
                }
            }
        }
    }

    #[test]
    fn spacing_preserves_incident_snapshot_and_charges_before_validation() {
        struct ClearIncidentOnPoll {
            header: SharedEdgeSlice,
            polls: Cell<usize>,
        }
        impl limits::Context for ClearIncidentOnPoll {
            fn done(&self) -> Option<bool> {
                None
            }

            fn error(&self) -> Option<limits::ContextError> {
                self.polls.set(self.polls.get() + 1);
                if self.polls.get() == 2 {
                    self.header.write_capacity_slot(0, None).unwrap();
                }
                None
            }
        }

        let input = crate::internal::graphjson::graphjson_to_graph(
            br#"{
                "nodes": [
                    {"id":1,"width":20,"height":20,"topLeft":{"x":0,"y":0},"shapeType":"Square"},
                    {"id":2,"width":20,"height":20,"topLeft":{"x":50,"y":0},"shapeType":"Square"}
                ],
                "edges": [{"id":-1,"from":1,"to":2,"minWidth":80,"minHeight":80}],
                "containers": {"0":[1,2]}
            }"#,
        )
        .unwrap();
        let graph = ArenaGraph::from_input(&input);
        let a = PackingNodeRef::Node(NodeId(0));
        let b = PackingNodeRef::Node(NodeId(1));
        let context = ClearIncidentOnPoll {
            header: graph.nodes[0].edges.header(),
            polls: Cell::new(0),
        };
        let mut guard = limits::WorkGuard::new(Some(&context), "spacing", 100).unwrap();
        guard.steps(63).unwrap();
        assert_eq!(delta(&graph, a, b, &mut guard).unwrap(), 80.0);
        assert_eq!(guard.used(), 64);
        assert_eq!(context.header.get(0), Some(None));

        let mut guard = limits::WorkGuard::new(Some(&PackingContext), "spacing", 0).unwrap();
        assert!(matches!(
            delta(&graph, a, b, &mut guard),
            Err(limits::Error::Limit { .. })
        ));
        assert_eq!(guard.used(), 1);
        let mut guard = limits::WorkGuard::new(Some(&PackingContext), "spacing", 1).unwrap();
        assert!(matches!(
            delta(&graph, a, b, &mut guard),
            Err(limits::Error::Invalid(_))
        ));
        assert_eq!(guard.used(), 1);
    }

    #[test]
    fn containment_reads_container_position_after_work_poll() {
        struct MoveOnPoll {
            point: SharedOwnerPoint,
            polls: Cell<usize>,
        }
        impl limits::Context for MoveOnPoll {
            fn done(&self) -> Option<bool> {
                None
            }

            fn error(&self) -> Option<limits::ContextError> {
                self.polls.set(self.polls.get() + 1);
                if self.polls.get() == 2 {
                    self.point.set(Point { x: 40.0, y: 40.0 });
                }
                None
            }
        }

        let input = crate::internal::graphjson::graphjson_to_graph(
            br#"{
                "nodes": [
                    {"id":1,"width":100,"height":100,"topLeft":{"x":0,"y":0},"shapeType":"Square"},
                    {"id":2,"width":20,"height":20,"topLeft":{"x":30,"y":30},"shapeType":"Square"}
                ],
                "edges": [],
                "containers": {"0":[1],"1":[2]},
                "clusters": {}
            }"#,
        )
        .unwrap();
        let mut graph = ArenaGraph::from_input(&input);
        let container = NodeId(0);
        graph.initialize_shared_topology();
        graph.materialize_owner_node_point(container).unwrap();
        let context = MoveOnPoll {
            point: graph
                .owner_node_point(container)
                .unwrap()
                .shared_point()
                .unwrap(),
            polls: Cell::new(0),
        };
        let mut guard = limits::WorkGuard::new(Some(&context), "containment", 100).unwrap();
        // The entry check charges unit 63. The visit to the child polls at 64.
        guard.steps(62).unwrap();
        assert!(standalone_bad_state(&graph, PackingNodeRef::Node(container), &mut guard).unwrap());
        assert_eq!(guard.used(), 64);
    }
}
