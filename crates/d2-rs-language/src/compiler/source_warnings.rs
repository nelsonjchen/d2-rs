// SPDX-License-Identifier: MPL-2.0
//! Source deprecation warnings from pinned d2compiler/compile.go and d2ir/compile.go.
//! Compile prints `warn: path:line:col: message`. Validate inserts the warning code.

use super::{Compiler, graph};
use d2_rs_core::{
    ast::{self, Node},
    ir::{Node as IrNode, NodeId},
};
use std::collections::{HashMap, HashSet};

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
        // compileField never descends into vars or classes; whether a class
        // is applied is only known to the full walk.
        let mut uncompiled = HashSet::new();
        let mut members = HashMap::new();
        for field in shapes.iter().chain(&constraints) {
            match indexed_field_compiled(self, *field, &mut members) {
                None => {
                    self.collect_source_warnings_walk(root);
                    return;
                }
                Some(false) => {
                    uncompiled.insert(*field);
                }
                Some(true) => {}
            }
        }
        let saw_link = self.saw_link_field;
        let mut found = Vec::new();
        let mut skipped = HashMap::new();
        for field in shapes {
            if uncompiled.contains(&field)
                || compile_reserved_skips_shape_warning(self, field)
                || super::sequence_diagrams::warning_skipped(self, field, &mut skipped)
            {
                continue;
            }
            if let Some(warning) = shape_warning(self, field) {
                found.push(warning);
            }
        }
        for field in constraints {
            if uncompiled.contains(&field)
                || !ancestor_is_sql_table(self, field)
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

/// Visits the maps d2compiler compiles. compileField returns at `vars` and
/// `classes` (compile.go:893-920): a class map is compiled only where an
/// object or edge applies it (compileMapFields, compileEdgeMap), and of the
/// variables only a board's `vars.d2-legend` (compileLegend). The map of a
/// keyword field is never an object: compileReserved and compileStyle read
/// it, and only an edge's arrowheads compile reserved fields of their own
/// (compileArrowheads). Two graph errors also end the descent: a child of an
/// sql-table column or class field (compile.go:954-962) and a non-keyword
/// key of an edge map (compileEdgeMap).
fn walk_map(
    compiler: &Compiler,
    root: NodeId,
    found: &mut Vec<SourceWarning>,
    skipped: &mut HashMap<NodeId, bool>,
) {
    // Explicit stack: a dotted path of several thousand segments is one map
    // per segment, and a recursive walk overflows the compile thread.
    // Each entry carries the board whose classes apply to the map.
    let mut pending = vec![Visit {
        map: root,
        board: root,
        children: true,
        edge: false,
    }];
    let mut applied_classes = HashSet::new();
    while let Some(Visit {
        map,
        board,
        children: compiles_children,
        edge,
    }) = pending.pop()
    {
        let IrNode::Map(node) = compiler.arena.node(map) else {
            continue;
        };
        let fields = node.fields.clone().unwrap_or_default();
        let edges = node.edges.clone().unwrap_or_default();
        let mut children = Vec::new();
        for class in graph::class_maps_at_root(compiler, map, board).iter() {
            if applied_classes.insert(*class) {
                children.push(Visit {
                    map: *class,
                    board,
                    children: compiles_children,
                    edge,
                });
            }
        }
        // compileField reads the shape of the object that owns the parent map.
        let grandchildren = !map_is_table_or_class(compiler, map);
        for field in fields {
            match field_name(compiler, field).and_then(super::keyword) {
                Some("classes") => continue,
                Some("vars") => {
                    if map == board
                        && let Some(legend) = compiler
                            .arena
                            .map(field)
                            .and_then(|vars| compiler.graph_field(vars, &["d2-legend"]))
                            .and_then(|legend| compiler.arena.map(legend))
                    {
                        children.push(Visit {
                            map: legend,
                            board,
                            children: true,
                            edge: false,
                        });
                    }
                    continue;
                }
                _ => {}
            }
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
            let Some(child) = compiler.arena.map(field) else {
                continue;
            };
            if map == board
                && matches!(
                    field_name(compiler, field).and_then(super::keyword),
                    Some("layers" | "scenarios" | "steps")
                )
            {
                let IrNode::Map(boards) = compiler.arena.node(child) else {
                    continue;
                };
                for nested in boards.fields.as_deref().unwrap_or_default() {
                    if let Some(nested) = compiler.arena.map(*nested) {
                        children.push(Visit {
                            map: nested,
                            board: nested,
                            children: true,
                            edge: false,
                        });
                    }
                }
                continue;
            }
            match field_name(compiler, field).and_then(super::keyword) {
                None if compiles_children => children.push(Visit {
                    map: child,
                    board,
                    children: grandchildren,
                    edge: false,
                }),
                Some("source-arrowhead" | "target-arrowhead") if edge => children.push(Visit {
                    map: child,
                    board,
                    children: false,
                    edge: false,
                }),
                _ => {}
            }
        }
        for edge in edges {
            if let Some(child) = compiler.arena.map(edge) {
                // Edge map keys must be reserved keywords.
                children.push(Visit {
                    map: child,
                    board,
                    children: false,
                    edge: true,
                });
            }
        }
        // Reverse so the next pop continues in source order. The caller sorts
        // the collected warnings, so order is not part of the result.
        pending.extend(children.into_iter().rev());
    }
}

struct Visit {
    map: NodeId,
    /// The board whose classes apply.
    board: NodeId,
    /// Whether d2compiler compiles the map's non-keyword fields.
    children: bool,
    /// An edge's own map, whose arrowheads are compiled.
    edge: bool,
}

fn map_is_table_or_class(compiler: &Compiler, map: NodeId) -> bool {
    compiler
        .graph_field(map, &["shape"])
        .and_then(|shape| compiler.arena.primary(shape))
        .is_some_and(|primary| match compiler.arena.node(primary) {
            IrNode::Scalar(scalar) => matches!(
                graph::canonical_internal_shape(&scalar.value.scalar_bytes()).as_slice(),
                b"sql_table" | b"class"
            ),
            _ => false,
        })
}

/// The indexed counterpart of walk_map for one reserved field: whether
/// d2compiler compiles the map that holds it. None defers to the walk.
/// A field recorded before its object was deleted is not compiled either.
fn indexed_field_compiled(
    compiler: &Compiler,
    field: NodeId,
    members: &mut HashMap<NodeId, HashSet<NodeId>>,
) -> Option<bool> {
    let mut attached = |map: NodeId, child: NodeId| {
        members
            .entry(map)
            .or_insert_with(|| match compiler.arena.node(map) {
                IrNode::Map(node) => node
                    .fields
                    .iter()
                    .flatten()
                    .chain(node.edges.iter().flatten())
                    .copied()
                    .collect(),
                _ => HashSet::new(),
            })
            .contains(&child)
    };
    let board_keyword = |id: NodeId| {
        matches!(
            field_name(compiler, id).and_then(super::keyword),
            Some("layers" | "scenarios" | "steps")
        )
    };
    let mut map = compiler.arena.parent(field)?;
    if !attached(map, field) {
        return Some(false);
    }
    loop {
        let Some(owner) = compiler.arena.parent(map) else {
            return Some(true);
        };
        if matches!(compiler.arena.node(owner), IrNode::Edge(_)) {
            if compiler.arena.map(owner) != Some(map) {
                return Some(false);
            }
            map = compiler.arena.parent(owner)?;
            if !attached(map, owner) {
                return Some(false);
            }
            continue;
        }
        let Some(container) = compiler.arena.parent(owner) else {
            // The synthetic field above the root map.
            return Some(true);
        };
        if compiler.arena.map(owner) != Some(map) || !attached(container, owner) {
            return Some(false);
        }
        match field_name(compiler, owner).and_then(super::keyword) {
            Some("vars" | "classes") => return None,
            Some(keyword) => {
                let holder = compiler.arena.parent(container)?;
                match compiler.arena.node(holder) {
                    IrNode::Edge(_)
                        if matches!(keyword, "source-arrowhead" | "target-arrowhead") => {}
                    // vars.d2-legend is the walk's to judge.
                    IrNode::Field(_)
                        if field_name(compiler, holder).and_then(super::keyword)
                            == Some("vars") =>
                    {
                        return None;
                    }
                    _ => return Some(false),
                }
            }
            None => {
                let Some(holder) = compiler.arena.parent(container) else {
                    return Some(true);
                };
                match compiler.arena.node(holder) {
                    // Edge map keys must be reserved keywords.
                    IrNode::Edge(_) => return Some(false),
                    IrNode::Field(_) if board_keyword(holder) => return Some(true),
                    IrNode::Field(_) => {
                        if let Some(above) = compiler.arena.parent(holder)
                            && map_is_table_or_class(compiler, above)
                            && !compiler.arena.parent(above).is_some_and(board_keyword)
                        {
                            return Some(false);
                        }
                    }
                    _ => {}
                }
            }
        }
        map = container;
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

#[cfg(test)]
mod tests {
    use crate::{compiler::compile_ir, parse};
    use d2_rs_core::ast::Shared;

    fn warnings(source: &str) -> Vec<(i64, String)> {
        let parsed = parse("warnings.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, _) = compile_ir(Shared::new(parsed.map)).expect("translated IR");
        compiler
            .warnings
            .iter()
            .map(|warning| (warning.range.start.line + 1, warning.code.clone()))
            .collect()
    }

    // compileField returns at vars and classes: d2compiler/compile.go:893-920.
    #[test]
    fn uncompiled_vars_and_unapplied_classes_do_not_warn() {
        assert!(
            warnings("vars: {\n  x: {\n    shape: sequence_diagram\n  }\n}\na -> b\n").is_empty()
        );
        assert!(
            warnings(
                "vars: {\n  x: {\n    shape: sql_table\n    a: {constraint: primary_key}\n  }\n}\n"
            )
            .is_empty()
        );
        assert!(warnings("classes: {\n  x: {\n    shape: sql_table\n  }\n}\na -> b\n").is_empty());
        assert!(warnings("a: {\n  vars: {\n    x: {shape: stored_data}\n  }\n}\n").is_empty());
    }

    #[test]
    fn spread_variables_applied_classes_and_legends_warn() {
        let shape = |line| vec![(line, "deprecated-shape-name".to_owned())];
        assert_eq!(
            warnings("vars: {\n  x: {\n    shape: sql_table\n  }\n}\na: {\n  ...${x}\n}\n"),
            shape(3)
        );
        assert_eq!(
            warnings("classes: {\n  x: {\n    shape: sql_table\n  }\n}\na.class: x\nb.class: x\n"),
            shape(3)
        );
        assert_eq!(
            warnings("classes: {\n  x: {\n    shape: sql_table\n  }\n}\na -> b: {class: x}\n"),
            shape(3)
        );
        assert_eq!(
            warnings(
                "classes: {\n  x: {\n    shape: sql_table\n  }\n}\nlayers: {\n  l: {\n    a.class: x\n  }\n}\n"
            ),
            shape(3)
        );
        assert_eq!(
            warnings("vars: {\n  d2-legend: {\n    a: {shape: stored_data}\n  }\n}\nb\n"),
            shape(3)
        );
    }

    // d2ir warnDeprecatedFilter.
    #[test]
    fn deprecated_filter_operands_warn_once() {
        assert_eq!(
            warnings("*: {\n  &shape: sql_table\n  style.fill: red\n}\na.shape: sql-table\nb\n"),
            vec![(2, "deprecated-shape-name".to_owned())]
        );
        assert_eq!(
            warnings("*: {\n  !&shape: Stored_Data\n  style.fill: red\n}\na\n"),
            vec![(2, "deprecated-shape-name".to_owned())]
        );
        assert_eq!(
            warnings(
                "t: {\n  shape: sql-table\n  *: {\n    &constraint: primary_key\n    style.font-color: red\n  }\n  a: int {constraint: primary-key}\n}\n"
            ),
            vec![(4, "deprecated-constraint-name".to_owned())]
        );
        assert!(warnings("*: {\n  &shape: sql_*\n  style.fill: red\n}\na\n").is_empty());
        assert!(warnings("*: {\n  &label: sql_table\n  style.fill: red\n}\na\n").is_empty());
    }

    // Graph errors that end compileField or compileEdgeMap before the map.
    #[test]
    fn maps_behind_graph_errors_do_not_warn() {
        let shape = |line| (line, "deprecated-shape-name".to_owned());
        assert_eq!(
            warnings("x: {\n  shape: sql_table\n  a: int {\n    b: {shape: stored_data}\n  }\n}\n"),
            vec![shape(2)]
        );
        assert_eq!(
            warnings(
                "shape: sql_table\nt: {\n  shape: sql_table\n  id: int {shape: stored_data}\n}\n"
            ),
            vec![shape(1), shape(3)]
        );
        assert_eq!(
            warnings("a -> b: {\n  data: {\n    shape: sql_table\n  }\n}\nc.shape: stored_data\n"),
            vec![shape(6)]
        );
        // The same shapes through the walk.
        assert_eq!(
            warnings(
                "gone\ngone: null\nx: {\n  shape: sql_table\n  a: int {\n    b: {shape: stored_data}\n  }\n}\n"
            ),
            vec![shape(4)]
        );
    }

    // compileReserved, compileStyle and the keyword errors of compileField.
    #[test]
    fn keyword_field_maps_are_not_objects() {
        let shape = |line| (line, "deprecated-shape-name".to_owned());
        assert!(warnings("stroke-width: {\n  shape: sql_table\n}\n").is_empty());
        assert!(warnings("a.class: {\n  shape: sql_table\n}\n").is_empty());
        assert!(
            warnings("a: {\n  target-arrowhead: {\n    shape: stored_data\n  }\n}\n").is_empty()
        );
        assert_eq!(
            warnings("t: {\n  shape: sql_table\n  grid-gap: int {constraint: foreign_key}\n}\n"),
            vec![shape(2)]
        );
        // The same through the walk.
        assert_eq!(
            warnings(
                "gone\ngone: null\nt: {\n  shape: sql_table\n  grid-gap: int {constraint: foreign_key}\n}\n"
            ),
            vec![shape(4)]
        );
    }

    // A lazy glob deletes objects declared after it.
    #[test]
    fn deleted_objects_do_not_warn() {
        assert!(
            warnings("**: null\nt: {shape: sql_table; id: int {constraint: primary_key}}\n")
                .is_empty()
        );
    }

    // d2compiler.Compile returns the d2ir error before emitWarnings.
    #[test]
    fn ir_errors_discard_deprecations() {
        assert!(warnings("a: {shape: sql_table}\nclass.q: a\n").is_empty());
        assert!(
            warnings("vars: {\n  d2-config: {\n    theme-id: 300\n  }\n}\nx.style.layers: true\n")
                .is_empty()
        );
    }
}
