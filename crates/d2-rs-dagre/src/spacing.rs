// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! D2 v0.9.0 d2dagrelayout's post-Dagro spacing passes.
//!
//! The immutable graph retains extracted sequence actors; only objects with
//! boxes in the parent layout participate here. The caller supplies the routes
//! produced by Dagro before spacing; both passes update those routes in place
//! so fitting sees the same moved endpoints and interior bends as upstream.

use super::{has_rankable_children, is_descendant, is_sequence_descendant};
use d2_rs_core::stable_sort::StableSort;
use d2_rs_core::{EdgeId, Graph, Insets, LabelPosition, NodeId, Point, Rect, ShapeKind};
use std::collections::BTreeMap;

fn active_nodes(graph: &Graph, boxes: &BTreeMap<NodeId, Rect>) -> Vec<NodeId> {
    // Both spacing passes range over Go's g.Objects, the same source-ordered
    // slice registered with Dagro. Arena order groups descendants together
    // and can apply a later container's margin before an earlier sibling's.
    super::node_registration_order(graph)
        .into_iter()
        .filter(|id| boxes.contains_key(id) && !is_sequence_descendant(graph, *id))
        .collect()
}

fn start(rect: Rect, horizontal: bool) -> f64 {
    if horizontal {
        rect.origin.x
    } else {
        rect.origin.y
    }
}

fn end(rect: Rect, horizontal: bool) -> f64 {
    if horizontal {
        rect.right()
    } else {
        rect.bottom()
    }
}

fn move_box(rect: &mut Rect, distance: f64, horizontal: bool) {
    if horizontal {
        rect.origin.x += distance;
    } else {
        rect.origin.y += distance;
    }
}

fn grow_box(rect: &mut Rect, distance: f64, horizontal: bool) {
    if horizontal {
        rect.size.width += distance;
    } else {
        rect.size.height += distance;
    }
}

fn before(spacing: Insets, horizontal: bool) -> f64 {
    if horizontal {
        spacing.left
    } else {
        spacing.top
    }
}

fn after(spacing: Insets, horizontal: bool) -> f64 {
    if horizontal {
        spacing.right
    } else {
        spacing.bottom
    }
}

fn point_axis(point: Point, horizontal: bool) -> f64 {
    if horizontal { point.x } else { point.y }
}

fn move_point(point: &mut Point, distance: f64, horizontal: bool) {
    if horizontal {
        point.x += distance
    } else {
        point.y += distance
    }
}

/// The route portion of upstream `shiftDown`, before any object translations.
/// Container growth has already happened when these endpoint guards run.
fn shift_down_routes(
    graph: &Graph,
    boxes: &BTreeMap<NodeId, Rect>,
    routes: &mut BTreeMap<EdgeId, Vec<Point>>,
    position: f64,
    distance: f64,
    horizontal: bool,
) {
    for (id, edge) in graph.edges() {
        let (Some(source), Some(target), Some(route)) = (
            boxes.get(&edge.source),
            boxes.get(&edge.target),
            routes.get_mut(&id).filter(|route| !route.is_empty()),
        ) else {
            continue;
        };
        let last = route.len() - 1;
        for (index, object) in [(0, *source), (last, *target)] {
            let coordinate = point_axis(route[index], horizontal);
            if position <= coordinate {
                let on_static_object =
                    coordinate == end(object, horizontal) && start(object, horizontal) < position;
                if !on_static_object {
                    move_point(&mut route[index], distance, horizontal);
                }
            }
        }
        for point in route.iter_mut().take(last).skip(1) {
            if position <= point_axis(*point, horizontal) {
                move_point(point, distance, horizontal);
            }
        }
    }
}

/// The route portion of upstream `shiftUp`, before any object translations.
fn shift_up_routes(
    graph: &Graph,
    boxes: &BTreeMap<NodeId, Rect>,
    routes: &mut BTreeMap<EdgeId, Vec<Point>>,
    position: f64,
    distance: f64,
    horizontal: bool,
) {
    for (id, edge) in graph.edges() {
        let (Some(source), Some(target), Some(route)) = (
            boxes.get(&edge.source),
            boxes.get(&edge.target),
            routes.get_mut(&id).filter(|route| !route.is_empty()),
        ) else {
            continue;
        };
        let last = route.len() - 1;
        for (index, object, is_target) in [(0, *source, false), (last, *target, true)] {
            let coordinate = point_axis(route[index], horizontal);
            if coordinate <= position {
                // v0.9.0's vertical destination guard compares against its
                // top, not its bottom. Preserve this source asymmetry.
                let static_limit = if !horizontal && is_target {
                    start(object, horizontal)
                } else {
                    end(object, horizontal)
                };
                let on_static_object =
                    coordinate == start(object, horizontal) && position < static_limit;
                if !on_static_object {
                    move_point(&mut route[index], -distance, horizontal);
                }
            }
        }
        for point in route.iter_mut().take(last).skip(1) {
            if point_axis(*point, horizontal) <= position {
                move_point(point, -distance, horizontal);
            }
        }
    }
}

