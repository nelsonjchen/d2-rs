// SPDX-License-Identifier: MPL-2.0
//! Sequence-diagram preprocess errors from d2compiler/sequence.go.
//!
//! `preprocessSequenceDiagram` records actor, branch-shape, branched-group
//! message, and hoisted-actor name-conflict errors. compileBoard returns
//! before compileMap when any were added. Placement and numbering run only
//! after that check succeeds.

use super::{Compiler, edge_creation::error, graph, keyword};
use d2_rs_core::{
    ast::{self, Shared},
    ir::{Node as IrNode, NodeId},
};
use std::collections::{HashMap, HashSet};

pub(super) fn preprocess_errors(compiler: &Compiler, board: NodeId) -> Vec<ast::Error> {
    let mut diagrams = Vec::new();
    collect_diagrams(compiler, board, board, &mut diagrams, &mut HashSet::new());
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for diagram in diagrams {
        walk(
            compiler,
            diagram,
            board,
            diagram,
            false,
            &mut errors,
            &mut seen,
        );
    }
    errors
}

/// compileMap did not run for this field's board, so its deprecation warnings
/// were never recorded. A root preprocess failure also skips every nested board.
pub(super) fn warning_skipped(
    compiler: &Compiler,
    field: NodeId,
    cache: &mut HashMap<NodeId, bool>,
) -> bool {
    let root = compiler.arena.root_map(field);
    if board_failed(compiler, root, cache) {
        return true;
    }
    let board = board_map(compiler, field);
    board != root && board_failed(compiler, board, cache)
}

/// End-of-compile warnings (board links) are skipped once any board recorded
/// a preprocess error. compileIR returns before that pass.
pub(super) fn any_preprocess_error(compiler: &Compiler, root: NodeId) -> bool {
    let mut pending = vec![root];
    let mut cache = HashMap::new();
    while let Some(map) = pending.pop() {
        if board_failed(compiler, map, &mut cache) {
            return true;
        }
        pending.extend(nested_boards(compiler, map));
    }
    false
}

fn board_failed(compiler: &Compiler, board: NodeId, cache: &mut HashMap<NodeId, bool>) -> bool {
    *cache
        .entry(board)
        .or_insert_with(|| !preprocess_errors(compiler, board).is_empty())
}

fn board_map(compiler: &Compiler, field: NodeId) -> NodeId {
    compiler
        .arena
        .parent_board(field)
        .and_then(|hit| match compiler.arena.node(hit) {
            IrNode::Map(_) => Some(hit),
            IrNode::Field(_) => compiler.arena.map(hit),
            _ => None,
        })
        .unwrap_or_else(|| compiler.arena.root_map(field))
}

fn nested_boards(compiler: &Compiler, map: NodeId) -> Vec<NodeId> {
    let mut boards = Vec::new();
    for wrapper in ["layers", "scenarios", "steps"] {
        let Some(holder) = compiler
            .graph_field(map, &[wrapper])
            .and_then(|field| compiler.arena.map(field))
        else {
            continue;
        };
        for field in map_fields(compiler, holder) {
            if let Some(child) = compiler.arena.map(field) {
                boards.push(child);
            }
        }
    }
    boards
}

fn collect_diagrams(
    compiler: &Compiler,
    map: NodeId,
    board: NodeId,
    out: &mut Vec<NodeId>,
    seen: &mut HashSet<NodeId>,
) {
    if !seen.insert(map) {
        return;
    }
    if graph::map_object_shape(compiler, map, board) == "sequence-diagram" {
        out.push(map);
        return;
    }
    for field in map_fields(compiler, map) {
        if !object_field(compiler, field) {
            continue;
        }
        if let Some(child) = compiler.arena.map(field) {
            collect_diagrams(compiler, child, board, out, seen);
        }
    }
}

