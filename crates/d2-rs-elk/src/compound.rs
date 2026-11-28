// Copyright (c) 2026 The elk-go Authors.
// SPDX-License-Identifier: EPL-2.0
//! Sibling projection and publication for elk-go's native compound routes.

mod routing;

use crate::property::flag;
use crate::utility::option;
use crate::{ElkAlgorithm, ElkEdge, ElkGraph, ElkNode, ElkOptions, ElkPort, LayeringError};
use d2_rs_core::{Point, Rect, Size};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(crate) const ROUTE_OPTION: &str = "elkgo.routeCrossContainerEdges";

pub(crate) fn common_owner(
    mut left: usize,
    mut right: usize,
    parent: impl Fn(usize) -> usize,
) -> usize {
    // Ancestors precede their descendants in the imported node arena.
    while left != right {
        if left > right {
            left = parent(left);
        } else {
            right = parent(right);
        }
    }
    left
}

pub(crate) fn projecting_owner(
    source: usize,
    target: usize,
    container: usize,
    parent: impl Fn(usize) -> usize,
) -> Option<usize> {
    if source == target || (source != 0 && target != 0 && parent(source) == parent(target)) {
        return None;
    }
    Some(if container == source || container == target {
        parent(container)
    } else {
        container
    })
}

#[derive(Default)]
pub(crate) struct Placement {
    pub(crate) projected_edges: HashSet<String>,
    pub(crate) radial_components: HashMap<String, Vec<Vec<String>>>,
}

pub(crate) fn incidence_order<'a>(
    edges: &'a [ElkEdge],
    placement: &'a Placement,
) -> impl Iterator<Item = usize> + Clone + 'a {
    let ordinary = (0..edges.len()).filter(|&i| !placement.projected_edges.contains(&edges[i].id));
    let projected = (!placement.projected_edges.is_empty())
        .then_some(0..edges.len())
        .into_iter()
        .flatten()
        .filter(|&i| placement.projected_edges.contains(&edges[i].id));
    ordinary.chain(projected)
}

#[derive(Clone, Copy)]
struct Endpoint<'a> {
    node: usize,
    port: Option<&'a ElkPort>,
}

struct Hierarchy<'a> {
    nodes: Vec<Node<'a>>,
    endpoints: HashMap<&'a str, Endpoint<'a>>,
}

struct Node<'a> {
    id: &'a str,
    wire: Option<&'a ElkNode>,
    parent: usize,
    children: Vec<usize>,
    enabled: bool,
}

impl<'a> Hierarchy<'a> {
    fn new(root: &'a str, children: &'a [ElkNode]) -> Self {
        let mut hierarchy = Self {
            nodes: vec![Node {
                id: root,
                wire: None,
                parent: 0,
                children: Vec::new(),
                enabled: true,
            }],
            endpoints: HashMap::from([(
                root,
                Endpoint {
                    node: 0,
                    port: None,
                },
            )]),
        };
        hierarchy.add_children(0, children);
        hierarchy
    }

    fn add_children(&mut self, parent: usize, children: &'a [ElkNode]) {
        for wire in children {
            let node = self.nodes.len();
            self.nodes[parent].children.push(node);
            self.nodes.push(Node {
                id: &wire.id,
                wire: Some(wire),
                parent,
                children: Vec::new(),
                enabled: self.nodes[parent].enabled
                    && !wire
                        .layout_options
                        .as_ref()
                        .is_some_and(|o| flag(o, "noLayout", false)),
            });
            self.endpoints
                .insert(&wire.id, Endpoint { node, port: None });
            for port in &wire.ports {
                self.endpoints.insert(
                    &port.id,
                    Endpoint {
                        node,
                        port: Some(port),
                    },
                );
            }
            self.add_children(node, &wire.children);
        }
    }

    fn child_in_layout(&self, mut node: usize, owner: usize) -> usize {
        while node != owner && self.nodes[node].parent != owner {
            node = self.nodes[node].parent;
        }
        node
    }
}

struct CompoundEdge {
    index: usize,
    container: usize,
    owner: usize,
    source: usize,
    target: usize,
    algorithm: ElkAlgorithm,
}

#[derive(Default)]
struct TreeProjection(HashMap<usize, usize>);

impl TreeProjection {
    fn root(&mut self, mut node: usize) -> usize {
        let mut root = node;
        while let Some(&parent) = self.0.get(&root) {
            root = parent;
        }
        while node != root {
            node = self.0.insert(node, root).expect("projection parent");
        }
        root
    }

    fn connect(&mut self, source: usize, target: usize) -> Option<(usize, usize)> {
        let src_root = self.root(source);
        let dst_root = self.root(target);
        if src_root == dst_root {
            return None;
        }
        if target != dst_root && source == src_root {
            self.0.insert(src_root, dst_root);
            return Some((target, source));
        }
        self.0.insert(dst_root, src_root);
        Some((source, dst_root))
    }

    fn components(&mut self, hierarchy: &Hierarchy<'_>, owner: usize) -> Vec<Vec<String>> {
        let mut indices = HashMap::new();
        let mut groups: Vec<Vec<String>> = Vec::new();
        for &child in &hierarchy.nodes[owner].children {
            let root = self.root(child);
            let index = *indices.entry(root).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[index].push(hierarchy.nodes[child].id.to_owned());
        }
        groups
    }
}