/// Translate Object.Spacing(), including positionLabelsIcons defaults.
/// Unlike TALA's content insets, only the decoration's selected side grows.
pub(super) fn object_spacing(graph: &Graph, id: NodeId) -> (Insets, Insets) {
    let Some(node) = graph.node(id) else {
        return (Insets::uniform(0.0), Insets::uniform(0.0));
    };
    let container = has_rankable_children(graph, id);
    let has_label = node.label_size.is_some()
        && !matches!(
            node.shape,
            ShapeKind::Text | ShapeKind::Code | ShapeKind::Class | ShapeKind::SqlTable
        );
    let mut label_position = node.label_position;
    let mut icon_position = node.icon_position;
    let mut container_icon_default = false;
    if node.has_icon && icon_position.is_none() {
        icon_position = Some(
            // positionLabelsIcons: SQLTable, Class or a non-empty Language.
            // Code shapes always carry one (compile.go sets "text" for an
            // explicit code shape); a plain text shape has none.
            if container
                || matches!(
                    node.shape,
                    ShapeKind::Class | ShapeKind::SqlTable | ShapeKind::Code
                )
                || graph.node_has_language(id)
            {
                LabelPosition::OutsideTopLeft
            } else {
                LabelPosition::InsideMiddleCenter
            },
        );
        if container && label_position == LabelPosition::Unset {
            label_position = LabelPosition::OutsideTopRight;
            container_icon_default = true;
        }
    }
    if has_label && label_position == LabelPosition::Unset && !container_icon_default {
        label_position = if container {
            LabelPosition::OutsideTopCenter
        } else if matches!(node.shape, ShapeKind::Image | ShapeKind::Person) {
            LabelPosition::OutsideBottomCenter
        } else if node.has_icon {
            LabelPosition::InsideTopCenter
        } else {
            LabelPosition::InsideMiddleCenter
        };
        if let Some(size) = node.label_size
            && (size.width > node.size.width || size.height > node.size.height)
        {
            label_position = if container {
                LabelPosition::OutsideTopCenter
            } else {
                LabelPosition::OutsideBottomCenter
            };
        }
    }
    let mut margin = Insets::uniform(0.0);
    let mut padding = Insets::uniform(0.0);
    if has_label && let Some(size) = node.label_size {
        apply_decoration(
            &mut margin,
            &mut padding,
            label_position,
            if size.width > 0.0 {
                size.width + 10.0
            } else {
                0.0
            },
            if size.height > 0.0 {
                size.height + 10.0
            } else {
                0.0
            },
        );
    }
    if node.has_icon && node.shape != ShapeKind::Image {
        apply_decoration(
            &mut margin,
            &mut padding,
            icon_position.unwrap_or(LabelPosition::Unset),
            74.0,
            74.0,
        );
    }
    let (dx, dy) = super::modifier_element_adjustments(node);
    margin.right += dx;
    margin.top += dy;
    (margin, padding)
}

fn apply_decoration(
    margin: &mut Insets,
    padding: &mut Insets,
    position: LabelPosition,
    width: f64,
    height: f64,
) {
    use LabelPosition::*;
    let (side, value) = match position {
        OutsideTopLeft | OutsideTopCenter | OutsideTopRight => (&mut margin.top, height),
        OutsideBottomLeft | OutsideBottomCenter | OutsideBottomRight => {
            (&mut margin.bottom, height)
        }
        OutsideLeftTop | OutsideLeftMiddle | OutsideLeftBottom => (&mut margin.left, width),
        OutsideRightTop | OutsideRightMiddle | OutsideRightBottom => (&mut margin.right, width),
        InsideTopLeft | InsideTopCenter | InsideTopRight => (&mut padding.top, height),
        InsideBottomLeft | InsideBottomCenter | InsideBottomRight => (&mut padding.bottom, height),
        InsideMiddleLeft => (&mut padding.left, width),
        InsideMiddleRight => (&mut padding.right, width),
        _ => return,
    };
    *side = side.max(value);
}

struct Ranks {
    layers: Vec<Vec<NodeId>>,
    objects: BTreeMap<NodeId, usize>,
    starts: BTreeMap<NodeId, usize>,
    ends: BTreeMap<NodeId, usize>,
}

fn get_ranks(
    graph: &Graph,
    boxes: &BTreeMap<NodeId, Rect>,
    active: &[NodeId],
    horizontal: bool,
) -> Ranks {
    let mut aligned = active
        .iter()
        .copied()
        .filter(|id| !has_rankable_children(graph, *id))
        .map(|id| {
            let rect = boxes[&id];
            let span = if horizontal {
                rect.size.width
            } else {
                rect.size.height
            };
            (id, (start(rect, horizontal) + span / 2.0).ceil())
        })
        .collect::<Vec<_>>();
    aligned.stable_sort_by(|left, right| left.1.total_cmp(&right.1));
    let mut ranks = Ranks {
        layers: Vec::new(),
        objects: BTreeMap::new(),
        starts: BTreeMap::new(),
        ends: BTreeMap::new(),
    };
    let mut previous_center = None;
    for (id, center) in aligned {
        if previous_center != Some(center) {
            ranks.layers.push(Vec::new());
            previous_center = Some(center);
        }
        let rank = ranks.layers.len() - 1;
        ranks.layers[rank].push(id);
        ranks.objects.insert(id, rank);
        let mut parent = graph.node(id).and_then(|node| node.parent);
        while let Some(id) = parent {
            if boxes.contains_key(&id) {
                ranks
                    .starts
                    .entry(id)
                    .and_modify(|value| *value = (*value).min(rank))
                    .or_insert(rank);
                ranks
                    .ends
                    .entry(id)
                    .and_modify(|value| *value = (*value).max(rank))
                    .or_insert(rank);
            }
            parent = graph.node(id).and_then(|node| node.parent);
        }
    }
    ranks
}

