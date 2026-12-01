// SPDX-License-Identifier: MPL-2.0
//! Source deprecation warnings from pinned d2compiler/compile.go and d2ir/compile.go.
//! Compile prints `warn: path:line:col: message`. Validate inserts the warning code.

use super::{Compiler, graph};
use d2_rs_core::{
    ast::{self, Node},
    ir::{Node as IrNode, NodeId},
};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceWarning {
    pub code: String,
    pub range: ast::Range,
    pub message: String,
    /// Board-link findings from globs or classes. Compile still prints them;
    /// validate (CheckSourceWarnings) does not.
    pub omit_on_check: bool,
}

impl Compiler {
    pub(super) fn push_source_warning(&mut self, code: &str, range: ast::Range, message: String) {
        self.warnings.push(SourceWarning {
            code: code.to_owned(),
            range,
            message,
            omit_on_check: false,
        });
    }

    /// Shape and constraint deprecations, plus the config warnings already
    /// recorded while configs were validated. Sorted like emitWarnings.
    ///
    /// Go records these in `warnAt` while compiling the field. The indexed
    /// path does the same. Imports and spreads copy IR nodes after that, so
    /// they still use the full walk.
    pub fn collect_source_warnings(&mut self, root: NodeId) {
        if self.warning_walk_needed {
            self.collect_source_warnings_walk(root);
            return;
        }
        let shapes = std::mem::take(&mut self.warning_shape_fields);
        let constraints = std::mem::take(&mut self.warning_constraint_fields);
        let saw_link = self.saw_link_field;
        let mut found = Vec::new();
        let mut skipped = HashMap::new();
        for field in shapes {
            if compile_reserved_skips_shape_warning(self, field)
                || super::sequence_diagrams::warning_skipped(self, field, &mut skipped)
            {
                continue;
            }
            if let Some(warning) = shape_warning(self, field) {
                found.push(warning);
            }
        }
        for field in constraints {
            if !ancestor_is_sql_table(self, field)
                || super::sequence_diagrams::warning_skipped(self, field, &mut skipped)
            {
                continue;
            }
            found.extend(constraint_warnings(self, field));
        }
        if saw_link && !super::sequence_diagrams::any_preprocess_error(self, root) {
            found.extend(board_link_findings(self, root));
        }
        self.finish_source_warnings(found);
    }

    pub(super) fn require_warning_walk(&mut self) {
        self.warning_walk_needed = true;
    }

    /// Called when a primary or constraint array is attached. Only fields that
    /// can carry a deprecation or a board link are kept.
    pub(super) fn note_warning_field(&mut self, field: NodeId) {
        if self.warning_walk_needed {
            return;
        }
        let IrNode::Field(holder) = self.arena.node(field) else {
            return;
        };
        match super::keyword(&holder.name) {
            Some("shape") => {
                if field_scalar_may_warn(self, field) {
                    self.warning_shape_fields.push(field);
                }
            }
            Some("constraint") => {
                if field_scalar_may_warn(self, field) || constraint_array_may_warn(self, field) {
                    self.warning_constraint_fields.push(field);
                }
            }
            Some("link") => self.saw_link_field = true,
            _ => {}
        }
    }

    fn collect_source_warnings_walk(&mut self, root: NodeId) {
        let mut found = Vec::new();
        let mut skipped = HashMap::new();
        walk_map(self, root, &mut found, &mut skipped);
        if !super::sequence_diagrams::any_preprocess_error(self, root) {
            found.extend(board_link_findings(self, root));
        }
        self.finish_source_warnings(found);
    }

    fn finish_source_warnings(&mut self, mut found: Vec<SourceWarning>) {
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

fn walk_map(
    compiler: &Compiler,
    root: NodeId,
    found: &mut Vec<SourceWarning>,
    skipped: &mut HashMap<NodeId, bool>,
) {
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
                && !compile_reserved_skips_shape_warning(compiler, field)
                && !super::sequence_diagrams::warning_skipped(compiler, field, skipped)
            {
                if let Some(warning) = shape_warning(compiler, field) {
                    found.push(warning);
                }
            }
            if field_name(compiler, field)
                .is_some_and(|name| super::keyword(name) == Some("constraint"))
                && ancestor_is_sql_table(compiler, field)
                && !super::sequence_diagrams::warning_skipped(compiler, field, skipped)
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
fn board_link_findings(compiler: &Compiler, root: NodeId) -> Vec<SourceWarning> {
    graph::board_link_warnings(compiler, root)
        .into_iter()
        .map(|warning| SourceWarning {
            code: "unresolved-board-link".to_owned(),
            range: warning.range,
            message: warning.message,
            omit_on_check: !warning.authored,
        })
        .collect()
}

fn field_scalar_may_warn(compiler: &Compiler, field: NodeId) -> bool {
    let Some(primary) = compiler.arena.primary(field) else {
        return false;
    };
    let IrNode::Scalar(scalar) = compiler.arena.node(primary) else {
        return false;
    };
    scalar_may_warn(&scalar.value)
}

fn scalar_may_warn(value: &ast::ScalarBox) -> bool {
    super::substitutions::scalar_has_substitution(value) || value.scalar_bytes().contains(&b'_')
}

fn constraint_array_may_warn(compiler: &Compiler, field: NodeId) -> bool {
    let IrNode::Field(holder) = compiler.arena.node(field) else {
        return false;
    };
    let Some(composite) = holder.composite else {
        return false;
    };
    let IrNode::Array(array) = compiler.arena.node(composite) else {
        return false;
    };
    array
        .values
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(|value| match compiler.arena.node(*value) {
            IrNode::Scalar(scalar) => scalar_may_warn(&scalar.value),
            _ => false,
        })
}

fn field_name(compiler: &Compiler, field: NodeId) -> Option<&ast::StringBox> {
    match compiler.arena.node(field) {
        IrNode::Field(field) => Some(&field.name),
        _ => None,
    }
}
fn compile_reserved_skips_shape_warning(compiler: &Compiler, field: NodeId) -> bool {
    // compileReserved returns before compileShape, so a rejected connection
    // composite does not emit the shape deprecation warning.
    let IrNode::Field(holder) = compiler.arena.node(field) else {
        return false;
    };
    if holder.composite.is_none() || holder.name.scalar_string() != "shape" {
        return false;
    }
    if compiler.arena.parent_edge(field).is_some() {
        return true;
    }
    let mut id = field;
    while let Some(parent) = compiler.arena.parent_field(id) {
        if field_name(compiler, parent).is_some_and(|name| {
            matches!(
                super::keyword(name),
                Some("source-arrowhead" | "target-arrowhead")
            )
        }) {
            return true;
        }
        id = parent;
    }
    false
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
            omit_on_check: false,
        });
    }
    let canonical = graph::deprecated_shape_replacement(&lower)?;
    Some(SourceWarning {
        code: "deprecated-shape-name".into(),
        range,
        message: format!(
            "shape \"{original}\" is deprecated and will be removed in D2 1.0. Use \"{canonical}\" instead."
        ),
        omit_on_check: false,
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
                omit_on_check: false,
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
