// SPDX-License-Identifier: MPL-2.0
//! Composite primary-key member links from D2 v0.10.1 d2lsp/lspserver/sqlkey.go.

use super::Document;
use super::semantic::{
    Analysis, IrRef, Kind, Occurrence, is_string, keyword, range_key, scalar_text,
};
use d2_rs_core::ast::{self, Child, Node as _, Range, Shared};
use d2_rs_core::ir::{self, NodeId};
use d2_rs_language::format;
use std::collections::HashMap;
use std::rc::Rc;

/// A composite `shape.primary-key` member that names a column.
pub(super) struct SqlKeyRef {
    pub(super) computed: bool,
}

fn is_sql_table(name: &str) -> bool {
    // d2target.CanonicalShape == ShapeSQLTable ("sql-table").
    matches!(
        ir::go_lowercase_text(name).as_str(),
        "sql-table" | "sql_table"
    )
}

fn primary_text(arena: &ir::Arena, field: NodeId) -> Option<String> {
    let scalar = arena.primary(field)?;
    if arena.is_nil_scalar(scalar) {
        return None;
    }
    match arena.node(scalar) {
        ir::Node::Scalar(value) => value.value.unbox().map(|_| value.value.scalar_string()),
        _ => None,
    }
}

fn class_names(arena: &ir::Arena, class: NodeId) -> Vec<String> {
    if let Some(text) = primary_text(arena, class) {
        return vec![text];
    }
    let ir::Node::Field(field) = arena.node(class) else {
        return Vec::new();
    };
    let Some(composite) = field.composite else {
        return Vec::new();
    };
    let ir::Node::Array(array) = arena.node(composite) else {
        return Vec::new();
    };
    array
        .values
        .iter()
        .flatten()
        .filter_map(|id| match arena.node(*id) {
            ir::Node::Scalar(scalar) if !arena.is_nil_scalar(*id) => {
                scalar.value.unbox().map(|_| scalar.value.scalar_string())
            }
            _ => None,
        })
        .collect()
}

/// sqlkey.go sqlPrimaryKey. The key is inherited when it comes from a class.
fn sql_primary_key(arena: &ir::Arena, table: NodeId) -> Option<(NodeId, bool)> {
    let shape = arena.get_field_unquoted(table, &["shape"]);
    if let Some(shape) = shape
        && let Some(text) = primary_text(arena, shape)
    {
        if !is_sql_table(&text) {
            return None;
        }
        if let Some(options) = arena.map(shape)
            && let Some(key) = arena.get_field_unquoted(options, &["primary-key"])
        {
            return Some((key, false));
        }
    }
    let class = arena.get_field_unquoted(table, &["class"])?;
    let board = arena.map(arena.parent_board(table)?)?;
    let mut shape_type = String::new();
    let mut key = None;
    for name in class_names(arena, class) {
        let Some(class_shape) = arena.get_field_unquoted(board, &["classes", &name, "shape"])
        else {
            continue;
        };
        if let Some(text) = primary_text(arena, class_shape) {
            shape_type = text;
        }
        if let Some(options) = arena.map(class_shape)
            && let Some(field) = arena.get_field_unquoted(options, &["primary-key"])
        {
            key = Some(field);
        }
    }
    if let Some(shape) = shape
        && let Some(text) = primary_text(arena, shape)
    {
        shape_type = text;
    }
    if !is_sql_table(&shape_type) {
        return None;
    }
    if let Some(shape) = shape
        && let Some(options) = arena.map(shape)
        && let Some(field) = arena.get_field_unquoted(options, &["primary-key"])
    {
        return Some((field, false));
    }
    key.map(|key| (key, true))
}

fn sql_key_literal(node: &Child) -> bool {
    let parts = match node {
        Child::Unquoted(value) => value.read().value.clone(),
        Child::DoubleQuoted(value) => value.read().value.clone(),
        Child::Null(_)
        | Child::Suspension(_)
        | Child::Boolean(_)
        | Child::Number(_)
        | Child::SingleQuoted(_)
        | Child::Block(_) => return true,
        _ => return false,
    };
    parts.is_some_and(|parts| {
        parts.len() == 1
            && parts
                .get(0)
                .is_some_and(|part| part.read().raw_string.is_some())
    })
}

fn column_name(arena: &ir::Arena, column: NodeId) -> Option<Child> {
    match arena.node(column) {
        ir::Node::Field(field) => field.name.unbox(),
        _ => None,
    }
}