/// Apply the source adapter's flow-axis spacing, from the last rank upward.
pub(super) fn adjust_rank_spacing(
    graph: &Graph,
    boxes: &mut BTreeMap<NodeId, Rect>,
    routes: &mut BTreeMap<EdgeId, Vec<Point>>,
    rank_sep: f64,
    horizontal: bool,
) {
    let active = active_nodes(graph, boxes);
    let ranks = get_ranks(graph, boxes, &active, horizontal);
    // Go walks parent.ChildrenArray for each starting/ending ancestor.
    // Keep the active objects' encounter order without rescanning unrelated
    // objects every time that ancestor appears in the frontier.
    let mut children = BTreeMap::<NodeId, Vec<NodeId>>::new();
    for &id in &active {
        if let Some(parent) = graph.node(id).and_then(|node| node.parent) {
            children.entry(parent).or_default().push(id);
        }
    }
    for rank in (0..ranks.layers.len()).rev() {
        let mut starting = Vec::new();
        let mut ending = Vec::new();
        for &id in &ranks.layers[rank] {
            let Some(parent) = graph
                .node(id)
                .and_then(|node| node.parent)
                .filter(|id| boxes.contains_key(id))
            else {
                continue;
            };
            if ranks.starts.get(&parent) == Some(&rank) {
                starting.push(parent);
            }
            if ranks.ends.get(&parent) == Some(&rank) {
                ending.push(parent);
            }
        }
        let mut start_positions = BTreeMap::<NodeId, f64>::new();
        while !starting.is_empty() {
            let mut ancestors = Vec::new();
            for parent in starting {
                let (_, padding) = object_spacing(graph, parent);
                let mut position = start(boxes[&parent], horizontal)
                    - (before(padding, horizontal) - rank_sep / 2.0).max(0.0);
                for &child in children.get(&parent).into_iter().flatten() {
                    let child_rank = ranks
                        .objects
                        .get(&child)
                        .or_else(|| ranks.starts.get(&child));
                    if child_rank.copied().unwrap_or(0) != rank {
                        continue;
                    }
                    let (margin, _) = object_spacing(graph, child);
                    position = position.min(
                        start(boxes[&child], horizontal)
                            - before(margin, horizontal)
                            - before(padding, horizontal),
                    );
                }
                start_positions
                    .entry(parent)
                    .and_modify(|value| *value = value.min(position))
                    .or_insert(position);
                if let Some(parent) = graph
                    .node(parent)
                    .and_then(|node| node.parent)
                    .filter(|id| boxes.contains_key(id))
                {
                    ancestors.push(parent);
                }
            }
            starting = ancestors;
        }
        let mut end_positions = BTreeMap::<NodeId, f64>::new();
        while !ending.is_empty() {
            let mut ancestors = Vec::new();
            for parent in ending {
                let (_, padding) = object_spacing(graph, parent);
                let mut position =
                    end(boxes[&parent], horizontal) + after(padding, horizontal) - rank_sep / 2.0;
                for &child in children.get(&parent).into_iter().flatten() {
                    let child_rank = ranks.objects.get(&child).or_else(|| ranks.ends.get(&child));
                    if child_rank.copied().unwrap_or(0) != rank {
                        continue;
                    }
                    let (margin, _) = object_spacing(graph, child);
                    position = position.max(
                        end(boxes[&child], horizontal)
                            + after(margin, horizontal)
                            + after(padding, horizontal),
                    );
                }
                end_positions
                    .entry(parent)
                    .and_modify(|value| *value = value.max(position))
                    .or_insert(position);
                if let Some(parent) = graph
                    .node(parent)
                    .and_then(|node| node.parent)
                    .filter(|id| boxes.contains_key(id))
                {
                    ancestors.push(parent);
                }
            }
            ending = ancestors;
        }
        let mut end_order = end_positions.into_iter().collect::<Vec<_>>();
        end_order.stable_sort_by(|left, right| right.1.total_cmp(&left.1));
        for (ancestor, desired) in end_order {
            let position = end(boxes[&ancestor], horizontal);
            let delta = desired - position;
            if delta <= 0.0 {
                continue;
            }
            for &id in &active {
                if has_rankable_children(graph, id)
                    && ranks.starts.get(&id).is_some_and(|first| *first <= rank)
                    && ranks.ends.get(&id).is_some_and(|last| rank <= *last)
                    && position <= end(boxes[&id], horizontal)
                {
                    grow_box(boxes.get_mut(&id).unwrap(), delta, horizontal);
                }
            }
            shift_down_routes(graph, boxes, routes, position, delta, horizontal);
            for &id in &active {
                if position <= start(boxes[&id], horizontal) {
                    move_box(boxes.get_mut(&id).unwrap(), delta, horizontal);
                }
            }
        }
        let mut start_order = start_positions.into_iter().collect::<Vec<_>>();
        start_order.stable_sort_by(|left, right| left.1.total_cmp(&right.1));
        for (ancestor, desired) in start_order {
            let position = start(boxes[&ancestor], horizontal);
            let delta = position - desired;
            if delta <= 0.0 {
                continue;
            }
            for &id in &active {
                if has_rankable_children(graph, id)
                    && ranks.starts.get(&id).is_some_and(|first| *first <= rank)
                    && ranks.ends.get(&id).is_some_and(|last| rank <= *last)
                    && start(boxes[&id], horizontal) <= position
                {
                    grow_box(boxes.get_mut(&id).unwrap(), delta, horizontal);
                }
            }
            shift_up_routes(graph, boxes, routes, position, delta, horizontal);
            for &id in &active {
                if start(boxes[&id], horizontal) <= position {
                    move_box(boxes.get_mut(&id).unwrap(), -delta, horizontal);
                }
            }
        }
    }
}

const NO_POSITION: u32 = u32::MAX;

/// One incident edge of an active object: the edge, the object at its other
/// end (itself for a self-loop) and whether this object is the edge's source.
#[derive(Clone, Copy)]
struct Incident {
    edge: u32,
    other: u32,
    is_source: bool,
}

/// d2dagrelayout/cross_rank.go's crossRankShifter. Objects are addressed by
/// their position in `active` (Go's g.Objects order); the per-shift sets are
/// epoch marks, parents, children and incident edges are indexed once per
/// pass, and `check_below` searches the objects sorted along the shift axis
/// (cross_rank_axis.go) instead of testing every object.
struct CrossShifter<'a> {
    graph: &'a Graph,
    active: &'a [NodeId],
    horizontal: bool,
    /// Test every object in `check_below` (tests compare it with the search).
    scan_all: bool,
    rects: Vec<Rect>,
    /// Position of the parent, or `NO_POSITION` without an active parent.
    parent: Vec<u32>,
    child_start: Vec<u32>,
    child_list: Vec<u32>,
    incident_start: Vec<u32>,
    incident_list: Vec<Incident>,
    /// Routes by edge index; edges without a published route stay `None`.
    routes: Vec<Option<&'a mut Vec<Point>>>,

    epoch: u32,
    seen: Vec<u32>,
    shifted: Vec<u32>,
    needs_move: Vec<u32>,
    grown: Vec<u32>,
    increased_mark: Vec<u32>,
    edge_shifted: Vec<u32>,

    /// cross_rank_axis.go axisOrder: `axis_key[i]` is the axis coordinate of
    /// object `i` from before the shift in progress, and `axis_order` lists
    /// the objects with a non-NaN key by increasing key. Within one shift an
    /// object's coordinate changes only when it is shifted, and a shifted
    /// object is seen, which `check_below` never queues; growing changes only
    /// a size. So the key equals the live coordinate of everything
    /// `check_below` can queue.
    axis_key: Vec<f64>,
    axis_order: Vec<u32>,
    axis_built: bool,
    axis_tmp: Vec<u32>,
    candidates: Vec<u32>,

    // The shift in progress.
    root: u32,
    start: f64,
    distance: f64,
    margin: bool,
    queue: Vec<u32>,
    head: usize,
    seen_order: Vec<u32>,
    moved_order: Vec<u32>,
    increased: Vec<u32>,
}

