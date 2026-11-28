// Copyright (c) 2017 Kiel University and others.
// Copyright (c) 2017, 2020 Kiel University and others.
// SPDX-License-Identifier: EPL-2.0
// Pinned elk-go/internal/radial/provider.go and options.go.
mod arena;
mod compaction;
mod placement;
use crate::property::{enum_value, flag, integer, number};
use crate::utility::{option, padding, point};
use crate::{ElkEdgeSection, ElkGraph, ElkNode, ElkOptions, ElkPoint, LayeringError};
use arena::Arena;
use serde_json::Value;
use std::collections::BTreeMap;
use std::f64::consts::PI;

#[derive(Clone, Copy, Default, Debug)]
struct V {
    x: f64,
    y: f64,
}
impl V {
    fn add(self, b: Self) -> Self {
        Self {
            x: self.x + b.x,
            y: self.y + b.y,
        }
    }
    fn sub(self, b: Self) -> Self {
        Self {
            x: self.x - b.x,
            y: self.y - b.y,
        }
    }
    fn scale(self, k: f64) -> Self {
        Self {
            x: self.x * k,
            y: self.y * k,
        }
    }
    fn length(self) -> f64 {
        (self.x * self.x + self.y * self.y).sqrt()
    }
    fn point(self) -> ElkPoint {
        ElkPoint {
            x: self.x,
            y: self.y,
        }
    }
}
struct Config {
    radius: f64,
    spacing: f64,
    sorter: String,
    wedge: String,
    optimizer: String,
    compactor: String,
    step: i32,
    rotate: bool,
    target_angle: f64,
    additional_wedge: bool,
    outgoing_angles: bool,
    center: bool,
    fixed: bool,
    padding: [f64; 4],
}
impl Config {
    fn new(o: &Value) -> Self {
        let pad = if option(o, "padding").is_some() {
            let p = padding(o);
            [p[0], p[3], p[2], p[1]]
        } else {
            [12.0; 4]
        };
        Self {
            radius: number(o, "radial.radius", 0.0),
            spacing: number(o, "spacing.nodeNode", 20.0),
            sorter: enum_value(
                o,
                "radial.sorter",
                &["NONE", "POLAR_COORDINATE", "ID"],
                "NONE",
            ),
            wedge: enum_value(
                o,
                "radial.wedgeCriteria",
                &["LEAF_NUMBER", "NODE_SIZE"],
                "NODE_SIZE",
            ),
            optimizer: enum_value(
                o,
                "radial.optimizationCriteria",
                &[
                    "NONE",
                    "EDGE_LENGTH",
                    "EDGE_LENGTH_BY_POSITION",
                    "CROSSING_MINIMIZATION_BY_POSITION",
                ],
                "NONE",
            ),
            compactor: enum_value(
                o,
                "radial.compactor",
                &["NONE", "RADIAL_COMPACTION", "WEDGE_COMPACTION"],
                "NONE",
            ),
            step: integer(o, "radial.compactionStepSize").unwrap_or(1),
            rotate: flag(o, "radial.rotate", false),
            target_angle: number(o, "radial.rotation.targetAngle", 0.0),
            additional_wedge: flag(o, "radial.rotation.computeAdditionalWedgeSpace", false),
            outgoing_angles: flag(o, "radial.rotation.outgoingEdgeAngles", false),
            center: flag(o, "radial.centerOnRoot", false),
            fixed: flag(o, "nodeSize.fixedGraphSize", false),
            padding: pad,
        }
    }
}
pub(crate) fn layout(
    graph: &mut ElkGraph,
    _options: ElkOptions,
    placement: &crate::compound::Placement,
) -> Result<(), LayeringError> {
    if graph.children.is_empty() {
        graph.x = Some(graph.x.unwrap_or(0.0) + 0.0);
        graph.y = Some(graph.y.unwrap_or(0.0) + 0.0);
        graph.width = Some(graph.width.unwrap_or(0.0));
        graph.height = Some(graph.height.unwrap_or(0.0));
        return Ok(());
    }
    let consumed = crate::utility::layout_children_with_placement(graph, placement)?;
    let micro = !flag(&graph.layout_options, "omitNodeMicroLayout", false);
    if micro {
        crate::rectpacking::micro::apply(graph, &consumed)
    }
    let cfg = Config::new(&graph.layout_options);
    let mut a = Arena::import(graph, micro, placement);
    let radius = if cfg.radius == 0.0 {
        a.largest(0)
    } else {
        cfg.radius
    };
    let (width, height) = if let Some(groups) = placement.radial_components.get(&graph.id) {
        layout_forest(&mut a, graph, &cfg, radius, groups)?
    } else {
        layout_tree(&mut a, graph, &cfg, radius)?
    };
    a.publish(&mut graph.children);
    if !cfg.fixed {
        graph.width = Some(width);
        graph.height = Some(height);
    }
    // Codec.transferShape adds the zero parent-coordinate offset even at
    // the root. That addition publishes +0 for an authored -0 coordinate.
    graph.x = Some(graph.x.unwrap_or(0.0) + 0.0);
    graph.y = Some(graph.y.unwrap_or(0.0) + 0.0);
    Ok(())
}