/// sqlkey.go sqlKeyOccurrences.
pub(super) fn sql_key_occurrences(
    analysis: &Analysis<'_>,
    doc: &Document,
    arena: &ir::Arena,
    ir_index: usize,
    table: NodeId,
    lines: &mut HashMap<String, Vec<String>>,
) -> Vec<Occurrence> {
    let Some((key, inherited)) = sql_primary_key(arena, table) else {
        return Vec::new();
    };
    let ir::Node::Field(key_field) = arena.node(key) else {
        return Vec::new();
    };
    let Some(composite) = key_field.composite else {
        return Vec::new();
    };
    let ir::Node::Array(array) = arena.node(composite) else {
        return Vec::new();
    };
    let values = array.values.clone().unwrap_or_default();

    // Only an authored member of the option's own array can be edited. A
    // substitution may keep a source range from another array or synthesize
    // a scalar whose spelling is no longer present in the document.
    let mut source = Range::default();
    let mut literals: HashMap<_, Child> = HashMap::new();
    if let Some(reference) = key_field.last_primary_ref() {
        let reference = reference.read();
        if let Some(ast) = reference.ast() {
            source = ast.range();
        }
        let context = reference.context.as_ref().map(|context| context.read());
        let authored = context
            .as_ref()
            .and_then(|context| context.key.as_ref())
            .and_then(|key| key.read().value.array.clone());
        let in_var = context
            .as_ref()
            .and_then(|context| context.scope_map)
            .is_some_and(|id| arena.is_var(id));
        if let Some(authored) = authored
            && !inherited
            && !reference.due_to_glob
            && !reference.due_to_lazy_glob
            && !in_var
        {
            for node in authored
                .read()
                .nodes
                .iter()
                .flat_map(ast::SharedSlice::iter)
            {
                let Some(scalar) = node.read().unbox() else {
                    continue;
                };
                if sql_key_literal(&scalar) {
                    literals.insert(range_key(&scalar.range()), scalar);
                }
            }
        }
    }

    let ir::Node::Map(table_node) = arena.node(table) else {
        return Vec::new();
    };
    let mut columns = HashMap::new();
    for column in table_node.fields.iter().flatten() {
        let ir::Node::Field(field) = arena.node(*column) else {
            continue;
        };
        if field
            .name
            .unbox()
            .is_some_and(|name| !keyword(&name).is_empty())
        {
            continue;
        }
        columns.insert(ir::go_lowercase_text(&field.name.scalar_string()), *column);
    }

    let mut out = Vec::new();
    for value in values {
        let ir::Node::Scalar(scalar) = arena.node(value) else {
            continue;
        };
        if arena.is_nil_scalar(value) {
            continue;
        }
        let Some(ast_value) = scalar.value.unbox() else {
            continue;
        };
        let column = columns.get(&ir::go_lowercase_text(&scalar.value.scalar_string()));
        let Some(column) = column.copied() else {
            continue;
        };
        let literal = literals.get(&range_key(&ast_value.range())).cloned();
        let computed = literal
            .as_ref()
            .is_none_or(|literal| scalar_text(literal) != scalar.value.scalar_string());
        let mut rng = source.clone();
        if !computed {
            let literal = literal.expect("computed is false only when a literal matched");
            rng = if is_string(&literal) {
                analysis.field_range(doc, &literal, lines)
            } else {
                literal.range()
            };
        } else if !rng.start.before(rng.end) {
            rng = ast_value.range();
        }
        out.push(Occurrence {
            rng,
            field: Some(IrRef {
                ir: ir_index,
                id: column.0,
            }),
            edge: None,
            kind: Kind::Object,
            glob: false,
            name: column_name(arena, column),
            group: 0,
            near: None,
            sql_key: Some(Rc::new(SqlKeyRef { computed })),
        });
    }
    out
}

/// sqlkey.go sharedSQLKey.
pub(super) fn shared_sql_key(
    snap: &super::semantic::Snapshot,
    symbol: &super::semantic::Symbol,
) -> bool {
    let sites: std::collections::HashSet<_> = symbol
        .occurrences
        .iter()
        .filter(|occurrence| occurrence.sql_key.is_some())
        .map(|occurrence| range_key(&occurrence.rng))
        .collect();
    !sites.is_empty()
        && snap.index.iter().any(|occurrence| {
            occurrence.sql_key.is_some()
                && occurrence.group != symbol.hit.group
                && sites.contains(&range_key(&occurrence.rng))
        })
}

/// sqlkey.go sqlKeyRename. A name valid as a map key can be parsed as a typed
/// array value. Keep its exact spelling in that case, including values like `01`.
pub(super) fn sql_key_rename(name: &str) -> String {
    let first = name.as_bytes().first().copied().unwrap_or(0);
    let quote = first.is_ascii_digit()
        || matches!(first, b'+' | b'-' | b'.')
        || name == "_"
        || ir::equal_fold(name.as_bytes(), b"true")
        || ir::equal_fold(name.as_bytes(), b"false");
    let node = if quote {
        Child::DoubleQuoted(Shared::new(ast::DoubleQuotedString::flat(name)))
    } else {
        ast::raw_string_box(name, false)
            .unbox()
            .expect("raw string")
    };
    String::from_utf8_lossy(&format::format(&node)).into_owned()
}
