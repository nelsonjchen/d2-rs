//! `orderEquivalentBranchSlots` (v0.10.0 `sibling_order.go`): assign
//! interchangeable routed hierarchy branches to their existing slots in
//! declaration order. Running after candidate selection keeps the physical
//! routes of the winning seed, including routes in neighboring components.
use super::*;

#[derive(Clone, PartialEq)]
struct BranchConnection {
    hub: NodeId,
    from_branch: bool,
    source_arrow: String,
    target_arrow: String,
    curve: bool,
    reversed: bool,
}

#[derive(Clone, PartialEq)]
struct BranchSlotKey {
    hierarchy: (usize, Option<NodeId>),
    container: Option<NodeId>,
    level: i64,
    shape: ShapeKind,
    width: f64,
    height: f64,
    label_position: Option<LabelPosition>,
    connections: [Option<BranchConnection>; 2],
    has_link: bool,
    has_tooltip: bool,
}

struct BranchSlot {
    node: NodeId,
    position: Point,
    edges: [Option<EdgeId>; 2],
    routes: [Option<crate::internal::owner_pointer_slices::SharedPointSlice>; 2],
}

#[derive(Clone, Copy, Default)]
struct Presentation {
    decorated: bool,
    reversed: bool,
}

fn arrowhead(edge: &ArenaEdge, target: bool) -> String {
    let (enabled, name) = if target {
        (edge.target_arrow, &edge.target_arrowhead)
    } else {
        (edge.source_arrow, &edge.source_arrowhead)
    };
    name.clone()
        .unwrap_or_else(|| if enabled { "triangle" } else { "none" }.to_owned())
}

fn hierarchy_identity(graph: &ArenaGraph, node: NodeId) -> Option<(usize, Option<NodeId>)> {
    graph.nodes[node.0 as usize]
        .hierarchy
        .as_ref()
        .map(|hierarchy| (hierarchy.id, hierarchy.scope))
}

fn inside_shape_position(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::InsideTopLeft
            | LabelPosition::InsideTopCenter
            | LabelPosition::InsideTopRight
            | LabelPosition::InsideMiddleLeft
            | LabelPosition::InsideMiddleCenter
            | LabelPosition::InsideMiddleRight
            | LabelPosition::InsideBottomLeft
            | LabelPosition::InsideBottomCenter
            | LabelPosition::InsideBottomRight
    )
}

/// equivalentBranchSlot
fn equivalent_branch_slot(
    graph: &ArenaGraph,
    node: NodeId,
    presentation: &BTreeMap<EdgeId, Presentation>,
) -> Option<(BranchSlotKey, BranchSlot)> {
    let n = &graph.nodes[node.0 as usize];
    let incident = n.edges.read();
    if incident.is_empty()
        || incident.len() > 2
        || n.is_container
        || matches!(n.shape, ShapeKind::SqlTable | ShapeKind::Class)
        || n.sequence.is_some()
        || n.cluster.is_some()
        || n.herd_assignment.is_some()
        || n.is_invisible
        || n.fixed_top_left.is_some()
        || !n.nears.is_empty()
        || n.has_icon
        || n.is_3d
        || n.is_multiple
    {
        return None;
    }
    let position = graph.position(node)?;
    let hierarchy = n.hierarchy.as_ref()?;
    let level = hierarchy.level();
    let mut key = BranchSlotKey {
        hierarchy: (hierarchy.id, hierarchy.scope),
        container: n.container,
        level,
        shape: n.shape,
        width: n.rect.size.width,
        height: n.rect.size.height,
        label_position: None,
        connections: [None, None],
        has_link: false,
        has_tooltip: false,
    };
    if let Some(size) = n.label_size {
        if !inside_shape_position(n.label_position) {
            return None;
        }
        let p = labels::positioned_node_label_rect(graph, node)?.origin;
        if p.x < position.x
            || p.y < position.y
            || p.x + size.width > position.x + n.rect.size.width
            || p.y + size.height > position.y + n.rect.size.height
        {
            return None;
        }
        key.label_position = Some(n.label_position);
    }
    let mut slot = BranchSlot {
        node,
        position,
        edges: [None, None],
        routes: [None, None],
    };
    for id in incident {
        let edge = &graph.edge_records[id.0 as usize];
        let hub = if edge.from == node {
            edge.to
        } else {
            edge.from
        };
        let flags = presentation.get(&id).copied().unwrap_or_default();
        let hub_level = graph.nodes[hub.0 as usize]
            .hierarchy
            .as_ref()
            .map(|hierarchy| hierarchy.level());
        if flags.decorated
            || hierarchy_identity(graph, hub) != Some(key.hierarchy)
            || edge.label.is_some()
            || edge.has_table_column()
            || edge.source_arrowhead_label.is_some()
            || edge.target_arrowhead_label.is_some()
            || edge.is_invisible()
            || edge.style.stroke_width.is_some()
            || edge.style.border_radius.is_some()
            || edge.route.len() < 2
            || hub_level == Some(level)
        {
            return None;
        }
        let i = usize::from(hub_level.is_some_and(|hub_level| hub_level > level));
        if slot.edges[i].is_some() {
            return None;
        }
        key.connections[i] = Some(BranchConnection {
            hub,
            from_branch: edge.from == node,
            source_arrow: arrowhead(edge, false),
            target_arrow: arrowhead(edge, true),
            curve: edge.is_curve,
            reversed: flags.reversed,
        });
        slot.edges[i] = Some(id);
        slot.routes[i] = Some(edge.route.header());
    }
    Some((key, slot))
}

