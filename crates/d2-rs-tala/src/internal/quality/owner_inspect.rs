// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! quality/inspection*.go over actual owner records and live point allocations.
use super::*;
use crate::internal::owner_groups::OwnerGroupKind;
use crate::internal::routing::channel_safety::classify_crossing;
use crate::internal::{ArenaGraph, OwnerGraphId, labels, limits};
use crate::{EdgeId, LabelPosition, NodeId, ShapeKind};
use limits::{Context, Error, WorkGuard};
use std::collections::{BTreeSet, HashMap, HashSet};

/// loop_inspection.go inspectionItem parts.
const NODE_BODY: u8 = 0;
const NODE_TEXT: u8 = 1;
const NODE_ICON: u8 = 2;
const EDGE_ROUTE: u8 = 3;
const EDGE_TEXT: u8 = 4;
const SOURCE_TEXT: u8 = 5;
const TARGET_TEXT: u8 = 6;
const INTERIOR_ROUTE: u8 = 7;
type Item = (i64, u8);

/// loop_inspection.go LoopInspection: multiplicities per obstacle pair.
#[derive(Default)]
pub(in crate::internal) struct LoopInspection {
    pairs: HashMap<[Item; 2], i64>,
    loop_conflicts: i64,
    incomplete: bool,
}

impl LoopInspection {
    fn add(&mut self, a: Item, b: Item, count: i64, concerns_loop: bool) {
        if count == 0 || self.incomplete {
            return;
        }
        let key = if b < a { [b, a] } else { [a, b] };
        // An incomplete comparison never wins.
        if !self.pairs.contains_key(&key) && self.pairs.len() == 4096 {
            self.incomplete = true;
            self.loop_conflicts = 0;
            return;
        }
        *self.pairs.entry(key).or_default() += count;
        if concerns_loop {
            self.loop_conflicts += count;
        }
    }

    pub(in crate::internal) fn loop_conflicts(&self) -> i64 {
        self.loop_conflicts
    }

    pub(in crate::internal) fn improves(&self, before: &Self) -> bool {
        self.loop_conflicts < before.loop_conflicts && self.preserves(before)
    }

    /// Preserves checks every contact between two distinct pieces of painted
    /// geometry.
    pub(in crate::internal) fn preserves(&self, before: &Self) -> bool {
        !self.incomplete
            && !before.incomplete
            && self
                .pairs
                .iter()
                .all(|(pair, count)| *count <= before.pairs.get(pair).copied().unwrap_or(0))
    }
}

fn add_issue(
    issues: &mut Option<&mut LoopInspection>,
    a: Item,
    b: Item,
    count: i64,
    concerns_loop: bool,
) {
    if let Some(issues) = issues {
        issues.add(a, b, count, concerns_loop);
    }
}

fn node_item(graph: &ArenaGraph, node: NodeId) -> Item {
    (graph.nodes[node.0 as usize].tala_id, NODE_BODY)
}

fn route_item(graph: &ArenaGraph, edge: EdgeId) -> Item {
    (graph.edge_records[edge.0 as usize].tala_id, EDGE_ROUTE)
}

fn has_loop_offsets(graph: &ArenaGraph, node: NodeId) -> bool {
    graph.nodes[node.0 as usize]
        .loop_offsets
        .as_ref()
        .is_some_and(|offsets| !offsets.is_empty())
}

fn is_loop(graph: &ArenaGraph, edge: EdgeId) -> bool {
    let e = &graph.edge_records[edge.0 as usize];
    e.from == e.to
}