impl<'a> CrossShifter<'a> {
    fn new(
        graph: &'a Graph,
        active: &'a [NodeId],
        boxes: &BTreeMap<NodeId, Rect>,
        routes: &'a mut BTreeMap<EdgeId, Vec<Point>>,
        horizontal: bool,
        scan_all: bool,
    ) -> Self {
        let count = active.len();
        let mut position = vec![NO_POSITION; graph.nodes.len()];
        for (index, id) in active.iter().enumerate() {
            position[id.0 as usize] = index as u32;
        }
        let position_of = |id: NodeId| position.get(id.0 as usize).copied().unwrap_or(NO_POSITION);
        let rects = active.iter().map(|id| boxes[id]).collect::<Vec<_>>();
        let parent = active
            .iter()
            .map(|id| {
                graph
                    .node(*id)
                    .and_then(|node| node.parent)
                    .map_or(NO_POSITION, position_of)
            })
            .collect::<Vec<_>>();

        // Children in `active` order, as the full scan found them.
        let mut child_start = vec![0u32; count + 1];
        for &parent in &parent {
            if parent != NO_POSITION {
                child_start[parent as usize + 1] += 1;
            }
        }
        for index in 1..=count {
            child_start[index] += child_start[index - 1];
        }
        let mut next = child_start.clone();
        let mut child_list = vec![0u32; child_start[count] as usize];
        for (child, &parent) in parent.iter().enumerate() {
            if parent != NO_POSITION {
                child_list[next[parent as usize] as usize] = child as u32;
                next[parent as usize] += 1;
            }
        }

        // Incident edges in graph edge order, a self-loop once
        // (cross_rank.go newCrossRankIndex).
        let endpoints = graph
            .edges()
            .map(|(id, edge)| (id.0, position_of(edge.source), position_of(edge.target)))
            .filter(|&(_, source, target)| source != NO_POSITION && target != NO_POSITION)
            .collect::<Vec<_>>();
        let mut incident_start = vec![0u32; count + 1];
        for &(_, source, target) in &endpoints {
            incident_start[source as usize + 1] += 1;
            if source != target {
                incident_start[target as usize + 1] += 1;
            }
        }
        for index in 1..=count {
            incident_start[index] += incident_start[index - 1];
        }
        let mut next = incident_start.clone();
        let mut incident_list = vec![
            Incident {
                edge: 0,
                other: 0,
                is_source: false,
            };
            incident_start[count] as usize
        ];
        for &(edge, source, target) in &endpoints {
            incident_list[next[source as usize] as usize] = Incident {
                edge,
                other: target,
                is_source: true,
            };
            next[source as usize] += 1;
            if source != target {
                incident_list[next[target as usize] as usize] = Incident {
                    edge,
                    other: source,
                    is_source: false,
                };
                next[target as usize] += 1;
            }
        }

        let edge_count = graph.edges.len();
        let mut route_refs = Vec::new();
        route_refs.resize_with(edge_count, || None);
        for (id, route) in routes.iter_mut() {
            if let Some(slot) = route_refs.get_mut(id.0 as usize) {
                *slot = Some(route);
            }
        }

        Self {
            graph,
            active,
            horizontal,
            scan_all,
            rects,
            parent,
            child_start,
            child_list,
            incident_start,
            incident_list,
            routes: route_refs,
            epoch: 0,
            seen: vec![0; count],
            shifted: vec![0; count],
            needs_move: vec![0; count],
            grown: vec![0; count],
            increased_mark: vec![0; count],
            edge_shifted: vec![0; edge_count],
            axis_key: Vec::new(),
            axis_order: Vec::new(),
            axis_built: false,
            axis_tmp: Vec::new(),
            candidates: Vec::new(),
            root: 0,
            start: 0.0,
            distance: 0.0,
            margin: false,
            queue: Vec::new(),
            head: 0,
            seen_order: Vec::new(),
            moved_order: Vec::new(),
            increased: Vec::new(),
        }
    }

    fn enqueue(&mut self, position: u32) {
        if self.seen[position as usize] != self.epoch {
            self.queue.push(position);
        }
    }

    fn build_axis_order(&mut self) {
        let horizontal = self.horizontal;
        self.axis_key.clear();
        self.axis_key
            .extend(self.rects.iter().map(|rect| start(*rect, horizontal)));
        self.axis_order.clear();
        self.axis_order.extend(
            (0..self.rects.len() as u32).filter(|&index| !self.axis_key[index as usize].is_nan()),
        );
        let key = &self.axis_key;
        self.axis_order
            .sort_by(|&left, &right| key[left as usize].total_cmp(&key[right as usize]));
        self.axis_built = true;
    }

    /// cross_rank_axis.go moveShifted: re-key the objects the finished shift
    /// moved. They keep their order among themselves (adding the distance is
    /// monotonic), so merging them back restores the sort in linear time.
    fn move_shifted(&mut self) {
        if !self.axis_built {
            return;
        }
        let epoch = self.epoch;
        let mut moved = false;
        let mut rebuild = false;
        for index in 0..self.rects.len() {
            if self.shifted[index] == epoch {
                let old = self.axis_key[index];
                let new = start(self.rects[index], self.horizontal);
                self.axis_key[index] = new;
                moved = true;
                if new.is_nan() && !old.is_nan() {
                    rebuild = true;
                }
            }
        }
        if !moved {
            return;
        }
        if rebuild {
            self.build_axis_order();
            return;
        }
        let mut shifted = std::mem::take(&mut self.axis_tmp);
        shifted.clear();
        let mut kept = 0;
        for cursor in 0..self.axis_order.len() {
            let index = self.axis_order[cursor];
            if self.shifted[index as usize] == epoch {
                shifted.push(index);
            } else {
                self.axis_order[kept] = index;
                kept += 1;
            }
        }
        // Merge from the back: axis_order[..kept] and shifted are both sorted.
        let key = &self.axis_key;
        let mut out = self.axis_order.len();
        let mut remaining = shifted.len();
        while remaining > 0 {
            out -= 1;
            if kept > 0
                && key[self.axis_order[kept - 1] as usize] > key[shifted[remaining - 1] as usize]
            {
                self.axis_order[out] = self.axis_order[kept - 1];
                kept -= 1;
            } else {
                self.axis_order[out] = shifted[remaining - 1];
                remaining -= 1;
            }
        }
        self.axis_tmp = shifted;
    }