pub(crate) fn layout(
    graph: &mut ElkGraph,
    options: ElkOptions,
    algorithm: ElkAlgorithm,
    execute: impl FnOnce(&mut ElkGraph, ElkOptions, &Placement) -> Result<(), LayeringError>,
) -> Result<(), LayeringError> {
    if !flag(&graph.layout_options, ROUTE_OPTION, false) || graph.edges.is_empty() {
        return execute(graph, options, &Placement::default());
    }
    let has_descendants = graph
        .children
        .iter()
        .any(|child| !child.children.is_empty());
    if !has_descendants
        && !graph.edges.iter().any(|edge| {
            edge.sources
                .iter()
                .chain(&edge.targets)
                .any(|id| id == &graph.id)
        })
    {
        return execute(graph, options, &Placement::default());
    }

    let hierarchy = Hierarchy::new(&graph.id, &graph.children);
    let mut compound = Vec::new();
    let mut binary = Vec::new();
    for (index, edge) in graph.edges.iter().enumerate() {
        let ([source], [target]) = (edge.sources.as_slice(), edge.targets.as_slice()) else {
            continue;
        };
        let Some((source, target)) = hierarchy
            .endpoints
            .get(source.as_str())
            .zip(hierarchy.endpoints.get(target.as_str()))
        else {
            continue;
        };
        let (source, target) = (source.node, target.node);
        let parent = |node: usize| hierarchy.nodes[node].parent;
        let container = common_owner(source, target, parent);
        binary.push((index, container, source, target));
        let Some(owner) = projecting_owner(source, target, container, parent) else {
            continue;
        };
        if !hierarchy.nodes[source].enabled
            || !hierarchy.nodes[target].enabled
            || edge
                .layout_options
                .as_ref()
                .is_some_and(|o| flag(o, "noLayout", false))
        {
            continue;
        }
        let provider = if owner == 0 {
            algorithm
        } else {
            hierarchy.nodes[owner]
                .wire
                .and_then(|node| node.layout_options.as_ref())
                .and_then(|o| option(o, "algorithm"))
                .and_then(Value::as_str)
                .and_then(|s| ElkAlgorithm::parse(s).ok())
                .unwrap_or(ElkAlgorithm::Layered)
        };
        if provider.routes_native_compound_edges() {
            compound.push(CompoundEdge {
                index,
                container,
                owner,
                source: hierarchy.child_in_layout(source, owner),
                target: hierarchy.child_in_layout(target, owner),
                algorithm: provider,
            });
        }
    }
    let mut placement = Placement::default();
    if compound.is_empty() {
        return execute(graph, options, &placement);
    }

    let hidden: HashSet<_> = compound.iter().map(|edge| edge.index).collect();
    let mut trees = HashMap::<usize, TreeProjection>::new();
    for edge in &compound {
        if edge.algorithm == ElkAlgorithm::Radial
            || (edge.algorithm == ElkAlgorithm::MrTree && edge.source != edge.target)
        {
            trees.entry(edge.owner).or_default();
        }
    }
    for (index, owner, source, target) in binary {
        if let Some(tree) = trees.get_mut(&owner)
            && !hidden.contains(&index)
        {
            let src = tree.root(source);
            let dst = tree.root(target);
            if src != dst {
                tree.0.insert(dst, src);
            }
        }
    }

    // Keep the providers' edge indices and authored metadata. Only swap the
    // endpoint lists and route geometry for the edges being projected.
    let mut original = Vec::with_capacity(compound.len());
    for edge in &compound {
        let both_children =
            edge.source != edge.target && edge.source != edge.owner && edge.target != edge.owner;
        let endpoints = if !both_children {
            None
        } else if let Some(tree) = trees.get_mut(&edge.owner) {
            tree.connect(edge.source, edge.target)
        } else {
            Some((edge.source, edge.target))
        };
        let wire = &mut graph.edges[edge.index];
        original.push((
            std::mem::take(&mut wire.sources),
            std::mem::take(&mut wire.targets),
            std::mem::take(&mut wire.sections),
        ));
        if let Some((src, dst)) = endpoints {
            wire.sources.push(hierarchy.nodes[src].id.to_owned());
            wire.targets.push(hierarchy.nodes[dst].id.to_owned());
            placement.projected_edges.insert(wire.id.clone());
        }
    }
    for (owner, mut tree) in trees {
        if compound
            .iter()
            .any(|edge| edge.owner == owner && edge.algorithm == ElkAlgorithm::Radial)
        {
            let groups = tree.components(&hierarchy, owner);
            if groups.len() > 1 {
                placement
                    .radial_components
                    .insert(hierarchy.nodes[owner].id.to_owned(), groups);
            }
        }
    }

    let result = execute(graph, options, &placement);
    for (entry, (sources, targets, sections)) in compound.iter().zip(original) {
        let wire = &mut graph.edges[entry.index];
        wire.sources = sources;
        wire.targets = targets;
        // The provider's temporary section supplies the generated ID when
        // no authored section existed. The router will replace its geometry.
        if !sections.is_empty() || result.is_err() {
            wire.sections = sections;
        }
    }
    result?;
    routing::route(graph, &compound)
}

fn rect(origin: Point, width: f64, height: f64) -> Rect {
    Rect {
        origin,
        size: Size { width, height },
    }
}
