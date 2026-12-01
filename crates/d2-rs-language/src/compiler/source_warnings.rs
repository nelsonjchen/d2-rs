// SPDX-License-Identifier: MPL-2.0
//! Source deprecation warnings from pinned d2compiler/compile.go and d2ir/compile.go.
//! Compile prints `warn: path:line:col: message`. Validate inserts the warning code.

use super::{Compiler, graph};
use d2_rs_core::{
    ast::{self, Node},
    ir::{Node as IrNode, NodeId},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceWarning {
    pub code: String,
    pub range: ast::Range,
    pub message: String,
}

impl Compiler {
    pub(super) fn push_source_warning(&mut self, code: &str, range: ast::Range, message: String) {
        self.warnings.push(SourceWarning {
            code: code.to_owned(),
            range,
            message,
        });
    }

    /// Shape and constraint deprecations, plus the config warnings already
    /// recorded while configs were validated. Sorted like emitWarnings.
    pub fn collect_source_warnings(&mut self, root: NodeId) {
        let mut found = Vec::new();
        walk_map(self, root, &mut found);
        self.warnings.append(&mut found);
        self.warnings.sort_by(|left, right| {
            left.range
                .path
                .cmp(&right.range.path)
                .then(left.range.start.byte.cmp(&right.range.start.byte))
                .then(left.range.end.byte.cmp(&right.range.end.byte))
                .then(left.code.cmp(&right.code))
        });
        self.warnings
            .dedup_by(|right, left| right.code == left.code && right.range == left.range);
    }
}

fn walk_map(compiler: &Compiler, root: NodeId, found: &mut Vec<SourceWarning>) {
    // Explicit stack: a dotted path of several thousand segments is one map
    // per segment, and a recursive walk overflows the compile thread.
    let mut pending = vec![root];
    while let Some(map) = pending.pop() {
        let IrNode::Map(node) = compiler.arena.node(map) else {
            continue;
        };
        let fields = node.fields.clone().unwrap_or_default();
        let edges = node.edges.clone().unwrap_or_default();
        let mut children = Vec::new();
        for field in fields {
            if field_name(compiler, field).is_some_and(|name| super::keyword(name) == Some("shape"))
            {
                if let Some(warning) = shape_warning(compiler, field) {
                    found.push(warning);
                }
            }
            if field_name(compiler, field)
                .is_some_and(|name| super::keyword(name) == Some("constraint"))
                && ancestor_is_sql_table(compiler, field)
            {
                found.extend(constraint_warnings(compiler, field));
            }
            if let Some(child) = compiler.arena.map(field) {
                children.push(child);
            }
        }
        for edge in edges {
            if let Some(child) = compiler.arena.map(edge) {
                children.push(child);
            }
        }
        // Reverse so the next pop continues in source order. The caller sorts
        // the collected warnings, so order is not part of the result.
        pending.extend(children.into_iter().rev());
    }
}

fn field_name(compiler: &Compiler, field: NodeId) -> Option<&ast::StringBox> {
    match compiler.arena.node(field) {
        IrNode::Field(field) => Some(&field.name),
        _ => None,
    }
}

fn shape_warning(compiler: &Compiler, field: NodeId) -> Option<SourceWarning> {
    let primary = compiler.arena.primary(field)?;
    let IrNode::Scalar(scalar) = compiler.arena.node(primary) else {
        return None;
    };
    let original = scalar.value.scalar_string();
    let range = scalar.value.unbox()?.range();
    let lower =
        String::from_utf8(d2_rs_core::ir::go_lowercase(original.as_bytes())).unwrap_or_default();
    if lower == "sequence_diagram" {
        return Some(SourceWarning {
            code: "deprecated-sequence-diagram".into(),
            range,
            message: "shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".".into(),
        });
    }
    let canonical = graph::deprecated_shape_replacement(&lower)?;
    Some(SourceWarning {
        code: "deprecated-shape-name".into(),
        range,
        message: format!(
            "shape \"{original}\" is deprecated and will be removed in D2 1.0. Use \"{canonical}\" instead."
        ),
    })
}

fn constraint_warnings(compiler: &Compiler, field: NodeId) -> Vec<SourceWarning> {
    let mut values = Vec::new();
    if let Some(primary) = compiler.arena.primary(field)
        && let IrNode::Scalar(scalar) = compiler.arena.node(primary)
    {
        values.push(scalar);
    } else if let IrNode::Field(holder) = compiler.arena.node(field)
        && let Some(composite) = holder.composite
        && let IrNode::Array(array) = compiler.arena.node(composite)
    {
        for value in array.values.as_deref().unwrap_or_default() {
            if let IrNode::Scalar(scalar) = compiler.arena.node(*value) {
                values.push(scalar);
            }
        }
    }
    values
        .into_iter()
        .filter_map(|scalar| {
            let original = scalar.value.scalar_string();
            let canonical = graph::deprecated_constraint_replacement(&original)?;
            Some(SourceWarning {
                code: "deprecated-constraint-name".into(),
                range: scalar.value.unbox()?.range(),
                message: format!(
                    "constraint \"{original}\" is deprecated and will be removed in D2 1.0. Use \"{canonical}\" instead."
                ),
            })
        })
        .collect()
}

fn ancestor_is_sql_table(compiler: &Compiler, mut id: NodeId) -> bool {
    while let Some(parent) = compiler.arena.parent(id) {
        id = parent;
        if !matches!(compiler.arena.node(id), IrNode::Field(_)) {
            continue;
        }
        let Some(shape) = field_shape_text(compiler, id) else {
            continue;
        };
        return graph::canonical_internal_shape(shape.as_bytes()) == b"sql_table";
    }
    false
}

fn field_shape_text(compiler: &Compiler, field: NodeId) -> Option<String> {
    let map = compiler.arena.map(field)?;
    let IrNode::Map(node) = compiler.arena.node(map) else {
        return None;
    };
    for child in node.fields.clone().unwrap_or_default() {
        if field_name(compiler, child).is_none_or(|name| super::keyword(name) != Some("shape")) {
            continue;
        }
        let primary = compiler.arena.primary(child)?;
        let IrNode::Scalar(scalar) = compiler.arena.node(primary) else {
            continue;
        };
        return Some(scalar.value.scalar_string());
    }
    None
}
