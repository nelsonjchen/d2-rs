// SPDX-License-Identifier: MPL-2.0
//! Compiled source graph metadata, distinct from the rendered target root.
use d2_rs_core::{Graph, LayoutResult, Node, NodeId, NodeLabelState, Point, Size};
use serde_json::{Map, Value, json};

/// Formatting Graph.AST populates source-spelling caches on Go's shared AST
/// nodes. The Rust graph projection was serialized earlier, so copy those
/// caches back only to references to the same source range and value.
#[cfg_attr(target_arch = "wasm32", inline(never))]
pub(super) fn apply_formatted_reference_spellings(parts: &mut GraphParts, ast: &Value) {
    fn collect(
        value: &Value,
        spellings: &mut std::collections::BTreeMap<(String, String), String>,
    ) {
        match value {
            Value::Object(object) => {
                if let Some(node) = object
                    .get("single_quoted_string")
                    .and_then(Value::as_object)
                    && let (Some(range), Some(text), Some(raw)) = (
                        node.get("range").and_then(Value::as_str),
                        node.get("value").and_then(Value::as_str),
                        node.get("raw").and_then(Value::as_str),
                    )
                {
                    spellings.insert((range.to_owned(), text.to_owned()), raw.to_owned());
                }
                for child in object.values() {
                    collect(child, spellings);
                }
            }
            Value::Array(array) => {
                for child in array {
                    collect(child, spellings);
                }
            }
            _ => {}
        }
    }
    fn apply(value: &mut Value, spellings: &std::collections::BTreeMap<(String, String), String>) {
        match value {
            Value::Object(object) => {
                if let Some(node) = object
                    .get_mut("single_quoted_string")
                    .and_then(Value::as_object_mut)
                    && let (Some(range), Some(text)) = (
                        node.get("range").and_then(Value::as_str),
                        node.get("value").and_then(Value::as_str),
                    )
                    && let Some(raw) = spellings.get(&(range.to_owned(), text.to_owned()))
                {
                    node.insert("raw".to_owned(), json!(raw));
                }
                for child in object.values_mut() {
                    apply(child, spellings);
                }
            }
            Value::Array(array) => {
                for child in array {
                    apply(child, spellings);
                }
            }
            _ => {}
        }
    }
    let mut spellings = std::collections::BTreeMap::new();
    collect(ast, &mut spellings);
    if spellings.is_empty() {
        return;
    }
    if let Some(objects) = parts.objects.as_array_mut() {
        for object in objects {
            if let Some(references) = object.get_mut("references") {
                apply(references, &spellings);
            }
        }
    }
}

pub(super) fn root(graph: &Graph, layout: &LayoutResult) -> Value {
    let mut root = graph.source_root.clone().unwrap_or(Value::Null);
    if let Some(rows_first) = graph.root_grid_row_directed {
        root["attributes"]["gridRowsFirst"] = Value::from(rows_first);
    }
    if !graph.nodes.is_empty() {
        // LayoutNested initializes a zero box with a nil TopLeft before the
        // backend. Specialized engines may commit a real root rectangle.
        let state = layout.synthetic_root.unwrap_or_default();
        root["box"] = graph_box(state.top_left, state.size);
        if let Some(position) = state.label_position {
            root["labelPosition"] = Value::from(position.d2_name());
        }
        if let Some(position) = state.icon_position {
            root["iconPosition"] = Value::from(position.d2_name());
        }
    }
    root
}

/// The embedded geo.Box has the same wire representation on the root and objects.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn graph_box(top_left: Option<Point>, size: Size) -> Value {
    json!({"TopLeft":top_left,"Width":size.width,"Height":size.height})
}