fn walk(
    compiler: &Compiler,
    map: NodeId,
    board: NodeId,
    diagram: NodeId,
    is_group: bool,
    errors: &mut Vec<ast::Error>,
    seen: &mut HashSet<NodeId>,
) {
    if !seen.insert(map) {
        return;
    }
    let branched = is_group && graph::sequence_map_flags(compiler, map, board).branched;
    if branched {
        for edge in map_edges(compiler, map) {
            if let Some(node) = compiler
                .arena
                .last_ref(edge)
                .and_then(|reference| reference.ast())
            {
                errors.push(error(
                    &node,
                    "place messages inside a named branch of the branched edge-group",
                ));
            }
        }
    }
    for field in map_fields(compiler, map) {
        if !object_field(compiler, field) {
            continue;
        }
        let shape = field_shape(compiler, field, board);
        if shape == "sequence-diagram" || shape == "sequence_diagram" {
            if let Some(node) = compiler
                .arena
                .last_ref(field)
                .and_then(|reference| reference.ast())
            {
                errors.push(error(
                    &node,
                    format!(
                        "actors in sequence diagrams cannot themselves be sequence diagrams: {}",
                        field_label(compiler, field)
                    ),
                ));
            }
            continue;
        }
        let branch = branched && !endpoint_only(compiler, field);
        if branch && !shape.is_empty() {
            if let Some(node) = compiler
                .arena
                .last_ref(field)
                .and_then(|reference| reference.ast())
            {
                errors.push(error(
                    &node,
                    "a branch cannot have a shape; place nested shapes inside the branch",
                ));
            }
        }
        let checkpoint = shape == "sequence-diagram-checkpoint";
        let child_group = shape == "edge-group" || branch;
        // A non-group child of a group is hoisted onto the diagram. The
        // diagram's existing field of that name is checked before the move.
        if is_group && !child_group && !checkpoint {
            if let Some(existing) = compiler
                .arena
                .get_field_unquoted(diagram, &[field_label(compiler, field).as_str()])
            {
                let conflict = match field_shape(compiler, existing, board).as_str() {
                    "edge-group" => "an edge-group",
                    "sequence-diagram-checkpoint" => "a checkpoint",
                    _ => "",
                };
                if !conflict.is_empty() {
                    if let Some(node) = compiler
                        .arena
                        .last_ref(field)
                        .and_then(|reference| reference.ast())
                    {
                        errors.push(error(
                            &node,
                            format!(
                                "sequence diagram actor \"{}\" conflicts with {conflict} of the same name",
                                field_label(compiler, field)
                            ),
                        ));
                    }
                }
            }
        }
        if let Some(child) = compiler.arena.map(field) {
            walk(compiler, child, board, diagram, child_group, errors, seen);
        }
    }
}

fn object_field(compiler: &Compiler, field: NodeId) -> bool {
    let IrNode::Field(node) = compiler.arena.node(field) else {
        return false;
    };
    keyword(&node.name).is_none()
}

fn field_shape(compiler: &Compiler, field: NodeId, board: NodeId) -> String {
    let Some(map) = compiler.arena.map(field) else {
        return String::new();
    };
    graph::map_object_shape(compiler, map, board)
}

fn field_label(compiler: &Compiler, field: NodeId) -> String {
    match compiler.arena.node(field) {
        IrNode::Field(node) => node.name.scalar_string(),
        _ => String::new(),
    }
}

// SequenceEndpointOnly: every reference is an edge endpoint, not a declaration
// of the field itself. Such a field beside a branch is not a branch.
pub(super) fn endpoint_only(compiler: &Compiler, field: NodeId) -> bool {
    let IrNode::Field(node) = compiler.arena.node(field) else {
        return false;
    };
    let Some(references) = node.references.as_ref() else {
        return false;
    };
    if references.is_empty() {
        return false;
    }
    references.iter().all(|reference| {
        let reference = reference.read();
        let Some(context) = reference.context.as_ref() else {
            return false;
        };
        let context = context.read();
        context.edge.is_some() && !same_key_path(&reference.key_path, &context.key)
    })
}

fn same_key_path(path: &Option<Shared<ast::KeyPath>>, key: &Option<Shared<ast::Key>>) -> bool {
    let (Some(path), Some(key)) = (path, key) else {
        return path.is_none() && key.is_none();
    };
    key.read()
        .key
        .as_ref()
        .is_some_and(|key_path| Shared::ptr_eq(path, key_path))
}

fn map_fields(compiler: &Compiler, map: NodeId) -> Vec<NodeId> {
    match compiler.arena.node(map) {
        IrNode::Map(node) => node.fields.clone().unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn map_edges(compiler: &Compiler, map: NodeId) -> Vec<NodeId> {
    match compiler.arena.node(map) {
        IrNode::Map(node) => node.edges.clone().unwrap_or_default(),
        _ => Vec::new(),
    }
}
