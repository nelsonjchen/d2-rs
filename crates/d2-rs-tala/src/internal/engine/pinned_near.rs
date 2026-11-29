// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Final adjustment for independent tiles around a pin, from pinned_near.go.
use super::{ArenaGraph, Graph, LabelPosition, NodeId, Point, Rect, ShapeKind};

const NODE_GAP: f64 = 20.0;

pub(super) fn tighten_pinned_near(input: &Graph, graph: &mut ArenaGraph) -> Option<NodeId> {
    let nodes = &graph.node_order;
    let source = input.source_metadata.as_deref();
    if graph.root_hierarchy
        || !input.edges.is_empty()
        || !graph.edge_order.is_empty()
        || !(3..=16).contains(&nodes.len())
        || input.nodes.len() != nodes.len()
        || input.root_grid_rows.is_some()
        || input.root_grid_columns.is_some()
        || input.root_sequence_diagram
        || input.node_label_levels.values().any(|level| *level > 1)
    {
        return None;
    }
    // A graph lowered from D2 objects carries the object attributes Go
    // reads (`Node::d2_tala_attributes`); other inputs need a complete
    // source-style inventory.
    let lowered = input
        .nodes()
        .all(|(_, node)| node.d2_tala_attributes.is_some());
    if !lowered && !super::has_complete_refinement_styles(input) {
        return None;
    }

    if source.is_some_and(|source| {
        source.objects.values().any(|object| {
            let attrs = &object.value["attributes"];
            ["icon", "tooltip", "link"]
                .iter()
                .any(|key| !attrs[key].is_null())
                || !object.value["contentAspectRatio"].is_null()
                || attrs["style"].as_object().is_some_and(|style| {
                    style
                        .iter()
                        .any(|(key, value)| key != "fontSize" && !value.is_null())
                })
        })
    }) {
        return None;
    }

    let mut tile = None;
    for (id, node) in input.nodes() {
        if (node.d2_near_key.is_some() || node.near.is_some() || node.canvas_position.is_some())
            && tile.replace(id).is_some()
        {
            return None;
        }
        if node.has_icon
            || node
                .d2_tala_attributes
                .is_some_and(|attrs| attrs.link || attrs.tooltip || attrs.style_beyond_font_size)
            || node.is_3d
            || node.is_multiple
            || input.node_has_language(id)
            || input
                .target_node_classes
                .get(&id)
                .is_some_and(|classes| !classes.is_empty())
            || node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || node.d2_authored_geometry.as_ref().is_some_and(|geometry| {
                (geometry.left.is_some() != geometry.top.is_some())
                    || geometry.attributes.as_ref().is_some_and(|attrs| {
                        attrs.attributes.style.keys().any(|key| key != "font-size")
                    })
            })
            || (node.constrained_x.is_some() != node.constrained_y.is_some())
        {
            return None;
        }
    }

    let tile = tile?;
    let tile = nodes
        .iter()
        .copied()
        .find(|id| graph.nodes[id.0 as usize].input_id == tile)?;
    let mut pin = None;
    let mut boxes = Vec::with_capacity(nodes.len());
    for &id in nodes {
        let node = &graph.nodes[id.0 as usize];
        if node.container.is_some()
            || !matches!(node.shape, ShapeKind::Rectangle | ShapeKind::Square)
            || node.is_invisible
            || node.is_3d
            || node.is_multiple
            || node.label_size.is_some_and(|size| {
                node.label_text_present
                    && (node.label_position != LabelPosition::InsideMiddleCenter
                        || size.width > node.rect.size.width
                        || size.height > node.rect.size.height)
            })
        {
            return None;
        }
        let bounds = Rect {
            origin: graph.position(id)?,
            size: node.rect.size,
        };
        if [
            bounds.origin.x,
            bounds.origin.y,
            bounds.size.width,
            bounds.size.height,
        ]
        .iter()
        .any(|value| *value != value.trunc())
        {
            return None;
        }
        if node.fixed_top_left.is_some() && pin.replace((id, bounds)).is_some() {
            return None;
        }
        boxes.push((id, bounds));
    }

    let (pin, pin_box) = pin?;
    if tile == pin || !graph.nodes[tile.0 as usize].nears.contains(&pin) {
        return None;
    }
    let tile_box = boxes.iter().find(|(id, _)| *id == tile)?.1;
    let gap = ArenaGraph::cluster_rect_distance(tile_box, pin_box);
    if gap <= NODE_GAP {
        return None;
    }
    let other_boxes = boxes
        .iter()
        .filter(|(id, _)| *id != tile && *id != pin)
        .map(|(_, bounds)| *bounds);
    let closest = other_boxes
        .clone()
        .map(|bounds| ArenaGraph::cluster_rect_distance(bounds, pin_box))
        .fold(f64::INFINITY, f64::min);
    if closest >= gap || closest < NODE_GAP {
        return None;
    }

    let mut position = tile_box.origin;
    let dx = (pin_box.origin.x - tile_box.right()).max(position.x - pin_box.right());
    let dy = (pin_box.origin.y - tile_box.bottom()).max(position.y - pin_box.bottom());
    if dx > 0.0 && dy < 0.0 {
        position.x += (gap - NODE_GAP).copysign(pin_box.origin.x - position.x);
    } else if dy > 0.0 && dx < 0.0 {
        position.y += (gap - NODE_GAP).copysign(pin_box.origin.y - position.y);
    } else {
        return None;
    }

    let mut swept = tile_box;
    swept.origin = Point {
        x: tile_box.origin.x.min(position.x),
        y: tile_box.origin.y.min(position.y),
    };
    swept.size.width += (position.x - tile_box.origin.x).abs();
    swept.size.height += (position.y - tile_box.origin.y).abs();
    let aligned = |a: f64, width: f64, b: f64, other_width: f64| {
        a == b || a + width / 2.0 == b + other_width / 2.0 || a + width == b + other_width
    };
    for bounds in other_boxes {
        if ArenaGraph::cluster_rect_distance(swept, bounds) < NODE_GAP
            || (position.x != tile_box.origin.x
                && aligned(
                    tile_box.origin.x,
                    tile_box.size.width,
                    bounds.origin.x,
                    bounds.size.width,
                ))
            || (position.y != tile_box.origin.y
                && aligned(
                    tile_box.origin.y,
                    tile_box.size.height,
                    bounds.origin.y,
                    bounds.size.height,
                ))
        {
            return None;
        }
    }
    graph.set_position(tile, position);
    Some(tile)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{D2AuthoredGeometry, Node, Size};

    #[test]
    fn closes_the_named_gap_without_moving_unrelated_tiles() {
        let mut input = Graph::default();
        for (label, x, y, width, height) in [
            ("Anchor", 300.0, 350.0, 90.0, 62.0),
            ("Job", 270.0, 450.0, 79.0, 66.0),
            ("t0", 270.0, 264.0, 83.0, 66.0),
            ("t1", 270.0, 178.0, 83.0, 66.0),
        ] {
            let position = Point { x, y };
            let mut node = Node::new(label, Size { width, height });
            if label == "Anchor" {
                node.locked_position = Some(position);
            }
            if label == "Job" {
                node.near = Some(NodeId(0));
            }
            let id = input.add_node(node);
            input.set_initial_position(id, Some(position));
        }
        let job = NodeId(1);
        let mut graph = ArenaGraph::from_input(&input);
        input.nodes[0].d2_authored_geometry = Some(Box::new(D2AuthoredGeometry::default()));
        assert_eq!(tighten_pinned_near(&input, &mut graph), None);
        input.nodes[0].d2_authored_geometry = None;
        assert_eq!(tighten_pinned_near(&input, &mut graph), Some(job));
        assert_eq!(graph.position(job), Some(Point { x: 270.0, y: 432.0 }));
        for id in [NodeId(0), NodeId(2), NodeId(3)] {
            assert_eq!(graph.position(id), input.initial_positions[id.0 as usize]);
        }
    }
}
