// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! The owning-graph inventory in layoutgraph/topology_preflight.go.
//!
//! This reads actual nullable headers and record handles. Its entry point
//! requires an owning graph view; constructing that view is a caller operation,
//! not a validation-time reconstruction of source identities or capacities.

use super::*;
use crate::internal::limits::{self, Error, WorkGuard};

#[cfg(feature = "diagnostic-traces")]
#[path = "topology_preflight_probe.rs"]
mod probe;

#[cfg(test)]
#[path = "topology_preflight_tests.rs"]
mod tests;

const MAX_REFERENCES: usize = 1_000_000;
const MAX_NODES: usize = 10_000;
const MAX_EDGES: usize = 50_000;
const MAX_POINTS: usize = 1_000_000;
const MAX_DEPTH: usize = 256;

fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}
#[cold]
#[inline(never)]
fn nil(kind: &str) -> Error {
    invalid(format!("TALA engine topology contains nil {kind}"))
}

#[cold]
#[inline(never)]
fn reference_limit() -> Error {
    invalid(format!(
        "TALA engine topology references exceed limit {MAX_REFERENCES}"
    ))
}

#[cold]
#[inline(never)]
fn unique_limit(kind: &str, limit: usize) -> Error {
    invalid(format!(
        "TALA engine unique {kind} count exceeds limit {limit}"
    ))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Ord, PartialOrd)]
enum Entity {
    Node(NodeId),
    Edge(EdgeId),
    Group(OwnerGroupId),
    Tree(OwnerTreeId),
    Abduction(OwnerAbductionId),
    Herd(NodeId),
    Hierarchy(NodeId),
}
impl Entity {
    #[inline]
    fn queue(self) -> usize {
        match self {
            Self::Node(_) => 0,
            Self::Edge(_) => 1,
            Self::Group(g) => match g.kind() {
                OwnerGroupKind::Cluster => 2,
                OwnerGroupKind::Sequence => 3,
            },
            Self::Tree(_) => 4,
            Self::Abduction(_) => 5,
            Self::Herd(_) => 6,
            Self::Hierarchy(_) => 7,
        }
    }
}

/// layoutgraph's preflightSlot hint: the inventory of one arena's nodes (or
/// edges) in first-reached order. `slots[index]` names the entity's position
/// in `order` while it is a member. Values left by earlier validations, of
/// this or any other arena, are harmless: a hit is confirmed against `order`.
/// Membership therefore costs the inventory, not the arena.
#[derive(Default)]
struct SlotInventory {
    slots: Vec<u32>,
    order: Vec<u32>,
}
impl SlotInventory {
    fn reset(&mut self, slots: usize) {
        self.order.clear();
        if self.slots.len() < slots {
            self.slots.resize(slots, u32::MAX);
        }
    }
    #[inline]
    fn slot(&self, index: usize) -> Option<usize> {
        let slot = *self.slots.get(index)? as usize;
        (self.order.get(slot) == Some(&(index as u32))).then_some(slot)
    }
    #[inline]
    fn contains(&self, index: usize) -> bool {
        self.slot(index).is_some()
    }
    /// Adds a non-member.
    fn insert(&mut self, index: usize) {
        if index >= self.slots.len() {
            self.slots.resize(index + 1, u32::MAX);
        }
        self.slots[index] = self.order.len() as u32;
        self.order.push(index as u32);
    }
    fn len(&self) -> usize {
        self.order.len()
    }
}

/// Per-node marks for the parent and descendant walks, indexed by inventory
/// slot (layoutgraph's parentRelationScratch), with a map for any node
/// outside the inventory. Absent entries read as zero.
#[derive(Default)]
struct SlotMarks<T> {
    values: Vec<T>,
    extra: IdHashMap<u32, T>,
}
impl<T: Copy + Default> SlotMarks<T> {
    fn reset(&mut self, slots: usize) {
        self.values.clear();
        self.values.resize(slots, T::default());
        self.extra.clear();
    }
    #[inline]
    fn get(&self, slot: Option<usize>, index: u32) -> T {
        match slot {
            Some(slot) => self.values[slot],
            None => self.extra.get(&index).copied().unwrap_or_default(),
        }
    }
    #[inline]
    fn set(&mut self, slot: Option<usize>, index: u32, value: T) {
        match slot {
            Some(slot) => self.values[slot] = value,
            None => self.set_extra(index, value),
        }
    }

    #[cold]
    #[inline(never)]
    fn set_extra(&mut self, index: u32, value: T) {
        self.extra.insert(index, value);
    }
}

/// One descendant-walk frame: its children are `children[begin..end]` of the
/// walk's flat child buffer, popped with the frame.
struct DescendantFrame {
    node: Option<NodeId>,
    begin: usize,
    end: usize,
    next: usize,
}

