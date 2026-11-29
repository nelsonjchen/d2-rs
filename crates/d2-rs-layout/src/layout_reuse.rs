// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! d2lib layout reuse (`d2lib/layout_reuse.go`, `compileBoard` in
//! `d2lib/d2.go:212-248`): a scenario, step or step-tween sample whose layout
//! inputs equal those of the board it follows replays that board's geometry
//! instead of running layout again.
//!
//! [`LayoutSignature`] records the measured-graph fields that
//! `layoutSignatureBuilder` writes, read from the native [`Graph`] after
//! lowering (d2lib captures it after `SetDimensions`, before layout). Go
//! compares signatures for equality only, so the byte form is free; what
//! must match is the information recorded. Render-only metadata is left out,
//! as Go leaves it out, including style fields a layout engine happens to
//! read (ELK's self-loop label reads the edge stroke width and border
//! radius): a board that differs from its predecessor only there replays the
//! predecessor's geometry, as in Go.
//!
//! [`replay`] is `layoutGeometry.apply`: it moves the boxes, label and icon
//! positions, routes, curve flags and edge-label placements onto the new
//! board by absolute object and edge ID, and keeps the new board's own label
//! text and dimensions.

use std::collections::HashMap;

use d2_rs_core::{EdgeId, Graph, LayoutResult, NodeId};

/// `layoutInputSignature` (layout_reuse.go:13-52).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutSignature(Vec<u8>);

/// `supportsLayoutReuse` (layout_reuse.go:57-74): only the built-in `dagre`
/// and `elk` spellings, and never a board with a sequence diagram, a grid
/// diagram or a constant-near object, which synthesize or restructure
/// topology during layout.
pub fn supports_layout_reuse(graph: &Graph, engine: &str) -> bool {
    if engine != "dagre" && engine != "elk" {
        return false;
    }
    if graph.root_sequence_diagram
        || graph.root_grid_rows.is_some()
        || graph.root_grid_columns.is_some()
    {
        return false;
    }
    graph.nodes().all(|(id, node)| {
        !graph.is_sequence_diagram(id)
            && node.grid_rows.is_none()
            && node.grid_columns.is_none()
            && node.canvas_position.is_none()
    })
}

#[derive(Default)]
struct Builder(Vec<u8>);

impl Builder {
    fn bytes(&mut self, value: &[u8]) {
        self.0
            .extend_from_slice(&(value.len() as u64).to_le_bytes());
        self.0.extend_from_slice(value);
    }
    fn str(&mut self, value: &str) {
        self.bytes(value.as_bytes());
    }
    fn debug(&mut self, value: &impl std::fmt::Debug) {
        self.str(&format!("{value:?}"));
    }
    fn bool(&mut self, value: bool) {
        self.0.push(u8::from(value));
    }
    fn int(&mut self, value: usize) {
        self.0.extend_from_slice(&(value as u64).to_le_bytes());
    }
    fn float(&mut self, value: f64) {
        self.0.extend_from_slice(&value.to_bits().to_le_bytes());
    }
    fn size(&mut self, value: Option<d2_rs_core::Size>) {
        self.bool(value.is_some());
        if let Some(size) = value {
            self.float(size.width);
            self.float(size.height);
        }
    }
}

/// `Object.ChildrenArray` order: the lowered hierarchy order when recorded.
fn children(graph: &Graph, parent: Option<NodeId>) -> Vec<NodeId> {
    match graph.hierarchy_children_order.get(&parent) {
        Some(children) => children.clone(),
        None => graph
            .nodes()
            .filter(|(_, node)| node.parent == parent)
            .map(|(id, _)| id)
            .collect(),
    }
}

fn external_id(graph: &Graph, id: NodeId) -> Option<&str> {
    graph
        .endpoint_node(id)
        .map(|node| node.external_id.as_str())
}