/// orderEquivalentBranchSlots. Returns the nodes and edges it moved.
pub(super) fn order_equivalent_branch_slots(
    input: &Graph,
    graph: &mut ArenaGraph,
) -> Result<(Vec<NodeId>, Vec<EdgeId>), LayoutError> {
    let mut members = BTreeMap::new();
    for &n in &graph.node_order {
        crate::internal::check_cancellation()?;
        if graph.nodes[n.0 as usize].hierarchy.is_some() {
            members.insert(graph.nodes[n.0 as usize].input_id, n);
        }
    }
    if members.len() < 3 {
        return Ok((Vec::new(), Vec::new()));
    }
    // D2 draws connection icons and restores authored path direction on
    // export; reversing SVG path traversal can change a rounded corner.
    // A lowered connection's ZIndex is always zero outside sequence diagrams.
    let mut by_input = BTreeMap::new();
    for id in graph.edge_order.header().iter_slots().flatten() {
        by_input.insert(graph.edge_records[id.0 as usize].input_id, id);
    }
    let mut presentation = BTreeMap::new();
    for (id, _) in input.edges() {
        crate::internal::check_cancellation()?;
        let flags = Presentation {
            decorated: input.edge_icon(id).is_some(),
            // The seed input already has its endpoints and arrow flags normalized.
            reversed: input.tala_edge_reversed(id),
        };
        if (flags.decorated || flags.reversed)
            && let Some(&edge) = by_input.get(&id)
        {
            presentation.insert(edge, flags);
        }
    }
    let objects = if !input.source_object_order.is_empty() {
        input.source_object_order.clone()
    } else if !input.node_order_override.is_empty() {
        input.node_order_override.clone()
    } else {
        input.nodes().map(|(id, _)| id).collect()
    };
    let parents = input
        .nodes()
        .filter_map(|(_, node)| node.parent)
        .collect::<BTreeSet<_>>();
    let mut groups = Vec::<(BranchSlotKey, Vec<BranchSlot>)>::new();
    for object in objects {
        crate::internal::check_cancellation()?;
        let Some(&n) = members.get(&object) else {
            continue;
        };
        let Some(source) = input.node(object) else {
            continue;
        };
        let attrs = source.d2_tala_attributes.unwrap_or_default();
        let geometry = source.d2_authored_geometry.as_deref();
        let style = geometry
            .and_then(|geometry| geometry.attributes.as_ref())
            .map(|attributes| &attributes.attributes.style);
        if parents.contains(&object)
            || attrs.tooltip_position
            || geometry.is_some_and(|geometry| geometry.top.is_some() || geometry.left.is_some())
            || source.d2_near_key.is_some()
            || attrs.border_radius
            || style.is_some_and(|style| {
                ["stroke-width", "double-border", "shadow"]
                    .iter()
                    .any(|key| style.contains_key(*key))
            })
        {
            continue;
        }
        if let Some((mut key, slot)) = equivalent_branch_slot(graph, n, &presentation) {
            key.has_link = attrs.link_value;
            key.has_tooltip = attrs.tooltip_value;
            if let Some((_, peers)) = groups.iter_mut().find(|(other, _)| *other == key) {
                peers.push(slot);
            } else {
                groups.push((key, vec![slot]));
            }
        }
    }
    let (mut moved_nodes, mut moved_edges) = (Vec::new(), Vec::new());
    for (_, peers) in &groups {
        crate::internal::check_cancellation()?;
        if peers.len() < 2 {
            continue;
        }
        // Use the actual rank axis, including horizontal table hierarchies.
        // A staggered group has no single row of interchangeable slots.
        let first = peers[0].position;
        let row = peers[1..].iter().all(|peer| peer.position.y == first.y);
        let column = peers[1..].iter().all(|peer| peer.position.x == first.x);
        if !row && !column {
            continue;
        }
        let mut slots = (0..peers.len()).collect::<Vec<_>>();
        slots.sort_by(|&a, &b| {
            let (a, b) = (peers[a].position, peers[b].position);
            if row {
                a.x.partial_cmp(&b.x).unwrap_or(CandidateOrdering::Equal)
            } else {
                a.y.partial_cmp(&b.y).unwrap_or(CandidateOrdering::Equal)
            }
        });
        for (i, peer) in peers.iter().enumerate() {
            let target = &peers[slots[i]];
            if peer.node == target.node {
                continue;
            }
            graph.set_position(peer.node, target.position);
            moved_nodes.push(peer.node);
            for (j, edge) in peer.edges.iter().enumerate() {
                if let (Some(edge), Some(route)) = (edge, &target.routes[j]) {
                    graph.edge_records[edge.0 as usize]
                        .route
                        .replace_header(route.clone());
                    moved_edges.push(*edge);
                }
            }
        }
    }
    crate::internal::check_cancellation()?;
    Ok((moved_nodes, moved_edges))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_slots_preserve_authored_path_direction() {
        // Pinned Go TestBranchSlotsPreserveAuthoredPathDirection.
        let mut input = Graph {
            root_hierarchy: true,
            ..Graph::default()
        };
        let [hub, a, b, c] = ["hub", "a", "b", "c"].map(|id| {
            input.add_node(crate::Node::new(
                id,
                Size {
                    width: 60.0,
                    height: 40.0,
                },
            ))
        });
        for (source, target) in [(hub, a), (b, hub), (hub, c)] {
            let id = input.add_edge(crate::Edge { source, target });
            input.set_edge_arrows(
                id,
                crate::EdgeArrows {
                    source: source == b,
                    target: source != b,
                },
            );
        }
        let input = canonical_tala_input(&input);
        let mut graph = ArenaGraph::from_input(&input);
        for (id, x, y) in [
            (hub, 110.0, 0.0),
            (a, 200.0, 100.0),
            (b, 0.0, 100.0),
            (c, 100.0, 100.0),
        ] {
            graph.set_position(id, Point { x, y });
        }
        for id in graph.edge_order.header().iter_slots().flatten() {
            let edge = &graph.edge_records[id.0 as usize];
            assert_eq!(edge.from, hub);
            let x = graph.position(edge.to).unwrap().x + 30.0;
            edge.route.replace(RoutePoints::decoded([
                Some(Point { x: 140.0, y: 40.0 }),
                Some(Point { x, y: 40.0 }),
                Some(Point { x, y: 100.0 }),
            ]));
        }

        order_equivalent_branch_slots(&input, &mut graph).unwrap();

        let expected = BTreeMap::from([(a, 100.0), (b, 0.0), (c, 200.0)]);
        for id in graph.edge_order.header().iter_slots().flatten() {
            let edge = &graph.edge_records[id.0 as usize];
            let x = expected[&edge.to];
            assert_eq!(graph.position(edge.to), Some(Point { x, y: 100.0 }));
            assert_eq!(
                edge.route.point(2),
                Point {
                    x: x + 30.0,
                    y: 100.0
                }
            );
        }
    }
}