/// Preflight's working storage, kept per thread because layout stages
/// validate their (sub)graphs thousands of times per layout
/// (layoutgraph.preflightScratchPool). Everything is emptied before use.
#[derive(Default)]
struct PreflightScratch {
    seen: [IdHashSet<Entity>; 8],
    nodes: SlotInventory,
    edges: SlotInventory,
    queues: [VecDeque<Entity>; 8],
    herd_allocations: IdHashSet<usize>,
    hierarchy_allocations: IdHashSet<usize>,
    sorted_nodes: Vec<NodeId>,
    state: SlotMarks<u8>,
    depths: SlotMarks<usize>,
    path: Vec<NodeId>,
    children: Vec<NodeId>,
    stack: Vec<DescendantFrame>,
}
impl PreflightScratch {
    fn reset(&mut self, nodes: usize, edges: usize) {
        for set in &mut self.seen {
            set.clear();
        }
        for queue in &mut self.queues {
            queue.clear();
        }
        self.nodes.reset(nodes);
        self.edges.reset(edges);
        self.herd_allocations.clear();
        self.hierarchy_allocations.clear();
        self.sorted_nodes.clear();
        self.path.clear();
        self.children.clear();
        self.stack.clear();
    }
    /// Whether the scratch is small enough to keep (MAX_NODES bounds the
    /// node inventory; hints for huge arenas are not retained).
    fn retainable(&self) -> bool {
        self.nodes.slots.len() <= 4 * MAX_EDGES && self.edges.slots.len() <= 4 * MAX_EDGES
    }
}

thread_local! {
    static PREFLIGHT_SCRATCH: std::cell::Cell<Option<Box<PreflightScratch>>> =
        const { std::cell::Cell::new(None) };
}

fn group_labels(kind: OwnerGroupKind) -> [&'static str; 8] {
    match kind {
        OwnerGroupKind::Cluster => [
            "cluster vessel key",
            "cluster record",
            "cluster vessel",
            "cluster container",
            "cluster nodes",
            "cluster node",
            "cluster edge abductions",
            "cluster edge abduction",
        ],
        OwnerGroupKind::Sequence => [
            "sequence vessel key",
            "sequence record",
            "sequence vessel",
            "sequence container",
            "sequence nodes",
            "sequence node",
            "sequence edge abductions",
            "sequence edge abduction",
        ],
    }
}