impl LayoutSignature {
    /// `newLayoutInputSignature`: `None` when the board cannot reuse layout
    /// geometry (see [`supports_layout_reuse`]) or an ID does not resolve.
    pub fn of(graph: &Graph, engine: &str) -> Option<Self> {
        // compileBoard neither lays out nor captures a board without
        // objects, so the board after it lays out (d2.go:219).
        if graph.nodes.is_empty() || !supports_layout_reuse(graph, engine) {
            return None;
        }
        let mut b = Builder::default();
        b.str(engine);
        // writeObject(g.Root): the root keeps no box or label placement
        // before layout; its direction and children are the layout inputs.
        let root_children = children(graph, None);
        b.int(root_children.len());
        for child in &root_children {
            b.str(external_id(graph, *child)?);
        }
        b.debug(&graph.explicit_direction);
        b.debug(&graph.direction);
        // g.Objects order.
        let mut order = graph.node_order_override.clone();
        let mut listed = vec![false; graph.nodes.len()];
        for id in &order {
            if let Some(slot) = listed.get_mut(id.0 as usize) {
                *slot = true;
            }
        }
        order.extend(
            graph
                .nodes()
                .map(|(id, _)| id)
                .filter(|id| !listed[id.0 as usize]),
        );
        b.int(order.len());
        for id in order {
            let node = graph.node(id)?;
            b.str(&node.external_id);
            match node.parent {
                Some(parent) => b.str(external_id(graph, parent)?),
                None => b.str(""),
            }
            let node_children = children(graph, Some(id));
            b.int(node_children.len());
            for child in &node_children {
                b.str(external_id(graph, *child)?);
            }
            // writeBox after SetDimensions, and the label/icon attributes.
            b.size(Some(node.size));
            b.debug(&node.label_position);
            b.debug(&node.icon_position);
            let has_label = graph
                .node_label_bytes
                .get(&id)
                .map_or(node.label_size.is_some(), |text| !text.is_empty());
            b.bool(has_label);
            b.size(node.label_size);
            b.bool(node.has_icon);
            b.bool(node.is_3d);
            b.bool(node.is_multiple);
            b.debug(&node.shape);
            b.debug(&node.direction);
            b.bool(graph.node_has_language(id));
            b.size(node.declared_size);
            b.debug(&node.locked_position);
            match node.d2_authored_geometry.as_deref() {
                Some(geometry) => {
                    b.bool(true);
                    b.debug(&geometry.width);
                    b.debug(&geometry.height);
                    b.debug(&geometry.top);
                    b.debug(&geometry.left);
                }
                None => b.bool(false),
            }
            b.debug(&node.d2_near_key);
            b.debug(&node.elk_layer_constraint);
            // Class and SQLTable records (layout reads their rows).
            b.debug(&graph.table_column_counts.get(id.0 as usize));
            b.debug(&graph.table_column_names.get(&id));
        }
        b.int(graph.edges.len());
        for (id, edge) in graph.edges() {
            let index = id.0 as usize;
            b.str(&d2_rs_core::edge_abs_id(graph, id)?);
            b.str(external_id(graph, edge.source)?);
            b.str(external_id(graph, edge.target)?);
            b.debug(&graph.edge_indices.get(index));
            b.debug(&graph.edge_table_columns.get(index));
            b.debug(&graph.edge_arrows.get(index));
            match graph.edge_labels.get(index).and_then(Option::as_ref) {
                Some(label) => {
                    b.bool(true);
                    b.bool(!label.text.is_empty());
                    b.size(Some(label.size));
                    b.debug(&label.position);
                    b.float(label.percentage);
                }
                None => b.bool(false),
            }
            b.debug(&graph.edge_label_percentage_presence.get(index));
            b.debug(
                &graph
                    .edge_styles
                    .get(index)
                    .and_then(|style| style.language.as_ref()),
            );
            b.debug(&graph.edge_arrowhead_declarations.get(index));
            b.debug(&graph.edge_arrowheads.get(index));
            let labels = graph.edge_arrowhead_labels.get(index);
            for label in [
                labels.and_then(|labels| labels.source.as_ref()),
                labels.and_then(|labels| labels.target.as_ref()),
            ] {
                b.bool(label.is_some_and(|label| !label.text.is_empty()));
                b.size(label.map(|label| label.size));
            }
        }
        Some(Self(b.0))
    }
}

