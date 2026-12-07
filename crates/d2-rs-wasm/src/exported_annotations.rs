// SPDX-License-Identifier: MPL-2.0
//! d2exporter.Export's annotation pass over the published target shapes:
//! groupLassos (d2exporter/export.go:39-78) and the caption's cue marks
//! (d2exporter/export.go:152-173).
use std::collections::{BTreeMap, HashSet};

use d2_rs_core::{Graph, Node, NodeId};
use serde_json::{Map, Value};

/// d2target.Annotation's field order.
const ANNOTATION_KEYS: [&str; 9] = [
    "label",
    "labelWidth",
    "labelHeight",
    "shape",
    "position",
    "stroke",
    "fontColor",
    "members",
    "cues",
];

type Shape<'a> = (Value, Option<(NodeId, &'a Node)>);

fn is_lasso(shape: &Value) -> bool {
    shape["annotation"]["shape"] == "lasso"
}

fn in_field_order(annotation: &mut Map<String, Value>) {
    let mut fields = std::mem::take(annotation);
    for key in ANNOTATION_KEYS {
        if let Some(value) = fields.remove(key) {
            annotation.insert(key.to_owned(), value);
        }
    }
    annotation.extend(fields);
}

/// Shape.Annotation precedes Shape.ZIndex.
fn set_annotation(shape: &mut Value, annotation: Value) {
    let Some(fields) = shape.as_object_mut() else {
        return;
    };
    let z_index = fields.remove("zIndex");
    fields.insert("annotation".to_owned(), annotation);
    if let Some(z_index) = z_index {
        fields.insert("zIndex".to_owned(), z_index);
    }
}

/// Joins lassos that share a class or glob, then marks shapes a caption names.
pub(super) fn finish(graph: &Graph, shapes: &mut [Shape<'_>]) {
    let mut owners = BTreeMap::<&str, usize>::new();
    let mut joined = Vec::new();
    let mut held = HashSet::new();
    for (index, (shape, node)) in shapes.iter().enumerate() {
        if !is_lasso(shape) {
            continue;
        }
        if let Some(id) = shape["id"].as_str() {
            held.insert(id.to_owned());
        }
        let group = node
            .and_then(|(id, _)| graph.node_annotations.get(&id))
            .map_or("", |annotation| annotation.group.as_str());
        if group.is_empty() {
            continue;
        }
        match owners.get(group) {
            Some(&owner) => joined.push((owner, index)),
            None => {
                owners.insert(group, index);
            }
        }
    }
    for (owner, index) in joined {
        let Some(Value::Object(mut taken)) = shapes[index]
            .0
            .as_object_mut()
            .and_then(|shape| shape.remove("annotation"))
        else {
            continue;
        };
        let id = shapes[index].0["id"].clone();
        let Some(mark) = shapes[owner].0["annotation"].as_object_mut() else {
            continue;
        };
        match mark
            .entry("members")
            .or_insert_with(|| Value::Array(Vec::new()))
        {
            Value::Array(members) => members.push(id),
            _ => continue,
        }
        // The loop has one note and one pen. Each comes from the first of its
        // shapes to set one.
        if !mark.contains_key("label") {
            for key in ["label", "labelWidth", "labelHeight"] {
                if let Some(value) = taken.remove(key) {
                    mark.insert(key.to_owned(), value);
                }
            }
        }
        for key in ["stroke", "fontColor", "position"] {
            if !mark.contains_key(key)
                && let Some(value) = taken.remove(key)
            {
                mark.insert(key.to_owned(), value);
            }
        }
        in_field_order(mark);
    }
    let Some(caption) = &graph.root_annotation else {
        return;
    };
    for id in &caption.cues {
        // A shape in a lasso is already marked, whichever shape carries the loop.
        if held.contains(id) {
            continue;
        }
        let Some((shape, node)) = shapes
            .iter_mut()
            .find(|(shape, _)| shape["id"].as_str() == Some(id))
        else {
            continue;
        };
        if !shape["annotation"].is_null() {
            continue;
        }
        let container =
            node.is_some_and(|(id, _)| graph.nodes().any(|(_, child)| child.parent == Some(id)));
        let mark = if container {
            "brace"
        } else if shape["type"] == "text" {
            "underline"
        } else {
            "circle"
        };
        let mut annotation = Map::new();
        annotation.insert("shape".to_owned(), mark.into());
        if let Some(pen) = caption.stroke.as_deref().filter(|pen| !pen.is_empty()) {
            annotation.insert("stroke".to_owned(), pen.into());
        }
        set_annotation(shape, Value::Object(annotation));
    }
}
