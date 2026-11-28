// SPDX-License-Identifier: MPL-2.0
//! Substitution targets from D2 v0.10.0 d2lsp/lspserver/variable_definition.go.

use super::Position;
use super::semantic::{
    Snapshot, attribute_path, contains, flat_double_quoted, flat_unquoted, path_parts,
};
use d2_rs_core::ast::{self, Node as _, StringBox};
use d2_rs_core::ir::{self, NodeId};

/// A substitution takes its variables from the map containing its value. A
/// dotted assignment and an edge label can both be several scopes below the
/// nearest written set of braces, so start from the owner in the compiled IR.
pub(super) fn variable_at(
    snap: &Snapshot,
    arena: &ir::Arena,
    ir_index: usize,
    board: NodeId,
    key: &ast::Key,
    sub: &ast::Substitution,
) -> Option<NodeId> {
    let mut scope = Some(board);
    let owner = substitution_owner(snap, arena, ir_index, board, key);
    if let Some(owner) = owner {
        scope = arena.parent_map(owner);
        if sub.spread
            && let Some(map) = &key.value.map
            && contains(&map.read().range, Position::from_source(sub.range.start))
        {
            scope = arena.map(owner);
        }
    }
    let mut scopes = Vec::new();
    while let Some(map) = scope {
        if let Some(vars) = arena
            .get_field(map, &[flat_unquoted("vars")])
            .and_then(|vars| arena.map(vars))
        {
            scopes.push(vars);
        }
        scope = arena.parent_map(map);
    }
    let path = sub
        .path
        .iter()
        .flat_map(ast::SharedSlice::iter)
        .map(|slot| slot.read().as_ref().map(|value| value.read().clone()))
        .collect::<Vec<_>>();
    // The compiler searches all scopes for the requested spelling before
    // trying the other quoting of a reserved word.
    for fallback in [false, true] {
        for (i, vars) in scopes.iter().enumerate() {
            let field = variable_field(arena, Some(*vars), &path, fallback);
            if let Some(field) = field
                && !(i == 0 && Some(field) == owner)
            {
                return Some(field);
            }
        }
    }
    None
}

fn substitution_owner(
    snap: &Snapshot,
    arena: &ir::Arena,
    ir_index: usize,
    board: NodeId,
    key: &ast::Key,
) -> Option<NodeId> {
    let path = attribute_path(key);
    let is_edge = key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) && path.is_none();
    let start = if is_edge {
        key.edges
            .as_ref()?
            .get(0)?
            .read()
            .as_ref()
            .map(|edge| edge.read().range.clone())?
    } else {
        let path = path?;
        let last = path_parts(&path.read()).last().cloned().flatten()?;
        last.unbox()?.range()
    };
    for o in &snap.index {
        if o.near.is_some() || o.rng.path != start.path || o.rng.start != start.start {
            continue;
        }
        let owner = if !is_edge { o.field } else { o.edge };
        let Some(owner) = owner.filter(|owner| owner.ir == ir_index) else {
            continue;
        };
        if let Some(parent) = arena.parent_board(owner.node())
            && arena.map(parent) == Some(board)
        {
            return Some(owner.node());
        }
    }
    None
}

fn variable_field(
    arena: &ir::Arena,
    mut scope: Option<NodeId>,
    path: &[Option<StringBox>],
    fallback: bool,
) -> Option<NodeId> {
    let mut field = None;
    for part in path {
        let map = scope?;
        let name = part.as_ref().filter(|part| part.unbox().is_some())?;
        field = arena.get_field(map, std::slice::from_ref(name));
        let text = name.scalar_string();
        let unquoted = name.unquoted_string.is_some();
        if ast::keywords::is_reserved_keyword(&ir::go_lowercase_text(&text)) {
            if let Some(found) = field
                && let ir::Node::Field(found) = arena.node(found)
                && found.name.unquoted_string.is_some() != unquoted
                && !fallback
            {
                return None;
            }
            if field.is_none() && fallback {
                let other = if unquoted {
                    flat_double_quoted(&text)
                } else {
                    flat_unquoted(&text)
                };
                field = arena.get_field(map, &[other]);
            }
        }
        scope = field.and_then(|field| arena.map(field));
    }
    field
}