struct Preflight<'a, 'b> {
    graph: &'a ArenaGraph,
    receiver: OwnerGraphId,
    guard: &'a mut WorkGuard<'b>,
    references: usize,
    points: usize,
    // Membership only; the walks that iterate a set sort it first. Nodes and
    // edges (queues 0 and 1) use the slot inventories instead.
    scratch: Box<PreflightScratch>,
}
impl<'a, 'b> Preflight<'a, 'b> {
    #[inline]
    fn queue(&mut self, entity: Option<Entity>, required: bool, kind: &str) -> Result<(), Error> {
        let Some(entity) = entity else {
            return if required { Err(nil(kind)) } else { Ok(()) };
        };
        if self.references >= MAX_REFERENCES {
            return Err(reference_limit());
        }
        self.references += 1;
        self.guard.step()?;
        let index = entity.queue();
        let seen = match entity {
            Entity::Node(node) => self.scratch.nodes.contains(node.0 as usize),
            Entity::Edge(edge) => self.scratch.edges.contains(edge.0 as usize),
            _ => self.scratch.seen[index].contains(&entity),
        };
        if seen {
            return Ok(());
        }
        if index == 0 && self.scratch.nodes.len() >= MAX_NODES {
            return Err(unique_limit("node", MAX_NODES));
        }
        if index == 1 && self.scratch.edges.len() >= MAX_EDGES {
            return Err(unique_limit("edge", MAX_EDGES));
        }
        // A HerdAssignment may be shared by several Node.HerdAssignment fields.
        // The node handle locates the record; the actual allocation de-duplicates it.
        if let Entity::Herd(node) = entity {
            if let Some(Some(herd)) = self.graph.shared_topology.node_herds.get(&node) {
                if !self.scratch.herd_allocations.insert(herd.allocation_key()) {
                    return Ok(());
                }
            }
        }
        if let Entity::Hierarchy(node) = entity {
            let hierarchy = self
                .graph
                .owner_node_hierarchy(node)
                .map_err(|error| invalid(error.to_string()))?
                .expect("queued hierarchy");
            if !self
                .scratch
                .hierarchy_allocations
                .insert(hierarchy.allocation_key())
            {
                return Ok(());
            }
        }
        match entity {
            Entity::Node(node) => self.scratch.nodes.insert(node.0 as usize),
            Entity::Edge(edge) => self.scratch.edges.insert(edge.0 as usize),
            _ => {
                self.scratch.seen[index].insert(entity);
            }
        }
        self.scratch.queues[index].push_back(entity);
        Ok(())
    }
    /// One seen set in its former BTreeSet order.
    fn sorted_seen(&self, index: usize) -> Vec<Entity> {
        debug_assert!(index > 1, "nodes and edges use sorted_seen_nodes");
        let mut entities = self.scratch.seen[index].iter().copied().collect::<Vec<_>>();
        entities.sort_unstable();
        entities
    }
    /// Fills `scratch.sorted_nodes` with the seen nodes in ascending handle
    /// order (the former sorted order).
    fn sort_seen_nodes(&mut self) {
        let scratch = &mut *self.scratch;
        scratch.sorted_nodes.clear();
        scratch
            .sorted_nodes
            .extend(scratch.nodes.order.iter().map(|&index| NodeId(index)));
        scratch.sorted_nodes.sort_unstable();
    }
    /// A node's inventory slot (None outside the inventory).
    fn node_slot(&self, node: NodeId) -> Option<usize> {
        self.scratch.nodes.slot(node.0 as usize)
    }
    /// `queue` for a node. Most references name a node already in the
    /// inventory: that case (count the reference, charge its unit, stop)
    /// runs inline, with the same checks in the same order.
    #[inline]
    fn node(&mut self, node: Option<NodeId>, required: bool, kind: &str) -> Result<(), Error> {
        if let Some(id) = node
            && self.references < MAX_REFERENCES
            && self.scratch.nodes.contains(id.0 as usize)
        {
            self.references += 1;
            return self.guard.step();
        }
        self.queue(node.map(Entity::Node), required, kind)
    }
    /// `queue` for an edge, with the same inline already-seen case.
    #[inline]
    fn edge(&mut self, edge: Option<EdgeId>, required: bool, kind: &str) -> Result<(), Error> {
        if let Some(id) = edge
            && self.references < MAX_REFERENCES
            && self.scratch.edges.contains(id.0 as usize)
        {
            self.references += 1;
            return self.guard.step();
        }
        self.queue(edge.map(Entity::Edge), required, kind)
    }
    fn spare(&mut self, kind: &str, len: usize, cap: usize) -> Result<(), Error> {
        let Some(spare) = cap.checked_sub(len) else {
            return Err(invalid(format!(
                "TALA engine {kind} has invalid slice capacity"
            )));
        };
        if spare > MAX_REFERENCES - self.references {
            return Err(invalid(format!(
                "TALA engine topology references exceed limit {MAX_REFERENCES}"
            )));
        }
        self.references += spare;
        self.guard.check()
    }
    fn nodes(
        &mut self,
        header: &SharedNodeSlice,
        capacity_kind: &str,
        kind: &str,
    ) -> Result<(), Error> {
        self.spare(capacity_kind, header.len(), header.capacity())?;
        for node in header.borrowed_slots() {
            self.node(node, true, kind)?;
        }
        Ok(())
    }
    fn endpoints(&self, edge: EdgeId) -> (Option<NodeId>, Option<NodeId>) {
        (
            self.graph
                .owner_edge_endpoint(edge, false)
                .expect("owning edge"),
            self.graph
                .owner_edge_endpoint(edge, true)
                .expect("owning edge"),
        )
    }
    fn view(&self) -> &OwnerGraphView {
        self.graph
            .owner_graph_view(self.receiver)
            .expect("validated owning graph")
    }
    fn inventory_roots(&mut self) -> Result<(), Error> {
        let nodes = self.view().nodes.header();
        self.spare("graph nodes", nodes.len(), nodes.capacity())?;
        for (index, node) in nodes.borrowed_slots().enumerate() {
            if node.is_none() {
                return Err(invalid(format!("graph node at index {index} is nil")));
            }
            self.node(node, true, "graph node")?;
        }
        let edges = self
            .graph
            .owner_graph_edge_header(self.receiver)
            .map_err(|e| invalid(e.to_string()))?;
        self.spare("graph edges", edges.len(), edges.capacity())?;
        for (index, edge) in edges.slice.borrowed_slots().enumerate() {
            let Some(edge) = edge else {
                return Err(invalid(format!("graph edge at index {index} is nil")));
            };
            let (from, to) = self.endpoints(edge);
            if from.is_none() || to.is_none() {
                return Err(invalid(format!(
                    "graph edge {} has unplaced or missing endpoints",
                    self.graph.edge_records[edge.0 as usize].tala_id
                )));
            }
            self.edge(Some(edge), true, "graph edge")?;
        }
        for (container, children) in self.graph.containers.share_map().entries() {
            self.node(container, false, "container key")?;
            self.nodes(&children, "container children", "container child")?;
        }
        for kind in [OwnerGroupKind::Cluster, OwnerGroupKind::Sequence] {
            let labels = group_labels(kind);
            let entries = match kind {
                OwnerGroupKind::Cluster => self.view().clusters.entries(),
                OwnerGroupKind::Sequence => self.view().sequences.entries(),
            };
            for (vessel, group) in entries {
                self.node(vessel, true, labels[0])?;
                self.queue(group.map(Entity::Group), true, labels[1])?;
            }
        }
        for (root, roots) in self.view().tree_roots.entries() {
            self.node(root, false, "tree root key")?;
            self.spare("tree roots", roots.len(), roots.capacity())?;
            for index in 0..roots.len() {
                self.queue(
                    roots.get(index).flatten().map(Entity::Tree),
                    true,
                    "tree root",
                )?;
            }
        }
        let mut aliases = Vec::new();
        self.view().node_to_tree.validate_entries(|node, tree| {
            aliases.push((node, tree));
            Ok::<_, Error>(())
        })?;
        for (node, tree) in aliases {
            self.node(node, true, "node-to-tree key")?;
            self.queue(tree.map(Entity::Tree), true, "node-to-tree value")?;
        }
        // Hubs and common-sibling raw storage are installed on the owning view.
        // They are never synthesized from a numerical Vec's final length.
        {
            let hubs = self.view().hubs.header();
            for (hub, spokes) in hubs.entries() {
                self.node(hub, true, "hub key")?;
                self.nodes(&spokes, "hub spokes", "hub spoke")?;
            }
        }
        for key in self.graph.owner_preflight_direction_keys(self.receiver) {
            self.node(key, false, "direction key")?;
        }
        {
            let siblings = self.view().common_uncle_siblings.header();
            for (node, siblings) in siblings.entries() {
                self.node(node, true, "common-sibling key")?;
                self.nodes(&siblings, "common siblings", "common sibling")?;
            }
        }
        Ok(())
    }
    fn inventory(&mut self) -> Result<(), Error> {
        self.inventory_roots()?;
        while let Some(entity) = self.scratch.queues.iter_mut().find_map(VecDeque::pop_front) {
            match entity {
                Entity::Node(id) => {
                    let node = &self.graph.nodes[id.0 as usize];
                    self.node(node.container, false, "node container")?;
                    let edges = self
                        .graph
                        .owner_node_incident_header(id)
                        .map_err(|e| invalid(e.to_string()))?;
                    self.spare("node edges", edges.len(), edges.capacity())?;
                    for edge in edges.slice.borrowed_slots() {
                        self.edge(edge, true, "node edge")?;
                    }
                    node.nears
                        .try_for_each_raw_key(|near| self.node(near, true, "near node"))?;
                    if let Some(requirements) = self
                        .graph
                        .shared_topology
                        .long_distance_requirements
                        .get(&id)
                    {
                        for neighbor in requirements.raw_keys() {
                            self.node(neighbor, true, "long-distance neighbor requirement key")?;
                        }
                    }
                    for (kind, label) in [
                        (OwnerGroupKind::Cluster, "node cluster"),
                        (OwnerGroupKind::Sequence, "node sequence"),
                    ] {
                        let group = self
                            .graph
                            .owner_node_group_id(id, kind)
                            .map_err(|e| invalid(e.to_string()))?;
                        self.queue(group.map(Entity::Group), false, label)?;
                    }
                    self.queue(
                        self.graph
                            .has_herd_assignment(id)
                            .then_some(Entity::Herd(id)),
                        false,
                        "node herd assignment",
                    )?;
                    let hierarchy = self
                        .graph
                        .owner_node_hierarchy(id)
                        .map_err(|error| invalid(error.to_string()))?;
                    self.queue(
                        hierarchy.map(|_| Entity::Hierarchy(id)),
                        false,
                        "node hierarchy",
                    )?;
                }
                Entity::Edge(id) => {
                    let (from, to) = self.endpoints(id);
                    self.node(from, true, "edge source")?;
                    self.node(to, true, "edge target")?;
                    let route = &self.graph.edge_records[id.0 as usize].route;
                    if route.capacity() > MAX_POINTS - self.points {
                        return Err(invalid(format!(
                            "TALA engine route point count exceeds limit {MAX_POINTS}"
                        )));
                    }
                    self.points += route.capacity();
                    let route_header = route.header();
                    for point in route_header.borrowed_slots() {
                        if point.is_none() {
                            return Err(nil("edge route point"));
                        }
                        self.guard.step()?;
                    }
                }
                Entity::Group(id) => {
                    let group = self.graph.owner_group(id).expect("owning group");
                    let fields = group.fields();
                    let labels = group_labels(id.kind());
                    self.node(fields.vessel, true, labels[2])?;
                    self.node(fields.container, false, labels[3])?;
                    self.nodes(&fields.nodes, labels[4], labels[5])?;
                    let abductions = match id.kind() {
                        OwnerGroupKind::Cluster => group.policy().edge_abductions,
                        OwnerGroupKind::Sequence => group.sequence_abductions(),
                    };
                    let (len, cap) = abductions
                        .as_ref()
                        .map_or((0, 0), |h| (h.len(), h.capacity()));
                    self.spare(labels[6], len, cap)?;
                    if let Some(abductions) = abductions {
                        for index in 0..len {
                            self.queue(
                                abductions.get(index).flatten().map(Entity::Abduction),
                                true,
                                labels[7],
                            )?;
                        }
                    }
                }
                Entity::Tree(id) => {
                    let tree = self.graph.owner_tree(id).expect("owning tree").fields();
                    self.node(tree.node, true, "tree node")?;
                    self.queue(tree.parent.map(Entity::Tree), false, "tree parent")?;
                    self.edge(tree.sentinel_edge, false, "tree sentinel edge")?;
                    self.spare(
                        "tree children",
                        tree.children.len(),
                        tree.children.capacity(),
                    )?;
                    for index in 0..tree.children.len() {
                        self.queue(
                            tree.children.get(index).flatten().map(Entity::Tree),
                            true,
                            "tree child",
                        )?;
                    }
                }
                Entity::Abduction(id) => {
                    let record = self
                        .graph
                        .owner_edge_abduction(id)
                        .expect("owning abduction");
                    self.edge(record.source_edge, true, "abducted edge")?;
                    for (node, kind) in [
                        (record.originally_from, "abduction original source"),
                        (record.originally_to, "abduction original target"),
                        (record.current_from, "abduction current source"),
                        (record.current_to, "abduction current target"),
                    ] {
                        self.node(node, false, kind)?;
                    }
                }
                Entity::Herd(id) => {
                    if let Some(Some(herd)) = self.graph.shared_topology.node_herds.get(&id) {
                        let fields = herd.fields.read().expect("herd read").clone();
                        for (keys, kind) in [
                            (fields.opposite_side.keys(), "opposite-side herd node"),
                            (fields.same_side.keys(), "same-side herd node"),
                        ] {
                            for node in keys {
                                self.node(node, true, kind)?;
                            }
                        }
                    } else if let Some(herd) = &self.graph.nodes[id.0 as usize].herd_assignment {
                        for (keys, kind) in [
                            (&herd.opposite_side_paired, "opposite-side herd node"),
                            (&herd.same_side_paired, "same-side herd node"),
                        ] {
                            for node in keys {
                                self.node(
                                    (*node >= 0).then_some(NodeId(*node as u32)),
                                    true,
                                    kind,
                                )?;
                            }
                        }
                    }
                }
                Entity::Hierarchy(id) => {
                    let hierarchy = self
                        .graph
                        .owner_node_hierarchy(id)
                        .map_err(|error| invalid(error.to_string()))?
                        .expect("inventoried hierarchy");
                    let fields = self
                        .graph
                        .owner_hierarchy_fields(&hierarchy)
                        .map_err(|error| invalid(error.to_string()))?;
                    for (node, _) in fields.levels.entries() {
                        self.node(node, true, "hierarchy level node")?;
                    }
                }
            }
        }
        Ok(())
    }
}