fn layout_tree(
    a: &mut Arena,
    graph: &mut ElkGraph,
    cfg: &Config,
    radius: f64,
) -> Result<(f64, f64), LayeringError> {
    let root = a.nodes[0]
        .children
        .iter()
        .copied()
        .find(|&n| a.nodes[n].incoming.is_empty())
        .ok_or_else(|| LayeringError::Provider {
            algorithm: "org.eclipse.elk.radial",
            message: "the given graph is not a tree".into(),
        })?;
    a.position_graph(root, radius, cfg);
    a.remove_overlaps(root, cfg);
    match cfg.compactor.as_str() {
        "RADIAL_COMPACTION" => a.radial_compact(root, cfg),
        "WEDGE_COMPACTION" => a.wedge_compact(root, cfg),
        _ => {}
    }
    if cfg.rotate {
        a.rotate(root, cfg)
    }
    let (width, height) = a.graph_size(root, cfg);
    a.route(graph, root);
    if cfg.outgoing_angles {
        for e in a.nodes[root].outgoing.clone() {
            let wire = &graph.edges[e];
            if let (Some(section), Some(&target)) =
                (wire.sections.first(), a.edges[e].targets.first())
            {
                let angle = crate::go_math::atan2(
                    section.end.y - section.start.y,
                    section.end.x - section.start.x,
                );
                a.nodes[target].angle = angle;
            }
        }
    }
    Ok((width, height))
}

// elk-go/internal/radial/forest.go packs independent trees without changing
// their internal placement or ownership of child-internal routes.
fn layout_forest(
    arena: &mut Arena,
    graph: &mut ElkGraph,
    cfg: &Config,
    radius: f64,
    groups: &[Vec<String>],
) -> Result<(f64, f64), LayeringError> {
    let [top, right, bottom, left] = cfg.padding;
    let mut pack = ElkGraph {
        id: String::new(),
        children_present: false,
        edges_present: false,
        x: None,
        y: None,
        width: None,
        height: None,
        children: Vec::with_capacity(groups.len()),
        edges: Vec::new(),
        layout_options: serde_json::json!({
            "elk.box.packingMode": "SIMPLE",
            "elk.padding": format!("[top={top},left={left},bottom={bottom},right={right}]"),
            "elk.spacing.nodeNode": cfg.spacing
        }),
    };
    let children = std::mem::take(&mut arena.nodes[0].children);
    for (index, group) in groups.iter().enumerate() {
        arena.nodes[0].children.clear();
        arena.nodes[0]
            .children
            .extend(group.iter().map(|id| arena.ids[id]));
        let (width, height) = layout_tree(arena, graph, cfg, radius)?;
        pack.children.push(ElkNode {
            id: index.to_string(),
            x: 0.0,
            y: 0.0,
            width: width - left - right,
            height: height - top - bottom,
            children: Vec::new(),
            edges: Vec::new(),
            ports: Vec::new(),
            labels: Vec::new(),
            layout_options: None,
        });
    }
    arena.nodes[0].children = children;

    crate::box_layout::layout_prepared(&mut pack)?;
    let (width, height) = (pack.width.unwrap_or(0.0), pack.height.unwrap_or(0.0));
    if cfg.fixed {
        let (fixed_width, fixed_height) = (graph.width.unwrap_or(0.0), graph.height.unwrap_or(0.0));
        if width > fixed_width + 1e-8 || height > fixed_height + 1e-8 {
            return Err(LayeringError::Provider {
                algorithm: "org.eclipse.elk.radial",
                message: format!(
                    "radial tree components require {width:.2} x {height:.2}, exceeding fixed parent {:?} ({fixed_width:.2} x {fixed_height:.2})",
                    graph.id
                ),
            });
        }
    }
    let mut offsets = BTreeMap::new();
    for (group, placement) in groups.iter().zip(&pack.children) {
        let at = V {
            x: placement.x - left,
            y: placement.y - top,
        };
        for child in group {
            let id = arena.ids[child];
            arena.nodes[id].position = arena.nodes[id].position.add(at);
            offsets.insert(id, at);
        }
    }
    for (edge, wire) in arena.edges.iter().zip(&mut graph.edges) {
        if edge.container != 0 || edge.sources.len() != 1 {
            continue;
        }
        let Some(at) = offsets.get(&edge.sources[0].0) else {
            continue;
        };
        for section in &mut wire.sections {
            for point in std::iter::once(&mut section.start)
                .chain(&mut section.bends)
                .chain(std::iter::once(&mut section.end))
            {
                point.x += at.x;
                point.y += at.y;
            }
        }
        for label in &mut wire.labels {
            if label.x != 0.0 || label.y != 0.0 {
                label.x += at.x;
                label.y += at.y;
            }
        }
    }
    Ok((width, height))
}

fn clip_vector(v: V, size: V) -> V {
    let x = if v.x.abs() > size.x / 2.0 {
        size.x / 2.0 / v.x.abs()
    } else {
        1.0
    };
    let y = if v.y.abs() > size.y / 2.0 {
        size.y / 2.0 / v.y.abs()
    } else {
        1.0
    };
    v.scale(x.min(y))
}
fn clipped(mut source: V, mut target: V, source_size: V, target_size: V) -> (V, V) {
    let mut vector = target.sub(source);
    let c = clip_vector(vector, source_size);
    vector = vector.sub(c);
    source = target.sub(vector);
    let c = clip_vector(vector, target_size);
    vector = vector.sub(c);
    target = source.add(vector);
    (source, target)
}

#[cfg(all(test, feature = "oracle-fixtures"))]
mod tests;

pub(crate) fn wire_node_margins(graph: &ElkGraph, node: &ElkNode, spacing: f64) -> [f64; 4] {
    arena::node_margins(graph, node, spacing)
}