    /// Queue the objects below `id` that would come within the threshold
    /// after the shift, in `active` order.
    fn check_below(&mut self, id: u32) {
        let horizontal = self.horizontal;
        let current = self.rects[id as usize];
        let original_end = end(current, horizontal)
            - if self.shifted[id as usize] == self.epoch {
                self.distance
            } else {
                0.0
            };
        let limit = original_end + self.distance + 100.0;
        let crosses = |other_rect: Rect| {
            start(current, !horizontal) < end(other_rect, !horizontal)
                && start(other_rect, !horizontal) < end(current, !horizontal)
        };
        if !self.axis_built {
            for other in 0..self.rects.len() as u32 {
                let other_rect = self.rects[other as usize];
                if original_end < start(other_rect, horizontal)
                    && start(other_rect, horizontal) < limit
                    && crosses(other_rect)
                    && other != id
                    && !is_descendant(
                        self.graph,
                        self.active[id as usize],
                        self.active[other as usize],
                    )
                {
                    self.enqueue(other);
                }
            }
            return;
        }
        // cross_rank_axis.go queueInWindow: the unseen objects whose key lies
        // strictly between original_end and limit, queued in `active` order.
        let key = &self.axis_key;
        let order = &self.axis_order;
        let mut cursor = order.partition_point(|&index| !(key[index as usize] > original_end));
        let mut candidates = std::mem::take(&mut self.candidates);
        candidates.clear();
        while cursor < order.len() {
            let other = order[cursor];
            cursor += 1;
            if !(key[other as usize] < limit) {
                break;
            }
            if self.seen[other as usize] == self.epoch {
                continue;
            }
            if crosses(self.rects[other as usize])
                && other != id
                && !is_descendant(
                    self.graph,
                    self.active[id as usize],
                    self.active[other as usize],
                )
            {
                candidates.push(other);
            }
        }
        candidates.sort_unstable();
        self.queue.extend_from_slice(&candidates);
        self.candidates = candidates;
    }

    fn process_queue(&mut self) {
        let epoch = self.epoch;
        let horizontal = self.horizontal;
        let (start_position, distance) = (self.start, self.distance);
        while self.head < self.queue.len() {
            let id = self.queue[self.head];
            self.head += 1;
            let at = id as usize;
            if self.seen[at] == epoch {
                continue;
            }
            let current_start = start(self.rects[at], horizontal);
            let needs_move = self.needs_move[at] == epoch;
            if id != self.root && !needs_move && current_start < start_position {
                continue;
            }
            let shifts = needs_move
                || if self.margin {
                    start_position <= current_start
                } else {
                    start_position < current_start
                };
            if shifts {
                move_box(&mut self.rects[at], distance, horizontal);
                self.shifted[at] = epoch;
                self.moved_order.push(id);
            }
            self.seen[at] = epoch;
            self.seen_order.push(id);
            let parent = self.parent[at];
            if parent != NO_POSITION
                && !is_descendant(self.graph, self.active[at], self.active[self.root as usize])
            {
                self.enqueue(parent);
            }
            for cursor in self.child_start[at]..self.child_start[at + 1] {
                let child = self.child_list[cursor as usize];
                self.enqueue(child);
            }
            for cursor in self.incident_start[at]..self.incident_start[at + 1] {
                let Incident {
                    edge,
                    other,
                    is_source,
                } = self.incident_list[cursor as usize];
                if self.edge_shifted[edge as usize] == epoch {
                    continue;
                }
                self.edge_shifted[edge as usize] = epoch;
                if id == other {
                    if let Some(route) = self.routes[edge as usize].as_deref_mut() {
                        for point in route {
                            move_point(point, distance, horizontal);
                        }
                    }
                    continue;
                }
                if let Some(route) = self.routes[edge as usize]
                    .as_deref_mut()
                    .filter(|route| !route.is_empty())
                {
                    let far_index = if is_source { route.len() - 1 } else { 0 };
                    let far = point_axis(route[far_index], horizontal);
                    if start_position <= far
                        && end(self.rects[other as usize], horizontal) < far + distance
                    {
                        self.needs_move[other as usize] = epoch;
                    }
                    let near_index = if is_source { 0 } else { route.len() - 1 };
                    let near = point_axis(route[near_index], horizontal);
                    let special =
                        shifts && near < start(self.rects[at], horizontal) && near < start_position;
                    for (index, point) in route.iter_mut().enumerate() {
                        if (special && index == near_index)
                            || start_position <= point_axis(*point, horizontal)
                        {
                            move_point(point, distance, horizontal);
                        }
                    }
                }
                self.enqueue(other);
            }
            self.check_below(id);
        }
    }