/// `layoutGeometry.apply` (layout_reuse.go:322-363): `source`'s layout moved
/// onto `graph`, whose signature equals `source_graph`'s. `None` when an
/// object or edge of either board has no counterpart; the caller then lays
/// the board out.
pub fn replay(source_graph: &Graph, source: &LayoutResult, graph: &Graph) -> Option<LayoutResult> {
    let nodes = graph
        .nodes()
        .map(|(id, node)| (node.external_id.as_str(), id))
        .collect::<HashMap<_, _>>();
    let node_map = source_graph
        .nodes()
        .map(|(_, node)| nodes.get(node.external_id.as_str()).copied())
        .collect::<Option<Vec<_>>>()?;
    let edges = graph
        .edges()
        .map(|(id, _)| Some((d2_rs_core::edge_abs_id(graph, id)?, id)))
        .collect::<Option<HashMap<_, _>>>()?;
    let edge_map = source_graph
        .edges()
        .map(|(id, _)| {
            edges
                .get(&d2_rs_core::edge_abs_id(source_graph, id)?)
                .copied()
        })
        .collect::<Option<Vec<_>>>()?;
    if node_map.len() != graph.nodes.len() || edge_map.len() != graph.edges.len() {
        return None;
    }
    let node = |id: &NodeId| node_map.get(id.0 as usize).copied();
    let edge = |id: &EdgeId| edge_map.get(id.0 as usize).copied();
    let mut result = source.clone();
    result.boxes = source
        .boxes
        .iter()
        .map(|(id, rect)| Some((node(id)?, *rect)))
        .collect::<Option<_>>()?;
    result.node_labels = source
        .node_labels
        .iter()
        .map(|(id, state)| {
            let target = node(id)?;
            let (before, after) = (source_graph.node(*id)?, graph.node(target)?);
            let mut state = *state;
            // Label text styling is the new board's; only the placement the
            // layout chose is geometry.
            if state.size == before.label_size {
                state.size = after.label_size;
            }
            if state.font_size == before.font_size {
                state.font_size = after.font_size;
            }
            Some((target, state))
        })
        .collect::<Option<_>>()?;
    result.content_aspect_ratios = source
        .content_aspect_ratios
        .iter()
        .map(|(id, ratio)| Some((node(id)?, *ratio)))
        .collect::<Option<_>>()?;
    result.sequence_lifelines = source
        .sequence_lifelines
        .iter()
        .map(|line| {
            let mut line = line.clone();
            line.actor = node(&line.actor)?;
            Some(line)
        })
        .collect::<Option<_>>()?;
    result.routes = source
        .routes
        .iter()
        .map(|(id, route)| Some((edge(id)?, route.clone())))
        .collect::<Option<_>>()?;
    result.route_curves = source
        .route_curves
        .iter()
        .map(|(id, curve)| Some((edge(id)?, *curve)))
        .collect::<Option<_>>()?;
    result.edge_labels = source
        .edge_labels
        .iter()
        .map(|(id, label)| {
            let target = edge(id)?;
            let mut label = label.clone();
            let before = source_graph
                .edge_labels
                .get(id.0 as usize)
                .cloned()
                .flatten();
            let after = graph.edge_labels.get(target.0 as usize).cloned().flatten();
            if let (Some(before), Some(after)) = (before, after) {
                if label.text == before.text {
                    label.text = after.text;
                }
                if label.size == before.size {
                    label.size = after.size;
                }
            }
            Some((target, label))
        })
        .collect::<Option<_>>()?;
    result.removed_edges = source
        .removed_edges
        .iter()
        .map(&edge)
        .collect::<Option<_>>()?;
    result.edge_label_percentage_commits = source
        .edge_label_percentage_commits
        .iter()
        .map(&edge)
        .collect::<Option<_>>()?;
    Some(result)
}
