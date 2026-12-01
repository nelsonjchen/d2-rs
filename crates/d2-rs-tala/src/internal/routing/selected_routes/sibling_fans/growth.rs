// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! v0.10.1 sibling_face_growth.go.
use super::{
    ArenaGraph, EdgeId, FanPass, Graph, MARKER_PITCH, NodeId, Orientation, Point, Rect,
    RouteStageError, adjacent, coord, edge, endpoint_face, face, length, node_box, port_interior,
    restore_headers, route, route_fan, route_headers,
};
use crate::LabelPosition;
use crate::internal::shared_topology::OwnerNodePointSnapshot;
use std::collections::BTreeMap;

const NODE_GAP: f64 = 20.0;

pub(super) struct FaceGrowth<'a> {
    input: &'a Graph,
    envelope: Option<(Point, Point)>,
    prior: BTreeMap<NodeId, BoxSnapshot>,
}

impl<'a> FaceGrowth<'a> {
    pub(super) fn new(input: &'a Graph) -> Self {
        Self {
            input,
            envelope: None,
            prior: BTreeMap::new(),
        }
    }

    pub(super) fn changed(&self) -> bool {
        !self.prior.is_empty()
    }

    pub(super) fn restore(&mut self, graph: &mut ArenaGraph) {
        for (id, bounds) in std::mem::take(&mut self.prior) {
            bounds.restore(graph, id);
        }
    }

    pub(super) fn fit_face(
        &mut self,
        graph: &mut ArenaGraph,
        pass: &FanPass<'_, '_>,
        hub: NodeId,
        group: &mut [EdgeId],
        dir: Orientation,
    ) -> Result<(), RouteStageError> {
        let node = &graph.nodes[hub.0 as usize];
        if node.edges.len() != group.len()
            || node.is_container
            || node.fixed_top_left.is_some()
            || !node.nears.is_empty()
            || node.shape.has_unit_aspect_ratio()
            || node.has_icon
            || (node.label_text_present
                && node.label_size.is_some_and(|label| {
                    node.label_position != LabelPosition::InsideMiddleCenter
                        || label.width > node.rect.size.width
                        || label.height > node.rect.size.height
                }))
        {
            return Ok(());
        }
        let bounds = node_box(graph, hub);
        let low = face(bounds, dir, true, 0.0).y;
        let high = face(bounds, dir, true, 1.0).y;
        let center = (low + high) / 2.0;
        let (hub_low, hub_high) = port_interior(low, high);
        let mut targets = [false; 2];
        let mut need = high - low;
        for &id in group.iter() {
            let e = edge(graph, id);
            if e.route.len() <= 2 {
                continue;
            }
            let peer = node_box(graph, adjacent(e, hub));
            let begin = face(peer, dir, false, 0.0).y;
            let end = face(peer, dir, false, 1.0).y;
            if begin >= high || end <= low {
                continue;
            }
            let (peer_low, peer_high) = port_interior(begin, end);
            if peer_low.max(hub_low) <= peer_high.min(hub_high) {
                continue;
            }
            let mid = (begin + end) / 2.0;
            targets[usize::from(mid > center)] = true;
            need = need.max(2.0 * ((mid - center).abs() + MARKER_PITCH));
        }
        if targets != [true, true] {
            return Ok(());
        }
        if self.envelope.is_none() {
            self.envelope = graph.stage_graph_bounds();
        }
        let (Some(measured), Some((min, max))) = (self.input.node(node.input_id), self.envelope)
        else {
            return Ok(());
        };
        let x_axis = dir.is_vertical();
        let fixed = if let Some(authored) = &measured.d2_authored_geometry {
            if x_axis {
                authored.width.is_some()
            } else {
                authored.height.is_some()
            }
        } else if let Some(dimensions) = self.input.tala_desired_dimensions.get(&node.input_id) {
            dimensions[usize::from(!x_axis)].is_some()
        } else if x_axis {
            measured.fixed_width
        } else {
            measured.fixed_height
        };
        if fixed {
            return Ok(());
        }
        let size = measured.size;
        let natural = if x_axis { size.width } else { size.height };
        let limit = natural + size.width.min(size.height);
        if high - low >= limit {
            return Ok(());
        }
        let span = limit.min(need.ceil());
        let from = (center - span / 2.0).round();
        let to = from + span;
        if from >= low || to <= high || from < coord(min, x_axis) || to > coord(max, x_axis) {
            return Ok(());
        }
        let env = pass.obstacles(graph);
        for (start, end) in [(from - NODE_GAP, low), (high, to + NODE_GAP)] {
            let strip = resize_face(bounds, x_axis, start, end - start);
            if !env.clear(strip, hub, None, group)? {
                return Ok(());
            }
        }
        let original = route_headers(graph, group);
        let old_wire: f64 = group.iter().map(|&id| length(&route(graph, id))).sum();
        self.prior.insert(hub, BoxSnapshot::capture(graph, hub));
        let expanded = resize_face(bounds, x_axis, from, span);
        graph.set_position(hub, expanded.origin);
        graph.nodes[hub.0 as usize].rect.size = expanded.size;

        route_fan(&pass.obstacles(graph), hub, group, dir, true, 0)?;
        let mut wire = 0.0;
        let mut gained = [false; 2];
        for &id in group.iter() {
            let e = edge(graph, id);
            let current = route(graph, id);
            let previous_len = original[&id].len();
            if endpoint_face(graph, id, hub).1 == Orientation::None
                || (previous_len == 2 && current.len() != 2)
            {
                gained = [false; 2];
                break;
            }
            if previous_len > 2 && current.len() == 2 {
                let peer = node_box(graph, adjacent(e, hub));
                let side = usize::from(face(peer, dir, false, 0.5).y > center);
                gained[side] = true;
            }
            wire += length(&current);
        }
        if gained != [true, true] || wire > old_wire {
            self.prior.remove(&hub).unwrap().restore(graph, hub);
            restore_headers(graph, &original);
        }
        Ok(())
    }
}

fn resize_face(mut bounds: Rect, x_axis: bool, start: f64, span: f64) -> Rect {
    if x_axis {
        bounds.origin.x = start;
        bounds.size.width = span;
    } else {
        bounds.origin.y = start;
        bounds.size.height = span;
    }
    bounds
}

// The route transaction restores the graph on error. This companion journal
// also carries the node sizes and the optional interior pass rollback.
struct BoxSnapshot {
    point: Option<OwnerNodePointSnapshot>,
    inline: Option<Point>,
    bounds: Rect,
    unpositioned_translation: Option<Point>,
}

impl BoxSnapshot {
    fn capture(graph: &ArenaGraph, id: NodeId) -> Self {
        let node = &graph.nodes[id.0 as usize];
        Self {
            point: graph
                .owner_node_point(id)
                .ok()
                .map(|point| point.snapshot()),
            inline: node.position,
            bounds: node.rect,
            unpositioned_translation: node.unpositioned_scope_translation,
        }
    }

    fn restore(self, graph: &mut ArenaGraph, id: NodeId) {
        if let Some(point) = self.point {
            graph.restore_owner_node_point(id, &point).unwrap();
        }
        let node = &mut graph.nodes[id.0 as usize];
        node.position = self.inline;
        node.rect = self.bounds;
        node.unpositioned_scope_translation = self.unpositioned_translation;
    }
}
