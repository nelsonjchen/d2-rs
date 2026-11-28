// Copyright (c) 2026 The elk-go Authors.
// SPDX-License-Identifier: EPL-2.0
//! JSON coordinate transfer and input normalization for native routes.

use crate::compound;
use crate::property::{flag, node_flag};
use crate::{ElkAlgorithm, ElkEdge, ElkGraph, ElkNode, ElkPoint, LayeringError, utility::option};
use serde_json::Value;
use std::collections::HashMap;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum EdgeMode {
    #[default]
    Container,
    Parent,
    Root,
}

impl EdgeMode {
    pub(crate) fn resolve(self, options: &Value) -> Self {
        match coordinate_option(options, "json.edgeCoords") {
            Some("ROOT" | "3") => Self::Root,
            Some("PARENT" | "2") => Self::Parent,
            Some("CONTAINER" | "1") => Self::Container,
            _ => self,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Frame {
    origin: ElkPoint,
    shape_offset: ElkPoint,
    root_shapes: bool,
    edge_mode: EdgeMode,
    parent: usize,
    algorithm: ElkAlgorithm,
    disabled: bool,
    inside_loops: bool,
}

#[derive(Default)]
struct Coordinates {
    frames: Vec<Frame>,
    nodes: HashMap<String, usize>,
    ports: HashMap<String, usize>,
}

fn sum(a: ElkPoint, b: ElkPoint) -> ElkPoint {
    ElkPoint {
        x: a.x + b.x,
        y: a.y + b.y,
    }
}

fn difference(a: ElkPoint, b: ElkPoint) -> ElkPoint {
    ElkPoint {
        x: a.x - b.x,
        y: a.y - b.y,
    }
}

fn coordinate_option<'a>(options: &'a Value, name: &str) -> Option<&'a str> {
    let value = option(options, name)?;
    match value.as_i64().or_else(|| value.as_str()?.parse().ok()) {
        Some(1) => Some("1"),
        Some(2) => Some("2"),
        Some(3) => Some("3"),
        _ => value.as_str(),
    }
}

fn has_alternate_modes(options: &Value, children: &[ElkNode]) -> bool {
    let configured = options.as_object().is_some_and(|options| {
        options.keys().any(|key| {
            ["shapeCoords", "edgeCoords"].iter().any(|suffix| {
                key == suffix
                    || key
                        .strip_suffix(suffix)
                        .is_some_and(|stem| stem.ends_with('.'))
            })
        })
    });
    configured
        || children.iter().any(|node| {
            has_alternate_modes(
                node.layout_options.as_ref().unwrap_or(&Value::Null),
                &node.children,
            )
        })
}

impl Frame {
    fn import(position: ElkPoint, parent: Self, options: &Value) -> Self {
        let shape_offset = if parent.root_shapes {
            parent.origin
        } else {
            ElkPoint::default()
        };
        Self {
            origin: if parent.root_shapes {
                position
            } else {
                sum(position, parent.origin)
            },
            shape_offset,
            root_shapes: match coordinate_option(options, "json.shapeCoords") {
                Some("ROOT" | "2") => true,
                Some("PARENT" | "1") => false,
                _ => parent.root_shapes,
            },
            edge_mode: parent.edge_mode.resolve(options),
            algorithm: option(options, "algorithm")
                .and_then(Value::as_str)
                .and_then(|value| ElkAlgorithm::parse(value).ok())
                .unwrap_or_default(),
            disabled: parent.disabled || flag(options, "noLayout", false),
            ..Self::default()
        }
    }

    fn edge_offset(self, container: Self) -> ElkPoint {
        match self.edge_mode {
            EdgeMode::Container => ElkPoint::default(),
            EdgeMode::Parent => difference(container.origin, self.origin),
            EdgeMode::Root => container.origin,
        }
    }
}

impl Coordinates {
    fn new(graph: &ElkGraph, algorithm: ElkAlgorithm) -> Self {
        let mut root = Frame::import(
            root_position(graph),
            Frame::default(),
            &graph.layout_options,
        );
        root.algorithm = algorithm;
        let mut context = Self::default();
        context.frames.push(root);
        context.nodes.insert(graph.id.clone(), 0);
        context.add_children(0, &graph.children);
        context
    }