impl Preflight<'_, '_> {
    fn parent(&self, node: NodeId, relation: usize) -> Option<NodeId> {
        let record = &self.graph.nodes[node.0 as usize];
        if relation == 0 {
            return record.container;
        }
        if relation == 2 && record.container.is_some() {
            return record.container;
        }
        for kind in [OwnerGroupKind::Cluster, OwnerGroupKind::Sequence] {
            if let Some(group) = self
                .graph
                .owner_node_group_id(node, kind)
                .expect("inventoried node group")
            {
                let fields = self
                    .graph
                    .owner_group(group)
                    .expect("inventoried group")
                    .read_fields();
                if relation == 2 {
                    return fields.vessel;
                }
                // Source Group.isActive reads Vessel.Graph; deactivated groups
                // still retain their vessel and member pointers.
                if let Some(vessel) = fields.vessel {
                    if self.graph.topology_node_owner(vessel).is_some() {
                        return self.graph.nodes[vessel.0 as usize].container;
                    }
                }
            }
        }
        record.container
    }
    fn parents(&mut self) -> Result<(), Error> {
        self.sort_seen_nodes();
        let mut nodes = std::mem::take(&mut self.scratch.sorted_nodes);
        let result = self.parent_relations(&nodes);
        nodes.clear();
        self.scratch.sorted_nodes = nodes;
        result
    }
    fn parent_relations(&mut self, nodes: &[NodeId]) -> Result<(), Error> {
        let slots = self.scratch.nodes.len();
        let mut state = std::mem::take(&mut self.scratch.state);
        let mut depths = std::mem::take(&mut self.scratch.depths);
        let mut path = std::mem::take(&mut self.scratch.path);
        let result = (|| {
            for (relation, name) in [
                (0, "container parent"),
                (1, "effective container parent"),
                (2, "ancestry parent"),
            ] {
                state.reset(slots);
                depths.reset(slots);
                for &node in nodes {
                    if state.get(self.node_slot(node), node.0) == 2 {
                        continue;
                    }
                    path.clear();
                    let mut current = Some(node);
                    while let Some(node) = current {
                        let slot = self.node_slot(node);
                        if state.get(slot, node.0) != 0 {
                            break;
                        }
                        self.guard.step()?;
                        state.set(slot, node.0, 1);
                        path.push(node);
                        current = self.parent(node, relation);
                    }
                    if let Some(node) = current {
                        if state.get(self.node_slot(node), node.0) == 1 {
                            return Err(invalid(format!(
                                "TALA engine {name} cycle detected at node {}",
                                self.graph.nodes[node.0 as usize].tala_id
                            )));
                        }
                    }
                    let mut depth =
                        current.map_or(0, |node| depths.get(self.node_slot(node), node.0));
                    for &node in path.iter().rev() {
                        depth += 1;
                        if depth > MAX_DEPTH {
                            return Err(invalid(format!(
                                "TALA engine {name} depth exceeds limit {MAX_DEPTH}"
                            )));
                        }
                        let slot = self.node_slot(node);
                        depths.set(slot, node.0, depth);
                        state.set(slot, node.0, 2);
                    }
                }
            }
            Ok(())
        })();
        self.scratch.state = state;
        self.scratch.depths = depths;
        path.clear();
        self.scratch.path = path;
        result
    }
    /// Appends the descendant walk's children of `node` to `children`.
    fn descendant_children(
        &self,
        node: Option<NodeId>,
        children: &mut Vec<NodeId>,
    ) -> Result<(), Error> {
        if node.is_none() || node.is_some_and(|id| self.graph.nodes[id.0 as usize].is_container) {
            self.graph.containers.with_header_entry(&node, |header| {
                if let Some(header) = header {
                    header.for_each_node(|child| children.push(child));
                }
            });
        }
        if let Some(node) = node {
            if self.graph.owner_is_cluster_vessel(node) {
                let Some(Some(group)) = self.view().clusters.get(Some(node)) else {
                    return Err(invalid(format!(
                        "TALA engine cluster vessel {} has no cluster record",
                        self.graph.nodes[node.0 as usize].tala_id
                    )));
                };
                self.graph
                    .owner_group(group)
                    .expect("owning cluster")
                    .read_fields()
                    .nodes
                    .for_each_node(|child| children.push(child));
            }
        }
        if let Some(group) = self.view().sequences.get(node) {
            let group = group.ok_or_else(|| nil("sequence record"))?;
            self.graph
                .owner_group(group)
                .expect("owning sequence")
                .read_fields()
                .nodes
                .for_each_node(|child| children.push(child));
        }
        Ok(())
    }
    fn descendants(&mut self) -> Result<(), Error> {
        self.sort_seen_nodes();
        let starts = std::mem::take(&mut self.scratch.sorted_nodes);
        let mut color = std::mem::take(&mut self.scratch.state);
        let mut heights = std::mem::take(&mut self.scratch.depths);
        let mut children = std::mem::take(&mut self.scratch.children);
        let mut stack = std::mem::take(&mut self.scratch.stack);
        // The root container (None) uses the slot after the inventory.
        let root = self.scratch.nodes.len();
        color.reset(root + 1);
        heights.reset(root + 1);
        let result = (|| {
            let slot = |this: &Self, node: Option<NodeId>| match node {
                None => (Some(root), u32::MAX),
                Some(node) => (this.node_slot(node), node.0),
            };
            let root_start = self.graph.containers.contains_key(&None).then_some(None);
            for start in root_start
                .into_iter()
                .chain(starts.iter().map(|&node| Some(node)))
            {
                let (start_slot, start_index) = slot(self, start);
                if color.get(start_slot, start_index) != 0 {
                    continue;
                }
                children.clear();
                stack.clear();
                self.descendant_children(start, &mut children)?;
                color.set(start_slot, start_index, 1);
                stack.push(DescendantFrame {
                    node: start,
                    begin: 0,
                    end: children.len(),
                    next: 0,
                });
                while let Some(frame) = stack.last_mut() {
                    if frame.next == frame.end {
                        let own = usize::from(frame.node.is_some());
                        let height = children[frame.begin..frame.end]
                            .iter()
                            .map(|&child| own + heights.get(self.node_slot(child), child.0))
                            .max()
                            .unwrap_or(own);
                        if height > MAX_DEPTH {
                            return Err(invalid(format!(
                                "TALA engine descendant depth exceeds limit {MAX_DEPTH}"
                            )));
                        }
                        let (frame_slot, frame_index) = slot(self, frame.node);
                        heights.set(frame_slot, frame_index, height);
                        color.set(frame_slot, frame_index, 2);
                        children.truncate(frame.begin);
                        stack.pop();
                        continue;
                    }
                    let child = children[frame.next];
                    frame.next += 1;
                    self.guard.step()?;
                    let child_slot = self.node_slot(child);
                    match color.get(child_slot, child.0) {
                        1 => {
                            return Err(invalid(format!(
                                "TALA engine descendant cycle detected at node {}",
                                self.graph.nodes[child.0 as usize].tala_id
                            )));
                        }
                        0 => {
                            let begin = children.len();
                            self.descendant_children(Some(child), &mut children)?;
                            color.set(child_slot, child.0, 1);
                            stack.push(DescendantFrame {
                                node: Some(child),
                                begin,
                                end: children.len(),
                                next: begin,
                            });
                        }
                        _ => {}
                    }
                }
            }
            Ok(())
        })();
        let scratch = &mut *self.scratch;
        scratch.sorted_nodes = starts;
        scratch.state = color;
        scratch.depths = heights;
        children.clear();
        scratch.children = children;
        stack.clear();
        scratch.stack = stack;
        result
    }
    fn tree_fields(&self, tree: OwnerTreeId) -> super::super::owner_tree_map::OwnerTreeFields {
        self.graph
            .owner_tree(tree)
            .expect("inventoried tree")
            .fields()
    }
    fn trees(&mut self) -> Result<(), Error> {
        let trees = self
            .sorted_seen(4)
            .into_iter()
            .map(|entity| match entity {
                Entity::Tree(tree) => tree,
                _ => unreachable!(),
            })
            .collect::<Vec<_>>();
        let mut color = IdHashMap::<OwnerTreeId, u8>::default();
        let mut heights = IdHashMap::<OwnerTreeId, usize>::default();
        for &start in &trees {
            if color.get(&start).copied().unwrap_or(0) != 0 {
                continue;
            }
            color.insert(start, 1);
            let mut stack = vec![(start, 0)];
            while let Some(&(tree, index)) = stack.last() {
                let record = self.graph.owner_tree(tree).expect("inventoried tree");
                let fields = record.read_fields();
                if index >= fields.children.len() {
                    let height = (0..fields.children.len())
                        .map(|i| {
                            1 + heights
                                .get(
                                    &fields
                                        .children
                                        .get(i)
                                        .flatten()
                                        .expect("validated tree child"),
                                )
                                .copied()
                                .unwrap_or(0)
                        })
                        .max()
                        .unwrap_or(1);
                    if height > MAX_DEPTH {
                        return Err(invalid(format!(
                            "TALA engine tree depth exceeds limit {MAX_DEPTH}"
                        )));
                    }
                    heights.insert(tree, height);
                    color.insert(tree, 2);
                    stack.pop();
                    continue;
                }
                stack.last_mut().unwrap().1 += 1;
                let child = fields
                    .children
                    .get(index)
                    .flatten()
                    .expect("validated tree child");
                drop(fields);
                self.guard.step()?;
                match color.get(&child).copied().unwrap_or(0) {
                    1 => return Err(invalid("TALA engine tree child cycle detected")),
                    0 => {
                        color.insert(child, 1);
                        stack.push((child, 0));
                    }
                    _ => {}
                }
            }
        }
        let mut state = BTreeMap::<OwnerTreeId, u8>::new();
        let mut depths = BTreeMap::<OwnerTreeId, usize>::new();
        for start in trees {
            if state.get(&start) == Some(&2) {
                continue;
            }
            let mut current = Some(start);
            let mut path = Vec::new();
            while let Some(tree) = current {
                if state.get(&tree).copied().unwrap_or(0) != 0 {
                    break;
                }
                self.guard.step()?;
                state.insert(tree, 1);
                path.push(tree);
                current = self
                    .graph
                    .owner_tree(tree)
                    .expect("inventoried tree")
                    .read_fields()
                    .parent;
            }
            if current.is_some_and(|tree| state.get(&tree) == Some(&1)) {
                return Err(invalid("TALA engine tree parent cycle detected"));
            }
            let mut depth = current
                .and_then(|tree| depths.get(&tree).copied())
                .unwrap_or(0);
            for tree in path.into_iter().rev() {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err(invalid(format!(
                        "TALA engine tree depth exceeds limit {MAX_DEPTH}"
                    )));
                }
                depths.insert(tree, depth);
                state.insert(tree, 2);
            }
        }
        let mut owned = BTreeMap::<OwnerTreeId, Option<OwnerTreeId>>::new();
        let mut by_node = BTreeMap::<NodeId, OwnerTreeId>::new();
        for (_, roots) in self.view().tree_roots.entries() {
            for index in 0..roots.len() {
                let root = roots.get(index).flatten().expect("validated root");
                let mut stack = vec![(root, None)];
                while let Some((tree, parent)) = stack.pop() {
                    self.guard.step()?;
                    if let Some(previous) = owned.get(&tree) {
                        return Err(invalid(if parent.is_none() {
                            "TALA engine tree is listed as more than one root"
                        } else if *previous == parent {
                            "TALA engine tree is repeated under one parent"
                        } else {
                            "TALA engine tree is shared by multiple parents"
                        }));
                    }
                    owned.insert(tree, parent);
                    let fields = self.tree_fields(tree);
                    let node = fields.node.expect("validated tree node");
                    if by_node.get(&node).is_some_and(|previous| *previous != tree) {
                        return Err(invalid(format!(
                            "TALA engine node {} is owned by multiple trees",
                            self.graph.nodes[node.0 as usize].tala_id
                        )));
                    }
                    by_node.insert(node, tree);
                    for index in (0..fields.children.len()).rev() {
                        let child = fields
                            .children
                            .get(index)
                            .flatten()
                            .expect("validated tree child");
                        if self.tree_fields(child).parent != Some(tree) {
                            return Err(invalid(
                                "TALA engine tree child has an inconsistent parent",
                            ));
                        }
                        stack.push((child, Some(tree)));
                    }
                }
            }
        }
        for (_, roots) in self.view().tree_roots.entries() {
            for index in 0..roots.len() {
                let root = roots.get(index).flatten().expect("validated root");
                let Some(parent) = self.tree_fields(root).parent else {
                    continue;
                };
                if owned.contains_key(&parent) {
                    return Err(invalid(
                        "TALA engine tree root also has an installed parent",
                    ));
                }
                let children = self.tree_fields(parent).children;
                let mut occurrences = 0;
                for index in 0..children.len() {
                    self.guard.step()?;
                    occurrences += usize::from(children.get(index).flatten() == Some(root));
                }
                if occurrences != 1 {
                    return Err(invalid(
                        "TALA engine tree root has an inconsistent placement parent",
                    ));
                }
            }
        }
        let mut aliases = Vec::new();
        self.view().node_to_tree.validate_entries(|node, tree| {
            aliases.push((node, tree));
            Ok::<_, Error>(())
        })?;
        for &(node, tree) in &aliases {
            let tree = tree.expect("validated alias");
            if self.tree_fields(tree).node != node {
                return Err(invalid(
                    "TALA engine node-to-tree alias does not match the tree node",
                ));
            }
            if !owned.is_empty() && !owned.contains_key(&tree) {
                return Err(invalid(
                    "TALA engine node-to-tree alias references a tree outside the installed forest",
                ));
            }
        }
        if !aliases.is_empty() && !owned.is_empty() {
            if aliases.len() != by_node.len() {
                return Err(invalid(
                    "TALA engine node-to-tree aliases do not cover the installed forest",
                ));
            }
            for (node, tree) in by_node {
                if self.view().node_to_tree.get(Some(node)) != Some(Some(tree)) {
                    return Err(invalid(
                        "TALA engine node-to-tree aliases do not match the installed forest",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl ArenaGraph {
    pub(in crate::internal) fn validate_owner_graph_topology_with_guard(
        &self,
        receiver: OwnerGraphId,
        guard: &mut WorkGuard<'_>,
    ) -> Result<(), Error> {
        if self.owner_graph_view(receiver).is_none() {
            return Err(invalid("TALA engine requires a graph"));
        }
        let mut scratch = PREFLIGHT_SCRATCH.take().unwrap_or_default();
        scratch.reset(self.nodes.len(), self.edge_records.len());
        let mut state = Preflight {
            graph: self,
            receiver,
            guard,
            references: 0,
            points: 0,
            scratch,
        };
        let result = (|| {
            state.inventory()?;
            state.parents()?;
            state.descendants()?;
            state.trees()?;
            state.guard.finish()
        })();
        if state.scratch.retainable() {
            PREFLIGHT_SCRATCH.set(Some(state.scratch));
        }
        result
    }
    pub(in crate::internal) fn validate_owner_graph_topology(
        &self,
        receiver: Option<OwnerGraphId>,
        context: Option<&dyn limits::Context>,
        location: &str,
    ) -> Result<(), Error> {
        let receiver = receiver
            .filter(|id| self.owner_graph_view(*id).is_some())
            .ok_or_else(|| invalid("TALA engine requires a graph"))?;
        let mut guard = WorkGuard::new(context, location, limits::MAX_ENGINE_WORK_UNITS)?;
        guard.set_limit((MAX_REFERENCES * 8) as i64);
        self.validate_owner_graph_topology_with_guard(receiver, &mut guard)
    }
    fn owner_preflight_direction_keys(&self, _receiver: OwnerGraphId) -> Vec<Option<NodeId>> {
        if let Some(directions) = &self.shared_topology.placement_directions {
            return directions.keys().copied().collect();
        }
        self.directions
            .keys()
            .chain(self.shared_topology.direction_extensions.keys())
            .copied()
            .collect()
    }
}