    /// Move `root`, and what is reachable from it at or past `start_position`,
    /// by `distance`, and grow the containers that span `start_position`.
    /// For a margin shift, `self.increased` then holds the moved objects with
    /// no other moved object just above them.
    fn shift(&mut self, root: u32, start_position: f64, distance: f64, margin: bool) {
        let horizontal = self.horizontal;
        self.epoch += 1;
        let epoch = self.epoch;
        self.root = root;
        self.start = start_position;
        self.distance = distance;
        self.margin = margin;
        self.queue.clear();
        self.queue.push(root);
        self.head = 0;
        self.seen_order.clear();
        self.moved_order.clear();
        self.increased.clear();
        // The keys must be the coordinates from before this shift moves anything.
        if !self.scan_all && !self.axis_built {
            self.build_axis_order();
        }
        self.process_queue();
        #[cfg(feature = "diagnostic-traces")]
        super::diagnostics::cross_seen_order(
            self.graph,
            self.active[root as usize],
            start_position,
            distance,
            horizontal,
            margin,
            &self
                .seen_order
                .iter()
                .map(|&position| self.active[position as usize])
                .collect::<Vec<_>>(),
        );
        // Go's iterator retains the original eight-slot group when a small
        // seen map grows (internal/runtime/maps/table.go, Iter.Init/Next).
        // Collision processing may append more seen objects below, but entries
        // inserted into the replacement table are outside that iterator's group.
        let iteration_limit = if self.seen_order.len() <= 8 {
            8
        } else {
            usize::MAX
        };
        let mut cursor = 0;
        while cursor < self.seen_order.len().min(iteration_limit) {
            let id = self.seen_order[cursor];
            cursor += 1;
            let mut parent = self.parent[id as usize];
            while parent != NO_POSITION {
                let at = parent as usize;
                if self.shifted[at] == epoch || self.grown[at] == epoch {
                    break;
                }
                if start(self.rects[at], horizontal) < start_position {
                    grow_box(&mut self.rects[at], distance, horizontal);
                    self.grown[at] = epoch;
                    self.moved_order.push(parent);
                    self.check_below(parent);
                    self.process_queue();
                }
                parent = self.parent[at];
            }
        }
        self.move_shifted();
        if !margin {
            // Only margin shifts use the result, which reads but never writes.
            return;
        }
        // The result is a set: whether a moved object counts depends only on
        // the final positions of the moved objects, not on their order.
        for cursor in 0..self.moved_order.len() {
            let id = self.moved_order[cursor];
            if self.increased_mark[id as usize] == epoch {
                continue;
            }
            let current = self.rects[id as usize];
            let blocked = self.moved_order.iter().any(|&other| {
                if other == id {
                    return false;
                }
                let other_rect = self.rects[other as usize];
                if end(other_rect, !horizontal) < start(current, !horizontal)
                    || end(current, !horizontal) < start(other_rect, !horizontal)
                {
                    return false;
                }
                start(other_rect, horizontal) < start(current, horizontal)
                    && start(current, horizontal) < end(other_rect, horizontal) + 100.0
            });
            if !blocked {
                self.increased_mark[id as usize] = epoch;
                self.increased.push(id);
            }
        }
    }
}

/// Apply cross-axis margins/padding in source object order.
/// `horizontal` selects the axis being changed, as in upstream's helper.
pub(super) fn adjust_cross_rank_spacing(
    graph: &Graph,
    boxes: &mut BTreeMap<NodeId, Rect>,
    routes: &mut BTreeMap<EdgeId, Vec<Point>>,
    _rank_sep: f64,
    horizontal: bool,
) {
    adjust_cross_rank_spacing_with(graph, boxes, routes, horizontal, false);
}