pub(super) fn theme(id: i64) -> Option<Value> {
    let theme = d2_rs_core::theme::find(id)?;
    let p = d2_rs_core::theme::palette(id)?;
    let n = p.neutrals;
    let s = p.special_rules;
    let mut neutrals = Map::new();
    insert_fields(
        &mut neutrals,
        &[
            ("n1", n.n1),
            ("n2", n.n2),
            ("n3", n.n3),
            ("n4", n.n4),
            ("n5", n.n5),
            ("n6", n.n6),
            ("n7", n.n7),
        ],
    );
    let mut colors = Map::new();
    colors.insert("neutrals".to_owned(), Value::Object(neutrals));
    insert_fields(
        &mut colors,
        &[
            ("b1", p.b1),
            ("b2", p.b2),
            ("b3", p.b3),
            ("b4", p.b4),
            ("b5", p.b5),
            ("b6", p.b6),
            ("aa2", p.aa2),
            ("aa4", p.aa4),
            ("aa5", p.aa5),
            ("ab4", p.ab4),
            ("ab5", p.ab5),
        ],
    );
    let mut special_rules = Map::new();
    insert_fields(
        &mut special_rules,
        &[
            ("mono", s.mono),
            ("noCornerRadius", s.no_corner_radius),
            (
                "outerContainerDoubleBorder",
                s.outer_container_double_border,
            ),
            ("containerDots", s.container_dots),
            ("capsLock", s.caps_lock),
            ("c4", s.c4),
            ("allPaper", s.all_paper),
        ],
    );
    let mut value = Map::new();
    value.insert("id".to_owned(), Value::from(id));
    value.insert("name".to_owned(), Value::from(theme.name));
    value.insert("colors".to_owned(), Value::Object(colors));
    value.insert("specialRules".to_owned(), Value::Object(special_rules));
    Some(Value::Object(value))
}

fn insert_fields<T: Copy + Into<Value>>(map: &mut Map<String, Value>, fields: &[(&str, T)]) {
    for &(name, value) in fields {
        map.insert(name.to_owned(), value.into());
    }
}