    fn add_children(&mut self, parent: usize, children: &[ElkNode]) {
        for node in children {
            let index = self.frames.len();
            let options = node.layout_options.as_ref().unwrap_or(&Value::Null);
            let mut frame = Frame::import(
                ElkPoint {
                    x: node.x,
                    y: node.y,
                },
                self.frames[parent],
                options,
            );
            frame.parent = parent;
            frame.inside_loops = node_flag(node, "insideSelfLoops.activate");
            self.frames.push(frame);
            self.nodes.insert(node.id.clone(), index);
            for port in &node.ports {
                self.ports.insert(port.id.clone(), index);
            }
            self.add_children(index, &node.children);
        }
    }

    fn supplied_endpoints(&self, edge: &ElkEdge) -> Option<(usize, usize)> {
        if edge.sections.is_empty()
            || edge
                .layout_options
                .as_ref()
                .is_some_and(|options| flag(options, "noLayout", false))
        {
            return None;
        }
        let ([source], [target]) = (edge.sources.as_slice(), edge.targets.as_slice()) else {
            return None;
        };
        let shape_node = |id| self.nodes.get(id).or_else(|| self.ports.get(id));
        Some((*shape_node(source)?, *shape_node(target)?))
    }

    fn supplied_loop_owner(&self, edge: &ElkEdge) -> Option<Frame> {
        let (owner, target) = self.supplied_endpoints(edge)?;
        if owner == 0 || owner != target {
            return None;
        }
        let frame = self.frames[owner];
        let container = self.frames[frame.parent];
        if container.disabled || !container.algorithm.routes_native_self_loops() {
            return None;
        }
        let options = edge.layout_options.as_ref().unwrap_or(&Value::Null);
        if frame.inside_loops && flag(options, "insideSelfLoops.yo", false) {
            return None;
        }
        Some(frame)
    }

    fn is_supplied_compound(&self, edge: &ElkEdge) -> bool {
        let Some((source, target)) = self.supplied_endpoints(edge) else {
            return false;
        };
        if self.frames[source].disabled || self.frames[target].disabled {
            return false;
        }
        let parent = |node: usize| self.frames[node].parent;
        let container = compound::common_owner(source, target, parent);
        compound::projecting_owner(source, target, container, parent)
            .is_some_and(|owner| self.frames[owner].algorithm.routes_native_compound_edges())
    }

    fn normalize_shapes(&self, nodes: &mut [ElkNode]) {
        for node in nodes {
            let frame = self.frames[self.nodes[&node.id]];
            node.x -= frame.shape_offset.x;
            node.y -= frame.shape_offset.y;
            if frame.root_shapes {
                for port in &mut node.ports {
                    port.x -= frame.origin.x;
                    port.y -= frame.origin.y;
                }
                for label in &mut node.labels {
                    label.x -= frame.origin.x;
                    label.y -= frame.origin.y;
                }
            }
            self.normalize_shapes(&mut node.children);
        }
    }

    fn visit_edges(&self, graph: &mut ElkGraph, mut visit: impl FnMut(Frame, &mut ElkEdge)) {
        fn visit_children(
            context: &Coordinates,
            nodes: &mut [ElkNode],
            visit: &mut impl FnMut(Frame, &mut ElkEdge),
        ) {
            for node in nodes {
                for edge in &mut node.edges {
                    visit(context.frames[context.nodes[&node.id]], edge);
                }
                visit_children(context, &mut node.children, visit);
            }
        }
        for edge in &mut graph.edges {
            visit(self.frames[0], edge);
        }
        visit_children(self, &mut graph.children, &mut visit);
    }