/// `adjust_cross_rank_spacing`; `scan_all` makes `check_below` test every
/// object instead of searching the sorted axis (tests compare the two).
fn adjust_cross_rank_spacing_with(
    graph: &Graph,
    boxes: &mut BTreeMap<NodeId, Rect>,
    routes: &mut BTreeMap<EdgeId, Vec<Point>>,
    horizontal: bool,
    scan_all: bool,
) {
    let active = active_nodes(graph, boxes);
    let mut shifter = CrossShifter::new(graph, &active, boxes, routes, horizontal, scan_all);
    // The largest margin by which each object was already moved away from
    // the side being processed; 0 for an object that was never moved.
    let mut previous_before = vec![0.0f64; active.len()];
    let mut previous_after = vec![0.0f64; active.len()];
    for (at, &id) in active.iter().enumerate() {
        let node = graph.node(id).unwrap();
        if node.grid_rows.is_some() || node.grid_columns.is_some() {
            continue;
        }
        let position = at as u32;
        let (margin, padding) = object_spacing(graph, id);
        let margin_after = after(margin, horizontal) - previous_after[at];
        if margin_after > 0.0 {
            let plane = end(shifter.rects[at], horizontal);
            shifter.shift(position, plane, margin_after, true);
            for &moved in &shifter.increased {
                let previous = &mut previous_after[moved as usize];
                *previous = previous.max(margin_after);
            }
        }
        let padding_after = after(padding, horizontal);
        if padding_after > 0.0 {
            let plane = end(shifter.rects[at], horizontal);
            shifter.shift(position, plane, padding_after, false);
            grow_box(&mut shifter.rects[at], padding_after, horizontal);
        }
        let margin_before = before(margin, horizontal) - previous_before[at];
        if margin_before > 0.0 {
            let plane = start(shifter.rects[at], horizontal);
            shifter.shift(position, plane, margin_before, true);
            for &moved in &shifter.increased {
                let previous = &mut previous_before[moved as usize];
                *previous = previous.max(margin_before);
            }
        }
        let padding_before = before(padding, horizontal);
        if padding_before > 0.0 {
            let plane = start(shifter.rects[at], horizontal);
            shifter.shift(position, plane, padding_before, false);
            grow_box(&mut shifter.rects[at], padding_before, horizontal);
        }
    }
    let rects = shifter.rects;
    for (id, rect) in active.iter().zip(rects) {
        *boxes.get_mut(id).unwrap() = rect;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_rs_core::{Edge, Node, Size};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    fn axis_point(coordinate: f64, horizontal: bool) -> Point {
        if horizontal {
            Point {
                x: coordinate,
                y: 17.0,
            }
        } else {
            Point {
                x: 17.0,
                y: coordinate,
            }
        }
    }

    fn axis_rect(coordinate: f64, horizontal: bool) -> Rect {
        if horizontal {
            rect(coordinate, 0.0, 100.0, 20.0)
        } else {
            rect(0.0, coordinate, 20.0, 100.0)
        }
    }

    #[test]
    fn shift_down_preserves_static_endpoints_and_moves_bends_at_the_boundary() {
        for horizontal in [false, true] {
            let mut graph = Graph::default();
            let source = graph.add_node(Node::new("source", Size::default()));
            let target = graph.add_node(Node::new("target", Size::default()));
            let edge = graph.add_edge(Edge { source, target });
            let reverse = graph.add_edge(Edge {
                source: target,
                target: source,
            });
            let boxes = BTreeMap::from([
                (source, axis_rect(0.0, horizontal)),
                (target, axis_rect(200.0, horizontal)),
            ]);
            let points = [100.0, 99.0, 100.0, 150.0, 200.0]
                .map(|value| axis_point(value, horizontal))
                .to_vec();
            let mut routes = BTreeMap::from([
                (edge, points.clone()),
                (reverse, points.into_iter().rev().collect()),
            ]);
            shift_down_routes(&graph, &boxes, &mut routes, 100.0, 25.0, horizontal);
            let expected = [100.0, 99.0, 125.0, 175.0, 225.0]
                .map(|value| axis_point(value, horizontal))
                .to_vec();
            assert_eq!(routes[&edge], expected);
            assert_eq!(
                routes[&reverse],
                expected.into_iter().rev().collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn shift_up_preserves_v090_vertical_destination_guard() {
        for horizontal in [false, true] {
            let mut graph = Graph::default();
            let source = graph.add_node(Node::new("source", Size::default()));
            let target = graph.add_node(Node::new("target", Size::default()));
            let edge = graph.add_edge(Edge { source, target });
            let boxes = BTreeMap::from([
                (source, axis_rect(0.0, horizontal)),
                (target, axis_rect(0.0, horizontal)),
            ]);
            let mut routes = BTreeMap::from([(
                edge,
                [0.0, -1.0, 0.0, 1.0, 0.0]
                    .map(|value| axis_point(value, horizontal))
                    .to_vec(),
            )]);
            shift_up_routes(&graph, &boxes, &mut routes, 0.0, 25.0, horizontal);
            // Source shiftUp keeps the horizontal destination on its static
            // side, but its vertical destination guard does not keep it.
            let target_coordinate = if horizontal { 0.0 } else { -25.0 };
            assert_eq!(
                routes[&edge],
                [0.0, -26.0, -25.0, 1.0, target_coordinate]
                    .map(|value| axis_point(value, horizontal))
                    .to_vec()
            );
        }
    }

    #[test]
    fn icon_and_label_spacing_share_one_side_and_modifiers_add_afterward() {
        let mut graph = Graph::default();
        let mut node = Node::new(
            "label",
            Size {
                width: 100.0,
                height: 100.0,
            },
        );
        node.label_size = Some(Size {
            width: 90.0,
            height: 20.0,
        });
        node.label_position = LabelPosition::InsideMiddleLeft;
        node.has_icon = true;
        node.icon_position = Some(LabelPosition::InsideMiddleLeft);
        node.is_3d = true;
        node.shape = ShapeKind::Hexagon;
        let id = graph.add_node(node);
        let (margin, padding) = object_spacing(&graph, id);
        assert_eq!(
            padding,
            Insets {
                left: 100.0,
                ..Insets::uniform(0.0)
            }
        );
        assert_eq!(
            margin,
            Insets {
                right: 15.0,
                top: 7.0,
                ..Insets::uniform(0.0)
            }
        );
        graph.node_mut(id).unwrap().shape = ShapeKind::Image;
        graph.node_mut(id).unwrap().label_size = None;
        graph.node_mut(id).unwrap().is_3d = false;
        assert_eq!(
            object_spacing(&graph, id),
            (Insets::uniform(0.0), Insets::uniform(0.0))
        );
    }

    #[test]
    fn rank_spacing_grows_parent_and_moves_earlier_ranks_for_outside_icon() {
        let mut graph = Graph::default();
        let parent = graph.add_node(Node::new(
            "parent",
            Size {
                width: 100.0,
                height: 120.0,
            },
        ));
        let child = graph.add_node(Node::new(
            "parent.child",
            Size {
                width: 20.0,
                height: 20.0,
            },
        ));
        let earlier = graph.add_node(Node::new(
            "earlier",
            Size {
                width: 20.0,
                height: 20.0,
            },
        ));
        let node = graph.node_mut(child).unwrap();
        node.parent = Some(parent);
        node.has_icon = true;
        node.icon_position = Some(LabelPosition::OutsideTopCenter);
        let mut boxes = BTreeMap::from([
            (parent, rect(0.0, 100.0, 100.0, 120.0)),
            (child, rect(40.0, 150.0, 20.0, 20.0)),
            (earlier, rect(200.0, 0.0, 20.0, 20.0)),
        ]);
        let edge = graph.add_edge(Edge {
            source: earlier,
            target: child,
        });
        let mut routes = BTreeMap::from([(
            edge,
            vec![
                Point { x: 210.0, y: 20.0 },
                Point { x: 150.0, y: 73.0 },
                Point { x: 100.0, y: 100.0 },
                Point { x: 50.0, y: 150.0 },
            ],
        )]);
        adjust_rank_spacing(&graph, &mut boxes, &mut routes, 100.0, false);
        assert_eq!(boxes[&parent], rect(0.0, 76.0, 100.0, 144.0));
        assert_eq!(boxes[&child].origin.y, 150.0);
        assert_eq!(boxes[&earlier].origin.y, -24.0);
        assert_eq!(
            routes[&edge],
            vec![
                Point { x: 210.0, y: -4.0 },
                Point { x: 150.0, y: 49.0 },
                Point { x: 100.0, y: 76.0 },
                Point { x: 50.0, y: 150.0 },
            ]
        );
        assert!(graph.edge_route(edge).is_empty());
    }

    #[test]
    fn outside_margin_moves_neighbors_and_grows_parent_once() {
        let mut graph = Graph::default();
        let parent = graph.add_node(Node::new(
            "parent",
            Size {
                width: 260.0,
                height: 120.0,
            },
        ));
        let first = graph.add_node(Node::new(
            "parent.first",
            Size {
                width: 100.0,
                height: 20.0,
            },
        ));
        let second = graph.add_node(Node::new(
            "parent.second",
            Size {
                width: 100.0,
                height: 20.0,
            },
        ));
        for id in [first, second] {
            graph.node_mut(id).unwrap().parent = Some(parent);
        }
        let node = graph.node_mut(first).unwrap();
        node.has_icon = true;
        node.icon_position = Some(LabelPosition::OutsideLeftMiddle);
        let mut boxes = BTreeMap::from([
            (parent, rect(0.0, 0.0, 260.0, 120.0)),
            (first, rect(20.0, 50.0, 100.0, 20.0)),
            (second, rect(140.0, 50.0, 100.0, 20.0)),
        ]);
        adjust_cross_rank_spacing(&graph, &mut boxes, &mut BTreeMap::new(), 100.0, true);
        assert_eq!(boxes[&first].origin.x, 94.0);
        assert_eq!(boxes[&second].origin.x, 214.0);
        assert_eq!(boxes[&parent].size.width, 334.0);
    }

    #[test]
    fn cross_spacing_publishes_routes_and_forces_the_far_endpoint_once() {
        let mut graph = Graph::default();
        let source = graph.add_node(Node::new("source", Size::default()));
        let target = graph.add_node(Node::new("target", Size::default()));
        let node = graph.node_mut(source).unwrap();
        node.has_icon = true;
        node.icon_position = Some(LabelPosition::OutsideLeftMiddle);
        let edge = graph.add_edge(Edge { source, target });
        let self_edge = graph.add_edge(Edge {
            source,
            target: source,
        });
        let mut boxes = BTreeMap::from([
            (source, rect(100.0, 0.0, 20.0, 20.0)),
            (target, rect(0.0, 100.0, 150.0, 20.0)),
        ]);
        let mut routes = BTreeMap::from([
            (
                edge,
                vec![
                    Point { x: 90.0, y: 10.0 },
                    Point { x: 120.0, y: 60.0 },
                    Point { x: 130.0, y: 100.0 },
                ],
            ),
            (
                self_edge,
                vec![
                    Point { x: 90.0, y: 5.0 },
                    Point { x: 100.0, y: -10.0 },
                    Point { x: 120.0, y: 5.0 },
                ],
            ),
        ]);
        adjust_cross_rank_spacing(&graph, &mut boxes, &mut routes, 100.0, true);
        assert_eq!(boxes[&source].origin.x, 174.0);
        // This node begins behind the shifting plane. Its incoming route
        // endpoint would leave the box, so upstream forces the node to move.
        assert_eq!(boxes[&target].origin.x, 74.0);
        assert_eq!(
            routes[&edge],
            vec![
                Point { x: 164.0, y: 10.0 },
                Point { x: 194.0, y: 60.0 },
                Point { x: 204.0, y: 100.0 },
            ]
        );
        assert_eq!(
            routes[&self_edge],
            vec![
                Point { x: 164.0, y: 5.0 },
                Point { x: 174.0, y: -10.0 },
                Point { x: 194.0, y: 5.0 },
            ]
        );
        assert!(graph.edge_route(edge).is_empty());
    }

    #[test]
    fn cross_spacing_axis_search_matches_the_full_scan() {
        // d2dagrelayout/cross_rank_test.go compares the same two variants.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        let positions = [
            LabelPosition::OutsideLeftMiddle,
            LabelPosition::OutsideTopLeft,
            LabelPosition::OutsideTopRight,
            LabelPosition::OutsideTopCenter,
            LabelPosition::OutsideBottomCenter,
            LabelPosition::InsideTopCenter,
            LabelPosition::InsideMiddleCenter,
        ];
        let mut changed = 0;
        for _ in 0..300 {
            let mut graph = Graph::default();
            let count = 4 + next(36);
            let mut ids = Vec::new();
            let mut boxes = BTreeMap::new();
            for index in 0..count {
                let size = Size {
                    width: (20 + 10 * next(14)) as f64,
                    height: (20 + 10 * next(14)) as f64,
                };
                let id = graph.add_node(Node::new(format!("n{index}"), size));
                let parent = (index > 0 && next(3) == 0).then(|| ids[next(index)]);
                let node = graph.node_mut(id).unwrap();
                node.parent = parent;
                if next(2) == 0 {
                    node.has_icon = true;
                    if next(4) != 0 {
                        node.icon_position = Some(positions[next(positions.len())]);
                    }
                }
                if next(3) == 0 {
                    node.label_size = Some(Size {
                        width: (10 * next(20)) as f64,
                        height: (10 * next(5)) as f64,
                    });
                }
                // A coarse grid gives many equal coordinates and overlaps.
                boxes.insert(
                    id,
                    rect(
                        (10 * next(50)) as f64,
                        (10 * next(50)) as f64,
                        size.width,
                        size.height,
                    ),
                );
                ids.push(id);
            }
            let mut routes = BTreeMap::new();
            for _ in 0..next(count + 1) {
                let source = ids[next(count)];
                let target = ids[next(count)];
                let edge = graph.add_edge(Edge { source, target });
                if next(8) != 0 {
                    let route = (0..2 + next(3))
                        .map(|_| Point {
                            x: (10 * next(60)) as f64,
                            y: (10 * next(60)) as f64,
                        })
                        .collect::<Vec<_>>();
                    routes.insert(edge, route);
                }
            }
            let bits = |boxes: &BTreeMap<NodeId, Rect>, routes: &BTreeMap<EdgeId, Vec<Point>>| {
                let boxes = boxes
                    .iter()
                    .map(|(id, rect)| {
                        (
                            *id,
                            [
                                rect.origin.x.to_bits(),
                                rect.origin.y.to_bits(),
                                rect.size.width.to_bits(),
                                rect.size.height.to_bits(),
                            ],
                        )
                    })
                    .collect::<Vec<_>>();
                let routes = routes
                    .iter()
                    .map(|(id, route)| {
                        (
                            *id,
                            route
                                .iter()
                                .map(|point| [point.x.to_bits(), point.y.to_bits()])
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect::<Vec<_>>();
                (boxes, routes)
            };
            for horizontal in [false, true] {
                let (mut scanned_boxes, mut scanned_routes) = (boxes.clone(), routes.clone());
                adjust_cross_rank_spacing_with(
                    &graph,
                    &mut scanned_boxes,
                    &mut scanned_routes,
                    horizontal,
                    true,
                );
                let (mut searched_boxes, mut searched_routes) = (boxes.clone(), routes.clone());
                adjust_cross_rank_spacing_with(
                    &graph,
                    &mut searched_boxes,
                    &mut searched_routes,
                    horizontal,
                    false,
                );
                assert_eq!(
                    bits(&scanned_boxes, &scanned_routes),
                    bits(&searched_boxes, &searched_routes)
                );
                if bits(&scanned_boxes, &scanned_routes) != bits(&boxes, &routes) {
                    changed += 1;
                }
            }
        }
        assert!(changed > 300, "only {changed} passes moved anything");
    }
}