fn objects(
    graph: &Graph,
    layout: &LayoutResult,
    labels: &std::collections::BTreeMap<d2_rs_core::NodeId, String>,
    object_order: &[d2_rs_core::NodeId],
    document_root: bool,
    has_sequence: bool,
) -> Result<Value, String> {
    use d2_rs_core::{LabelPosition, ShapeKind};
    let mut rows = Vec::with_capacity(object_order.len());
    for &id in object_order {
        let node = graph.node(id).ok_or("missing compiled object")?;
        let source = graph
            .source_metadata
            .as_ref()
            .and_then(|m| m.objects.get(&id))
            .ok_or_else(|| {
                format!(
                    "compiled object has no source metadata: {}",
                    node.external_id
                )
            })?;
        // The compiler has already projected every field except references.
        // Append those in the same slot as SourceObject's flatten serializer.
        let mut value = source.value.clone();
        if !source.references.is_empty() {
            value["references"] =
                serde_json::to_value(&source.references).expect("source references are JSON");
        }
        debug_assert_eq!(value, source.to_json());
        if let Some(rows_first) = graph
            .grid_row_directed
            .get(id.0 as usize)
            .copied()
            .flatten()
        {
            value["attributes"]["gridRowsFirst"] = Value::from(rows_first);
        }
        if let Some(label) = labels.get(&id) {
            value["attributes"]["label"]["value"] = Value::String(label.clone());
        }
        // d2layouts.FitToGraph replaces the compiler's cloud ratio with the
        // nested grid root's ratio (d2layouts.go:848), as the exporter does.
        if let Some(ratio) = layout.content_aspect_ratios.get(&id) {
            value["contentAspectRatio"] = Value::from(*ratio);
        }
        let rect = layout.boxes.get(&id);
        let size = rect.map(|r| r.size).unwrap_or(node.size);
        value["box"] = graph_box(rect.map(|r| r.origin), size);
        let state = layout.node_labels.get(&id);
        let (span_scalars, sequence_actor, z_index) = if has_sequence {
            apply_sequence_object(graph, id, node, &mut value)
        } else {
            // d2layouts invokes d2sequence only for a sequence scope. The
            // ordinary object keeps its compiler scalars and zero draw order.
            debug_assert!(!d2_rs_render::source_graph_object_has_sequence_span_scalars(graph, id));
            debug_assert!(!d2_rs_render::source_graph_object_has_sequence_note_shape(
                graph, id
            ));
            debug_assert_eq!(d2_rs_render::source_graph_object_z_index(graph, id), 0);
            debug_assert!(!node.parent.map_or(graph.root_sequence_diagram, |parent| {
                graph.is_sequence_diagram(parent)
            }));
            (false, false, 0)
        };
        let position = state
            .map(|s| s.position)
            .filter(|p| *p != LabelPosition::Unset)
            .unwrap_or(node.label_position);
        let has_label = !matches!(
            node.shape,
            ShapeKind::Text | ShapeKind::Code | ShapeKind::Class | ShapeKind::SqlTable
        ) && value["attributes"]["label"]["value"]
            .as_str()
            .is_some_and(|v| !v.is_empty());
        #[cfg(debug_assertions)]
        let previous_font = previous_layout_font(graph, id, node, state, has_label, &value);
        if let Some(state) = state.filter(|s| s.font_size_committed) {
            apply_layout_font(graph, id, node, state, has_label, &mut value);
        }
        #[cfg(debug_assertions)]
        assert_eq!(value["attributes"].to_string(), previous_font.to_string());
        // Clearing a span's text does not clear an authored position pointer.
        if (has_label
            || sequence_actor
            || (span_scalars && node.label_position != LabelPosition::Unset))
            && position != LabelPosition::Unset
        {
            value["labelPosition"] = Value::from(position.d2_name());
        }
        let icon_position = state
            .and_then(|s| s.icon_position)
            .or(node.icon_position)
            .filter(|p| *p != LabelPosition::Unset);
        if value["attributes"].get("icon").is_some() {
            if let Some(position) = icon_position {
                value["iconPosition"] = Value::from(position.d2_name());
            } else if node.shape == ShapeKind::Image && state.is_some_and(|s| s.font_size_committed)
            {
                // TALA's object patch commits even an unset image icon position.
                value["iconPosition"] = Value::from("");
            }
        }
        value["zIndex"] = Value::from(z_index);
        rows.push(value);
    }
    Ok(
        if rows.is_empty()
            && (document_root
                || !graph
                    .source_metadata
                    .as_ref()
                    .is_some_and(|m| m.objects_allocated))
        {
            Value::Null
        } else {
            Value::Array(rows)
        },
    )
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn apply_sequence_object(
    graph: &Graph,
    id: NodeId,
    node: &Node,
    value: &mut Value,
) -> (bool, bool, i32) {
    let span_scalars = d2_rs_render::source_graph_object_has_sequence_span_scalars(graph, id);
    if span_scalars {
        // sequence_diagram.go replaces the whole scalar records, leaving
        // the already measured label dimensions intact.
        value["attributes"]["label"] = json!({"value":""});
        value["attributes"]["shape"] = json!({"value":"Square"});
    } else if d2_rs_render::source_graph_object_has_sequence_note_shape(graph, id) {
        value["attributes"]["shape"] = json!({"value":"Page"});
    }
    let sequence_actor = node.parent.map_or(graph.root_sequence_diagram, |parent| {
        graph.is_sequence_diagram(parent)
    });
    (
        span_scalars,
        sequence_actor,
        d2_rs_render::source_graph_object_z_index(graph, id),
    )
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn apply_layout_font(
    graph: &Graph,
    id: NodeId,
    node: &Node,
    state: &NodeLabelState,
    has_label: bool,
    value: &mut Value,
) {
    // LayoutNested restores an extracted grid root; its placeholder's
    // TALA font patch does not reach the source graph.
    if (node.grid_rows.is_some() || node.grid_columns.is_some())
        && graph.nodes().any(|(_, child)| child.parent == Some(id))
    {
        return;
    }
    if let Some(font) = state.font_size {
        value["attributes"]["style"]["fontSize"] = json!({"value":font.to_string()});
    }
    if has_label && let Some(size) = state.size {
        value["attributes"]["labelDimensions"] = json!({"width":size.width,"height":size.height});
    }
}

#[cfg(debug_assertions)]
fn previous_layout_font(
    graph: &Graph,
    id: NodeId,
    node: &Node,
    state: Option<&NodeLabelState>,
    has_label: bool,
    value: &Value,
) -> Value {
    let mut attributes = value["attributes"].clone();
    let extracted_grid = (node.grid_rows.is_some() || node.grid_columns.is_some())
        && graph.nodes().any(|(_, child)| child.parent == Some(id));
    if let Some(state) = state.filter(|s| s.font_size_committed && !extracted_grid) {
        if let Some(font) = state.font_size {
            attributes["style"]["fontSize"] = json!({"value":font.to_string()});
        }
        if let Some(size) = state.size.filter(|_| has_label) {
            attributes["labelDimensions"] = json!({"width":size.width,"height":size.height});
        }
    }
    attributes
}

fn edges(graph: &Graph, layout: &LayoutResult, has_sequence: bool) -> Result<Value, String> {
    use d2_rs_core::LabelPosition;
    let mut rows = Vec::new();
    for (id, edge) in graph.edges() {
        // TALA's committed graph omits edges consumed by step sequences.
        if layout.removed_edges.contains(&id) {
            continue;
        }
        let mut value = graph
            .source_metadata
            .as_ref()
            .and_then(|m| m.edges.get(&id))
            .ok_or_else(|| format!("compiled edge has no source metadata: {id:?}"))?
            .clone();
        value["index"] = json!(
            graph
                .edge_index(id)
                .ok_or("compiled edge has no source index")?
        );
        let arrows = graph
            .edge_arrows
            .get(id.0 as usize)
            .copied()
            .unwrap_or_default();
        value["src_arrow"] = Value::from(arrows.source);
        value["dst_arrow"] = Value::from(arrows.target);
        value["isCurve"] = Value::from(layout.route_is_curve(graph, id));
        if let Some(route) = layout.routes.get(&id).filter(|r| !r.is_empty()) {
            value["route"] = json!(route);
        }
        let label = layout.edge_labels.get(&id).or_else(|| graph.edge_label(id));
        // SetDimensions mutates Label.Value (ApplyTextTransform). The compiler
        // projection retains the original scalar for its pre-measurement API.
        if let Some(label) = label {
            value["attributes"]["label"]["value"] = Value::String(label.text.clone());
        }
        if let Some(label) = label.filter(|l| l.position != LabelPosition::Unset) {
            value["labelPosition"] = Value::from(label.position.d2_name());
        }
        let authored = graph
            .d2_edge_validation
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .and_then(|v| v.label_percentage);
        let percentage = if layout.edge_label_percentage_commits.contains(&id) {
            label.map(|v| v.percentage)
        } else {
            authored
        };
        if let Some(percentage) = percentage {
            value["labelPercentage"] = Value::from(percentage);
        }
        let columns = graph
            .edge_table_columns
            .get(id.0 as usize)
            .copied()
            .unwrap_or_default();
        if let Some(column) = columns.source {
            value["srcTableColumnIndex"] = Value::from(column);
        }
        if let Some(column) = columns.target {
            value["dstTableColumnIndex"] = Value::from(column);
        }
        let z_index = if has_sequence {
            d2_rs_render::source_graph_edge_z_index(graph, edge)
        } else {
            debug_assert_eq!(d2_rs_render::source_graph_edge_z_index(graph, edge), 0);
            0
        };
        value["zIndex"] = Value::from(z_index);
        rows.push(value);
    }
    for line in &layout.sequence_lifelines {
        rows.push(sequence_lifeline(graph, line)?);
    }
    Ok(
        if rows.is_empty() && layout.source_edge_storage != d2_rs_core::SourceEdgeStorage::Allocated
        {
            Value::Null
        } else {
            Value::Array(rows)
        },
    )
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn sequence_lifeline(graph: &Graph, line: &d2_rs_core::SequenceLifeline) -> Result<Value, String> {
    let actor = graph
        .source_metadata
        .as_ref()
        .and_then(|m| m.objects.get(&line.actor))
        .ok_or("lifeline has no source actor")?;
    let mut style = json!({"strokeWidth":{"value":"2"},"strokeDash":{"value":"6"}});
    for name in ["stroke", "strokeDash"] {
        if let Some(value) = actor.value["attributes"]["style"].get(name) {
            style[name] = value.clone();
        }
    }
    Ok(
        json!({"index":0,"isCurve":false,"route":line.route,"src_arrow":false,"dst_arrow":false,
        "attributes":{"label":{"value":""},"labelDimensions":{"width":0,"height":0},"style":style,
        "iconStyle":{},"near_key":null,"shape":{"value":""},"direction":{"value":""},"constraint":null},"zIndex":1}),
    )
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn legend(legend: &d2_rs_core::Legend) -> Result<Value, String> {
    let Some(source) = &legend.source_graph else {
        return Err("compiled legend has no source graph".into());
    };
    // compileLegend never invokes SetDimensions or layout: source objects
    // use fixed 100x100 boxes and all edges use a two-point horizontal route.
    let mut layout = LayoutResult {
        content_aspect_ratios: Default::default(),
        removed_edges: Default::default(),
        source_edge_storage: Default::default(),
        synthetic_root: None,
        route_curves: Default::default(),
        sequence_lifelines: Vec::new(),
        boxes: Default::default(),
        routes: Default::default(),
        edge_labels: Default::default(),
        edge_label_percentage_commits: Default::default(),
        node_labels: Default::default(),
        report: d2_rs_core::LayoutReport {
            selected_seed: 0,
            selected_pass: 0,
            score: Default::default(),
            improvement_passes: 0,
            candidates: Vec::new(),
            warnings: Vec::new(),
        },
    };
    for (id, _) in source.graph.nodes() {
        layout.boxes.insert(
            id,
            d2_rs_core::Rect {
                origin: d2_rs_core::Point { x: 10.0, y: 10.0 },
                size: d2_rs_core::Size {
                    width: 100.0,
                    height: 100.0,
                },
            },
        );
    }
    for (id, _) in source.graph.edges() {
        layout.routes.insert(
            id,
            vec![
                d2_rs_core::Point { x: 10.0, y: 10.0 },
                d2_rs_core::Point { x: 110.0, y: 10.0 },
            ],
        );
    }
    let visible: std::collections::BTreeSet<_> =
        legend.shapes.iter().filter_map(|s| s.source_node).collect();
    let ids = d2_rs_render::source_graph_object_order(&source.graph);
    let has_sequence = has_sequence_scopes(&source.graph);
    let all_objects = match objects(
        &source.graph,
        &layout,
        &source.labels,
        &ids,
        false,
        has_sequence,
    )? {
        Value::Array(objects) => objects,
        _ => Vec::new(),
    };
    let objects: Vec<_> = all_objects
        .into_iter()
        .zip(ids)
        .filter(|(_, id)| visible.contains(id))
        .map(|(mut v, _)| {
            v["zIndex"] = Value::from(0);
            v
        })
        .collect();
    let mut edges = match edges(&source.graph, &layout, has_sequence)? {
        Value::Array(edges) => edges,
        _ => Vec::new(),
    };
    for edge in &mut edges {
        edge["zIndex"] = Value::from(0);
    }
    let mut value = json!({});
    if !legend.label.is_empty() {
        value["label"] = json!(legend.label);
    }
    if !objects.is_empty() {
        value["objects"] = Value::Array(objects);
    }
    if !edges.is_empty() {
        value["edges"] = Value::Array(edges);
    }
    Ok(value)
}

/// The computed parts of `Graph`'s source projection. The caller serializes
/// them between its shared name, AST, root, theme and data fields.
pub(super) struct GraphParts {
    pub(super) objects: Value,
    pub(super) edges: Value,
    pub(super) legend: Option<Value>,
}

pub(super) fn graph(
    graph: &Graph,
    layout: &LayoutResult,
    labels: &std::collections::BTreeMap<d2_rs_core::NodeId, String>,
    object_order: &[d2_rs_core::NodeId],
    document_root: bool,
) -> Result<GraphParts, String> {
    let has_sequence = has_sequence_scopes(graph);
    Ok(GraphParts {
        objects: objects(
            graph,
            layout,
            labels,
            object_order,
            document_root,
            has_sequence,
        )?,
        edges: edges(graph, layout, has_sequence)?,
        legend: graph.legend.as_ref().map(legend).transpose()?,
    })
}

fn has_sequence_scopes(graph: &Graph) -> bool {
    graph.root_sequence_diagram || graph.sequence_diagram_nodes.contains(&true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiled_graph_preserves_grid_axis_order() {
        let source = concat!(
            "grid-rows: 2\n",
            "grid-columns: 1\n",
            "column: {grid-columns: 1; grid-rows: 1; a}\n",
            "single: {grid-columns: 1; b}\n",
        );
        let target = crate::compile_d2_target_json_with_policy(source, "{}", true).unwrap();
        let target: Value = serde_json::from_str(&target).unwrap();
        let graph = &target["source_graph"];
        assert_eq!(graph["root"]["attributes"]["gridRowsFirst"], true);
        let objects = graph["objects"].as_array().unwrap();
        let attributes =
            |id| &objects.iter().find(|object| object["id"] == id).unwrap()["attributes"];
        assert_eq!(attributes("column")["gridRowsFirst"], false);
        assert!(attributes("single").get("gridRowsFirst").is_none());
    }
}