    fn publish_shapes(&mut self, nodes: &mut [ElkNode], parent: Frame) {
        for node in nodes {
            let index = self.nodes[&node.id];
            let frame = &mut self.frames[index];
            frame.origin = sum(
                ElkPoint {
                    x: node.x,
                    y: node.y,
                },
                parent.origin,
            );
            frame.shape_offset = if parent.root_shapes {
                parent.origin
            } else {
                ElkPoint::default()
            };
            node.x += frame.shape_offset.x;
            node.y += frame.shape_offset.y;
            if frame.root_shapes {
                for port in &mut node.ports {
                    port.x += frame.origin.x;
                    port.y += frame.origin.y;
                }
                for label in &mut node.labels {
                    label.x += frame.origin.x;
                    label.y += frame.origin.y;
                }
            }
            let frame = *frame;
            self.publish_shapes(&mut node.children, frame);
        }
    }
}

fn root_position(graph: &ElkGraph) -> ElkPoint {
    ElkPoint {
        x: graph.x.unwrap_or_default(),
        y: graph.y.unwrap_or_default(),
    }
}

fn translate_edge(edge: &mut ElkEdge, offset: ElkPoint, input: bool) {
    if offset.x == 0.0 && offset.y == 0.0 {
        return;
    }
    for section in &mut edge.sections {
        section.start = sum(section.start, offset);
        section.end = sum(section.end, offset);
        for point in &mut section.bends {
            *point = sum(*point, offset);
        }
    }
    for point in &mut edge.junction_points {
        *point = sum(*point, offset);
    }
    for label in &mut edge.labels {
        if !input || label.x != 0.0 || label.y != 0.0 {
            label.x += offset.x;
            label.y += offset.y;
        }
    }
}

pub(crate) fn layout(
    graph: &mut ElkGraph,
    algorithm: ElkAlgorithm,
    execute: impl FnOnce(&mut ElkGraph) -> Result<(), LayeringError>,
) -> Result<(), LayeringError> {
    if !has_alternate_modes(&graph.layout_options, &graph.children) {
        return execute(graph);
    }
    let retain_loops = flag(
        &graph.layout_options,
        crate::self_loops::ROUTE_OPTION,
        false,
    );
    let mut context = Coordinates::new(graph, algorithm);
    let normalize_compound = flag(&graph.layout_options, compound::ROUTE_OPTION, false)
        && graph
            .edges_in_source_order()
            .into_iter()
            .any(|edge| context.is_supplied_compound(edge));
    if normalize_compound {
        context.normalize_shapes(&mut graph.children);
    }
    let mut originals = Vec::new();
    context.visit_edges(graph, |parent, edge| {
        let owner = retain_loops
            .then(|| context.supplied_loop_owner(edge))
            .flatten();
        if let Some(owner) = owner {
            // With compound normalization the owner is already parent-local.
            let shape_offset = if normalize_compound {
                ElkPoint::default()
            } else {
                owner.shape_offset
            };
            let offset = difference(
                shape_offset,
                parent.edge_offset(context.frames[owner.parent]),
            );
            translate_edge(edge, offset, true);
        }
        if parent.edge_mode != EdgeMode::Container {
            // Junctions that the codec did not import keep their raw frame.
            let junctions = if owner.is_none() {
                std::mem::take(&mut edge.junction_points)
            } else {
                Vec::new()
            };
            originals.push((std::mem::take(&mut edge.container), junctions));
        }
    });
    let result = execute(graph);
    if result.is_ok() {
        context.frames[0].origin = root_position(graph);
        context.publish_shapes(&mut graph.children, context.frames[0]);
    }
    let mut originals = originals.into_iter();
    context.visit_edges(graph, |parent, edge| {
        if parent.edge_mode != EdgeMode::Container {
            if result.is_ok()
                && let Some(&container) = context.nodes.get(&edge.container)
            {
                translate_edge(edge, parent.edge_offset(context.frames[container]), false);
            }
            if let Some((container, junctions)) = originals.next() {
                edge.container = container;
                if edge.junction_points.is_empty() {
                    edge.junction_points = junctions;
                }
            }
        }
    });
    result
}