pub(in crate::internal) fn owner_ancestry_parent(
    graph: &ArenaGraph,
    node: NodeId,
) -> Option<NodeId> {
    if let Some(container) = graph.nodes[node.0 as usize].container {
        return Some(container);
    }
    for kind in [OwnerGroupKind::Cluster, OwnerGroupKind::Sequence] {
        if let Some(vessel) = graph
            .owner_node_group_vessel(node, kind)
            .expect("validated node group")
        {
            return vessel;
        }
    }
    None
}
fn invalid(message: String) -> Error {
    Error::Invalid(message)
}
fn context_check(context: &dyn Context, location: &str) -> Result<(), Error> {
    context.error().map_or(Ok(()), |cause| {
        Err(Error::Context {
            location: location.into(),
            cause,
        })
    })
}
fn validate_positioned(
    graph: &ArenaGraph,
    receiver: OwnerGraphId,
    context: &dyn Context,
) -> Result<(), Error> {
    let location = "Inspect";
    graph.validate_owner_graph_topology(Some(receiver), Some(context), location)?;
    context_check(context, location)?;
    let view = graph.owner_graph_view(receiver).unwrap();
    if view.nodes.len() > 10_000 {
        return Err(invalid(
            "TALA Inspect node count exceeds limit 10000".into(),
        ));
    }
    if view.edges.len() > 50_000 {
        return Err(invalid(
            "TALA Inspect edge count exceeds limit 50000".into(),
        ));
    }
    let mut checks = 0usize;
    let mut check = || {
        checks += 1;
        if checks.is_multiple_of(64) {
            context_check(context, location)
        } else {
            Ok(())
        }
    };
    for (index, node) in view.nodes.iter_slots().enumerate() {
        check()?;
        let node = node
            .ok_or_else(|| invalid(format!("TALA Inspect graph node at index {index} is nil")))?;
        let id = graph.nodes[node.0 as usize].tala_id;
        if graph.position(node).is_none() {
            return Err(invalid(format!(
                "TALA Inspect graph node {id} has no position"
            )));
        }
        for (kind, name) in [
            (OwnerGroupKind::Cluster, "cluster"),
            (OwnerGroupKind::Sequence, "sequence"),
        ] {
            if graph.owner_node_group_vessel(node, kind).unwrap() == Some(None) {
                return Err(invalid(format!(
                    "TALA Inspect graph node {id} has a {name} without a vessel"
                )));
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut route_points = 0;
    for (index, edge) in view.edges.header().iter_slots().enumerate() {
        check()?;
        let edge = edge
            .ok_or_else(|| invalid(format!("TALA Inspect graph edge at index {index} is nil")))?;
        let e = &graph.edge_records[edge.0 as usize];
        let id = e.tala_id;
        if !seen.insert(edge) {
            return Err(invalid(format!(
                "TALA Inspect graph edge at index {index} repeats edge {id}"
            )));
        }
        if e.route.len() > 1_000_000 - route_points {
            return Err(invalid(
                "TALA Inspect route point count exceeds limit 1000000".into(),
            ));
        }
        route_points += e.route.len();
        for point in 0..e.route.len() {
            check()?;
            if e.route.slot(point).is_none() {
                return Err(invalid(format!(
                    "TALA Inspect edge {id} route point at index {point} is nil"
                )));
            }
        }
        if (e.label.is_some()
            || e.source_arrowhead_label.is_some()
            || e.target_arrowhead_label.is_some())
            && e.route.len() < 2
        {
            return Err(invalid(format!(
                "TALA Inspect labeled edge {id} requires at least two route points"
            )));
        }
    }
    context_check(context, location)
}
fn rectangle(graph: &ArenaGraph, node: NodeId) -> Rect {
    Rect {
        origin: graph
            .position(node)
            .expect("runtime error: invalid memory address or nil pointer dereference"),
        size: graph.nodes[node.0 as usize].rect.size,
    }
}
fn rectangular(graph: &ArenaGraph, node: NodeId) -> bool {
    matches!(
        graph.nodes[node.0 as usize].shape,
        ShapeKind::Rectangle
            | ShapeKind::Square
            | ShapeKind::RealSquare
            | ShapeKind::Image
            | ShapeKind::Text
            | ShapeKind::Code
            | ShapeKind::Class
            | ShapeKind::SqlTable
    )
}
fn ancestor(
    graph: &ArenaGraph,
    mut node: Option<NodeId>,
    ancestor: Option<NodeId>,
    work: &mut WorkGuard<'_>,
) -> Result<bool, Error> {
    for depth in 0.. {
        work.step()?;
        if node == ancestor {
            return Ok(true);
        }
        let Some(current) = node else {
            return Ok(false);
        };
        if depth >= 256 {
            return Err(invalid(
                "TALA Evaluate ancestry depth exceeds limit 256".into(),
            ));
        }
        node = owner_ancestry_parent(graph, current);
        if node.is_none() {
            return Ok(ancestor.is_none());
        }
    }
    unreachable!()
}
fn endpoint_ancestor(
    graph: &ArenaGraph,
    edge: EdgeId,
    node: NodeId,
    work: &mut WorkGuard<'_>,
) -> Result<bool, Error> {
    let e = &graph.edge_records[edge.0 as usize];
    if ancestor(graph, Some(e.from), Some(node), work)? {
        return Ok(true);
    }
    ancestor(graph, Some(e.to), Some(node), work)
}
struct PlacedLabel {
    rect: Rect,
    node: Option<NodeId>,
    edge: Option<EdgeId>,
    item: Item,
}
impl PlacedLabel {
    fn on_loop(&self, graph: &ArenaGraph) -> bool {
        self.edge.is_some_and(|edge| is_loop(graph, edge))
            || self.node.is_some_and(|node| has_loop_offsets(graph, node))
    }
}
fn measure_labels(
    graph: &ArenaGraph,
    receiver: OwnerGraphId,
    score: &mut Metrics,
    work: &mut WorkGuard<'_>,
    issues: &mut Option<&mut LoopInspection>,
) -> Result<(), Error> {
    work.step()?;
    let view = graph.owner_graph_view(receiver).unwrap();
    let mut positioned = Vec::new();
    let mut append = |rect: Option<Rect>, node: Option<NodeId>, edge: Option<EdgeId>, part: u8| {
        if let Some(rect) = rect
            && rect.size.width > 0.0
            && rect.size.height > 0.0
        {
            let id = match (node, edge) {
                (Some(node), _) => graph.nodes[node.0 as usize].tala_id,
                (None, Some(edge)) => graph.edge_records[edge.0 as usize].tala_id,
                (None, None) => 0,
            };
            positioned.push(PlacedLabel {
                rect,
                node,
                edge,
                item: (id, part),
            });
        }
    };
    for node in view.nodes.require_nodes() {
        work.step()?;
        let n = &graph.nodes[node.0 as usize];
        if n.is_invisible {
            continue;
        }
        if n.label_size.is_some() && n.label_position != LabelPosition::Unset {
            if n.label_position.is_outside() {
                work.add((4 * view.nodes.len()) as i64)?;
            }
            append(
                labels::positioned_node_label_rect(graph, node),
                Some(node),
                None,
                NODE_TEXT,
            );
        }
        if n.has_icon && n.shape != ShapeKind::Image {
            if n.icon_position.is_some_and(|p| p.is_outside()) {
                work.add((4 * view.nodes.len()) as i64)?;
            }
            append(
                labels::positioned_icon_label_rect(graph, node),
                Some(node),
                None,
                NODE_ICON,
            );
        }
    }
    let mut visible = Vec::new();
    for edge in view.edges.header().iter_slots().map(Option::unwrap) {
        work.step()?;
        let e = &graph.edge_records[edge.0 as usize];
        if e.is_invisible() {
            continue;
        }
        visible.push(edge);
        if e.route.len() < 2 {
            continue;
        }
        if let Some(label) = &e.label
            && label.position != LabelPosition::Unset
        {
            work.add(e.route.len() as i64)?;
            append(
                labels::label_rect(e, label.position, label.percentage),
                None,
                Some(edge),
                EDGE_TEXT,
            );
        }
        for target in [false, true] {
            if (if target {
                &e.target_arrowhead_label
            } else {
                &e.source_arrowhead_label
            })
            .is_some()
            {
                work.add(e.route.len() as i64)?;
                append(
                    labels::arrowhead_label_rect_for_route(e, &e.route.read(), target),
                    None,
                    Some(edge),
                    if target { TARGET_TEXT } else { SOURCE_TEXT },
                );
            }
        }
    }
    for (index, placed) in positioned.iter().enumerate() {
        work.step()?;
        for other in &positioned[..index] {
            work.step()?;
            if overlaps(placed.rect, other.rect) {
                score.text_occlusions += 1;
                add_issue(
                    issues,
                    placed.item,
                    other.item,
                    1,
                    placed.on_loop(graph) || other.on_loop(graph),
                );
            }
        }
        for node in view.nodes.require_nodes() {
            work.step()?;
            let n = &graph.nodes[node.0 as usize];
            let is_rectangular = rectangular(graph, node);
            if n.is_invisible
                || (!is_rectangular && issues.is_none())
                || !overlaps(placed.rect, rectangle(graph, node))
            {
                continue;
            }
            let related = if let Some(label_node) = placed.node {
                ancestor(graph, Some(label_node), Some(node), work)?
            } else {
                let edge = placed.edge.unwrap();
                let related = endpoint_ancestor(graph, edge, node, work)?;
                let e = &graph.edge_records[edge.0 as usize];
                related && node != e.from && node != e.to
            };
            if related && covers(rectangle(graph, node), placed.rect) {
                continue;
            }
            if is_rectangular {
                score.text_occlusions += 1;
            }
            add_issue(
                issues,
                placed.item,
                node_item(graph, node),
                1,
                is_rectangular && (placed.on_loop(graph) || has_loop_offsets(graph, node)),
            );
        }
        for &edge in &visible {
            work.step()?;
            let e = &graph.edge_records[edge.0 as usize];
            if Some(edge) == placed.edge || e.is_curve {
                continue;
            }
            for j in 1..e.route.len() {
                work.step()?;
                if enters(placed.rect, e.route.point(j - 1), e.route.point(j)) {
                    score.text_occlusions += 1;
                    add_issue(
                        issues,
                        placed.item,
                        route_item(graph, edge),
                        1,
                        placed.on_loop(graph) || is_loop(graph, edge),
                    );
                    break;
                }
            }
        }
    }
    Ok(())
}
pub(in crate::internal) fn inspect_owner(
    graph: &ArenaGraph,
    receiver: OwnerGraphId,
    context: &dyn Context,
) -> Result<Metrics, Error> {
    inspect_owner_with_issues(graph, receiver, context, None, false)
}

pub(in crate::internal) fn inspect_with_terminals(
    graph: &ArenaGraph,
    context: &dyn Context,
) -> Result<Metrics, Error> {
    inspect_owner_with_issues(graph, OwnerGraphId(0), context, None, true)
}

/// loop_inspection.go InspectLoopClearance over the owner graph.
pub(in crate::internal) fn inspect_loop_clearance(
    graph: &ArenaGraph,
    receiver: OwnerGraphId,
    context: &dyn Context,
) -> Result<LoopInspection, Error> {
    let view = graph.owner_graph_view(receiver).unwrap();
    for edge in view.edges.header().iter_slots().map(Option::unwrap) {
        context_check(context, "Inspect")?;
        let e = &graph.edge_records[edge.0 as usize];
        // The route-point model does not certify the interior of a Bezier curve.
        if !e.is_invisible() && e.is_curve {
            return Ok(LoopInspection {
                incomplete: true,
                ..LoopInspection::default()
            });
        }
    }
    let mut result = LoopInspection::default();
    inspect_owner_with_issues(graph, receiver, context, Some(&mut result), false)?;
    Ok(result)
}

fn inspect_owner_with_issues(
    graph: &ArenaGraph,
    receiver: OwnerGraphId,
    context: &dyn Context,
    mut issues: Option<&mut LoopInspection>,
    count_terminals: bool,
) -> Result<Metrics, Error> {
    validate_positioned(graph, receiver, context)?;
    let mut work = WorkGuard::new(Some(context), "Inspect", 50_000_000)?;
    let view = graph.owner_graph_view(receiver).unwrap();
    let mut score = Metrics::default();
    let (mut scale, mut count) = (0.0, 0usize);
    for node in view.nodes.require_nodes() {
        work.step()?;
        let n = &graph.nodes[node.0 as usize];
        if !n.is_container && !n.is_invisible {
            scale += (n.rect.size.width + n.rect.size.height) / 2.0;
            count += 1;
        }
    }
    scale = maximum(1.0, scale / count.max(1) as f64);
    let mut visible = Vec::new();
    let mut terminals = count_terminals.then(HashSet::new);
    for edge in view.edges.header().iter_slots().map(Option::unwrap) {
        work.step()?;
        let e = &graph.edge_records[edge.0 as usize];
        if e.is_invisible() {
            continue;
        }
        visible.push(edge);
        let mut length = 0.0;
        for i in 1..e.route.len() {
            work.step()?;
            let a = e.route.point(i - 1);
            let b = e.route.point(i);
            length += go_hypot(b.x - a.x, b.y - a.y);
        }
        score.route_length += length / scale;
        if let Some(terminals) = &mut terminals
            && e.route.len() >= 2
            && !e.is_curve
        {
            let last = e.route.len() - 1;
            for (target, owner, tip, adjacent) in
                [(false, e.from, 0, 1), (true, e.to, last, last - 1)]
            {
                if !crate::internal::routing::has_arrow(e, target) {
                    continue;
                }
                let tip = e.route.point(tip);
                let adjacent = e.route.point(adjacent);
                let direction = if tip.x == adjacent.x && tip.y != adjacent.y {
                    (true, tip.y < adjacent.y)
                } else if tip.y == adjacent.y && tip.x != adjacent.x {
                    (false, tip.x < adjacent.x)
                } else {
                    continue;
                };
                let bits = |value: f64| if value == 0.0 { 0 } else { value.to_bits() };
                if !terminals.insert((owner, bits(tip.x), bits(tip.y), direction)) {
                    score.hidden_terminals += 1;
                }
            }
        }
        if e.route.len() < 2 || e.from == e.to {
            continue;
        }
        let a = e.route.point(0);
        let b = e.route.point(e.route.len() - 1);
        let direct = (b.x - a.x).abs() + (b.y - a.y).abs();
        score.detour += maximum(0.0, length - direct) / maximum(scale, direct);
    }
    let mut crossings = 0i64;
    for (i, &edge) in visible.iter().enumerate() {
        work.step()?;
        let e = &graph.edge_records[edge.0 as usize];
        for &other in &visible[i + 1..] {
            work.step()?;
            let other_id = other;
            let other = &graph.edge_records[other.0 as usize];
            let before = (crossings, score.interior_crossings);
            for i in 1..e.route.len() {
                work.step()?;
                for j in 1..other.route.len() {
                    work.step()?;
                    let (scored, interior) = classify_crossing(
                        e.route.point(i - 1),
                        e.route.point(i),
                        other.route.point(j - 1),
                        other.route.point(j),
                    );
                    if scored {
                        crossings += 1;
                    }
                    if interior && !e.is_curve && !other.is_curve {
                        score.interior_crossings += 1;
                    }
                }
            }
            add_issue(
                &mut issues,
                route_item(graph, edge),
                route_item(graph, other_id),
                crossings - before.0,
                false,
            );
            add_issue(
                &mut issues,
                (e.tala_id, INTERIOR_ROUTE),
                (other.tala_id, INTERIOR_ROUTE),
                (score.interior_crossings - before.1) as i64,
                false,
            );
        }
    }
    score.crossings = crossings as f64;
    for (index, node) in view.nodes.require_nodes().enumerate() {
        work.step()?;
        let n = &graph.nodes[node.0 as usize];
        let is_rectangular = rectangular(graph, node);
        if n.is_invisible || (!is_rectangular && issues.is_none()) {
            continue;
        }
        for other in view.nodes.require_nodes().skip(index + 1) {
            work.step()?;
            let known = is_rectangular && rectangular(graph, other);
            if graph.nodes[other.0 as usize].is_invisible
                || (!known && issues.is_none())
                || !overlaps(rectangle(graph, node), rectangle(graph, other))
            {
                continue;
            }
            if !ancestor(graph, Some(node), Some(other), &mut work)?
                && !ancestor(graph, Some(other), Some(node), &mut work)?
            {
                if known {
                    score.node_overlaps += 1;
                }
                add_issue(
                    &mut issues,
                    node_item(graph, node),
                    node_item(graph, other),
                    1,
                    known && (has_loop_offsets(graph, node) || has_loop_offsets(graph, other)),
                );
            }
        }
        for edge in view.edges.header().iter_slots().map(Option::unwrap) {
            work.step()?;
            let e = &graph.edge_records[edge.0 as usize];
            if e.is_invisible() || e.is_curve {
                continue;
            }
            if endpoint_ancestor(graph, edge, node, &mut work)? && e.from != node && e.to != node {
                continue;
            }
            for i in 1..e.route.len() {
                work.step()?;
                if i == 1 && e.from == node || i == e.route.len() - 1 && e.to == node {
                    continue;
                }
                if enters(
                    rectangle(graph, node),
                    e.route.point(i - 1),
                    e.route.point(i),
                ) {
                    if is_rectangular {
                        score.route_obstructions += 1;
                    }
                    add_issue(
                        &mut issues,
                        node_item(graph, node),
                        route_item(graph, edge),
                        1,
                        is_rectangular && (e.from == e.to || has_loop_offsets(graph, node)),
                    );
                    break;
                }
            }
        }
    }
    measure_labels(graph, receiver, &mut score, &mut work, &mut issues)?;
    if !score.route_length.is_finite() || !score.detour.is_finite() {
        return Err(invalid("TALA Inspect produced non-finite geometry".into()));
    }
    work.finish()?;
    Ok(score)
}

#[cfg(test)]
mod terminal_tests {
    use super::*;
    use crate::internal::{RoutePoints, gap_guard};
    use crate::{Edge, EdgeArrows, Graph, Node, Point, Size};

    #[test]
    fn coincident_arrowheads_share_a_terminal_only_on_the_same_ray() {
        // Go inspection_test.go's coincident arrows, with a second approach
        // to the same tip as a control.
        let mut input = Graph::default();
        let size = Size {
            width: 20.0,
            height: 20.0,
        };
        let source = input.add_node(Node::new("source", size));
        let target = input.add_node(Node::new("target", size));
        for _ in 0..2 {
            let edge = input.add_edge(Edge { source, target });
            input.set_edge_arrows(
                edge,
                EdgeArrows {
                    source: false,
                    target: true,
                },
            );
        }
        let mut graph = ArenaGraph::from_input(&input);
        let point = |x, y| Point { x, y };
        graph.set_position(source, point(0.0, 0.0));
        graph.set_position(target, point(100.0, 0.0));
        let route = [
            point(10.0, 20.0),
            point(10.0, 40.0),
            point(110.0, 40.0),
            point(110.0, 20.0),
        ];
        for edge in &graph.edge_records {
            edge.route.replace(RoutePoints::literal(&route));
        }
        let context = gap_guard::ActiveContext::new();
        let inspect = |graph| {
            inspect_with_terminals(graph, &context)
                .unwrap()
                .hidden_terminals
        };
        assert_eq!(inspect(&graph), 1);
        graph.edge_records[1].route.replace(RoutePoints::literal(&[
            point(10.0, 20.0),
            point(10.0, 40.0),
            point(130.0, 40.0),
            point(130.0, 20.0),
            point(110.0, 20.0),
        ]));
        assert_eq!(inspect(&graph), 0);
    }
}
