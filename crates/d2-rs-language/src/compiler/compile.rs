// SPDX-License-Identifier: MPL-2.0
//! Initial connected AST-to-IR compiler. Untranslated language features are
//! rejected explicitly before compilation; they must not masquerade as passing.
use super::Compiler;
use d2_rs_core::{
    ast::{self, Node as AstNode, Shared},
    ir::*,
};

#[derive(Debug, Clone)]
pub struct UntranslatedFeature {
    pub feature: &'static str,
    pub range: ast::Range,
}
impl std::fmt::Display for UntranslatedFeature {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}: compiler feature not translated: {}",
            self.range, self.feature
        )
    }
}
impl std::error::Error for UntranslatedFeature {}

/// A compiler failure outside ordinary source diagnostics.
#[derive(Debug, Clone)]
pub enum CompileError {
    Untranslated(UntranslatedFeature),
    /// Go dereferences a typed nil *Map while walking a board base.
    NilBoardBase,
    /// A runtime fault while parsing an imported source.
    Parser(crate::parser::ParserFault),
}

impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Untranslated(error) => error.fmt(f),
            Self::Parser(error) => error.fmt(f),
            Self::NilBoardBase => f.write_str("panic recovered: runtime error: invalid memory address or nil pointer dereference\nnative source context: d2ir.walkVariableExpansion"),
        }
    }
}
impl std::error::Error for CompileError {}
impl From<UntranslatedFeature> for CompileError {
    fn from(error: UntranslatedFeature) -> Self {
        Self::Untranslated(error)
    }
}

/// Compile the currently translated language subset. The returned compiler
/// retains partial IR and ordered D2 errors for diagnostics. A successful Rust
/// Result is not a successful D2 compile unless `compiler.errors` is empty.
pub fn compile_ir(source: Shared<ast::Map>) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_options(source, CompileOptions::default())
}
/// Compile with an explicit native or virtual filesystem provider.
pub fn compile_ir_with_imports(
    source: Shared<ast::Map>,
    opener: super::imports::ImportOpener,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_options(
        source,
        CompileOptions {
            import_opener: Some(opener),
            ..Default::default()
        },
    )
}
/// Options for the translated IR compiler. Source AST positions are supplied by
/// the caller; `utf16_positions` controls parsing of newly opened imports.
#[derive(Default)]
pub struct CompileOptions {
    pub import_opener: Option<super::imports::ImportOpener>,
    pub utf16_positions: bool,
}
/// Work limits for native compilation. Kept separate from filesystem options
/// so existing explicit `CompileOptions` initializers remain compatible.
#[derive(Default)]
pub struct CompileLimits {
    /// Glob traversal/materialization work; zero selects 65,536.
    pub max_glob_expansion: i64,
    /// Distinct glob segment/endpoint combinations; zero selects 1,024.
    pub max_edge_expansion: i64,
    /// All glob endpoint-pair examinations, including replays; zero selects 65,536.
    pub max_edge_expansion_work: i64,
    /// Compilation-wide substitution/copy work. Zero selects the pinned
    /// upstream default (65,536); negative values are invalid.
    pub max_variable_expansion: i64,
}
/// Cooperative context check for an IR compilation. Return the original cause
/// (for example `LayoutError::Cancelled` or `DeadlineExceeded`) to stop work.
/// A shared `CancellationToken` can be used with `Box::new(move || token.error())`.
pub type CompileContext = Box<dyn FnMut() -> Option<d2_rs_core::LayoutError>>;
/// Compile with explicit filesystem and imported source-position options.
pub fn compile_ir_with_options(
    source: Shared<ast::Map>,
    options: CompileOptions,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_limits(source, options, CompileLimits::default())
}
/// Compile with explicit work limits, sharing the default substitution limit.
pub fn compile_ir_with_limits(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_context(source, options, limits, None)
}
/// Compile a parsed AST with a caller-provided context. Checks precede work
/// limit validation and recur during IR construction and expansion. A canceled
/// result retains diagnostic partial IR, but must never be published as success:
/// `context_error` holds the typed cause and `errors` contains its exact text.
/// This context does not control the caller's earlier parse or later graph pass.
pub fn compile_ir_with_context(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_import_resolver(source, options, limits, context, None)
}

/// Compile with a filesystem-owned import path resolver. `None` preserves
/// virtual slash-separated names; native file providers pass
/// `Some(Box::new(imports::native_import_path))`. Both imports and peeks use it.
/// Kept separate from CompileOptions to preserve existing provider callbacks.
pub fn compile_ir_with_import_resolver(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
    path_resolver: Option<super::imports::ImportPathResolver>,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_source_animation(source, options, limits, context, path_resolver, None)
}

/// Compile endpoint boards and, when requested, their incoming step samples.
pub fn compile_ir_with_source_animation(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
    path_resolver: Option<super::imports::ImportPathResolver>,
    animation: Option<super::SourceAnimation>,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_with_animation_sampling(
        source,
        options,
        limits,
        context,
        path_resolver,
        animation,
        super::TweenSampling::Legacy,
    )
}

/// Selects the frame clock for incoming transition samples.
pub fn compile_ir_with_animation_sampling(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
    path_resolver: Option<super::imports::ImportPathResolver>,
    animation: Option<super::SourceAnimation>,
    sampling: super::TweenSampling,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_checked(
        source,
        options,
        limits,
        context,
        path_resolver,
        animation,
        sampling,
        None,
    )
}

/// Compile as `d2 validate` does (Go CompileOptions.CheckSourceWarnings):
/// glob findings and the requested opt-in rules join `Compiler::warnings`.
pub fn compile_ir_with_source_checks(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
    path_resolver: Option<super::imports::ImportPathResolver>,
    checks: super::SourceCheckOptions,
) -> Result<(Compiler, NodeId), CompileError> {
    compile_ir_checked(
        source,
        options,
        limits,
        context,
        path_resolver,
        None,
        super::TweenSampling::Legacy,
        Some(checks),
    )
}

#[allow(clippy::too_many_arguments)]
fn compile_ir_checked(
    source: Shared<ast::Map>,
    options: CompileOptions,
    limits: CompileLimits,
    context: Option<CompileContext>,
    path_resolver: Option<super::imports::ImportPathResolver>,
    animation: Option<super::SourceAnimation>,
    sampling: super::TweenSampling,
    checks: Option<super::SourceCheckOptions>,
) -> Result<(Compiler, NodeId), CompileError> {
    let entry = checks.map(|_| source.clone());
    let mut c = Compiler {
        context,
        import_opener: options.import_opener,
        import_state: super::imports::ImportState {
            utf16_positions: options.utf16_positions,
            path_resolver,
            ..Default::default()
        },
        ..Default::default()
    };
    if let Some(checks) = checks {
        c.glob_warnings = Some(Box::new(super::warn_globs::GlobWarningObserver::new(
            source.read().range.path.clone(),
            checks.unmatched_glob,
        )));
    }
    let root = c.arena.new_root();
    if c.stopped() {
        c.publish_context_error();
        return Ok((c, root));
    }
    // Upstream validates variable, glob, edge and edge-work limits in order.
    for (name, limit) in [
        ("MaxVariableExpansion", limits.max_variable_expansion),
        ("MaxGlobExpansion", limits.max_glob_expansion),
    ] {
        if limit < 0 {
            c.errors.push(ast::Error {
                message: format!("{name} must not be negative"),
                ..Default::default()
            });
            return Ok((c, root));
        }
    }
    if limits.max_glob_expansion > 0 {
        c.glob_expansion.limit = limits.max_glob_expansion as u64;
    }
    for (name, limit) in [
        ("MaxEdgeExpansion", limits.max_edge_expansion),
        ("MaxEdgeExpansionWork", limits.max_edge_expansion_work),
    ] {
        if limit < 0 {
            c.errors.push(ast::Error {
                message: format!("{name} must not be negative"),
                ..Default::default()
            });
            return Ok((c, root));
        }
    }
    if limits.max_edge_expansion > 0 {
        c.edge_expansion.limit = limits.max_edge_expansion as u64;
    }
    if limits.max_edge_expansion_work > 0 {
        c.edge_expansion.work_limit = limits.max_edge_expansion_work as u64;
    }
    if limits.max_variable_expansion > 0 {
        c.variable_expansion
            .limit
            .set(limits.max_variable_expansion as u64);
    }
    c.import_state.stack.push(source.read().range.path.clone());
    let parent = c.arena.parent(root).unwrap();
    let Node::Field(f) = c.arena.node(parent) else {
        unreachable!()
    };
    {
        let context = f.references.as_ref().unwrap()[0]
            .read()
            .context
            .clone()
            .unwrap();
        let mut context = context.write();
        context.scope = Some(source.clone());
        context.scope_ast = Some(source.clone());
    }
    if let Some(animation) = animation {
        c.begin_tween_bindings(animation);
    }
    c.compile_map(root, source.clone(), source);
    if let Some(animation) = animation
        && !c.stopped()
    {
        c.retain_tween_bindings(root, animation);
    }
    c.compile_substitutions(root, Vec::new());
    c.resolve_shape_changes();
    c.spread_deletions = None;
    if !c.stopped() {
        c.overlay_classes(root);
    }
    if !c.stopped() {
        c.reserve_variable_aliases(root);
    }
    if !c.stopped() {
        c.remove_suspended_fields(root);
    }
    if let Some(animation) = animation
        && c.errors.is_empty()
        && !c.stopped()
    {
        c.compile_tweens(root, animation, sampling);
    }
    c.arena.clear_tween_origins();
    c.import_state.pop();
    // Go returns a context cause ahead of accumulated source diagnostics.
    c.stopped();
    c.publish_context_error();
    if c.errors.is_empty()
        && let Some(message) = c.variable_expansion_error.clone()
    {
        c.errors.push(ast::Error {
            message,
            ..Default::default()
        });
    }
    if c.nil_board_base {
        return Err(CompileError::NilBoardBase);
    }
    if let Some(fault) = c.parser_fault.take() {
        return Err(CompileError::Parser(fault));
    }
    if let Some(pending) = c.untranslated.first() {
        return Err(pending.clone().into());
    }
    if c.errors.is_empty() {
        let mut pending = std::mem::take(&mut c.deprecated_filter_warnings);
        c.warnings.append(&mut pending);
    }
    if let (Some(checks), Some(entry)) = (checks, entry)
        && c.errors.is_empty()
    {
        c.finish_glob_warnings(root);
        if checks.overwritten_style {
            c.warn_overwritten_styles(&entry, root);
        }
    }
    // d2compiler.Compile returns a d2ir.Compile error before emitWarnings, so
    // the deprecations d2ir reported on the way are never printed.
    if c.errors.is_empty() {
        c.collect_source_warnings(root);
    } else {
        c.warnings.clear();
    }
    Ok((c, root))
}
impl Compiler {
    pub(super) fn stopped(&mut self) -> bool {
        if self.halted {
            return true;
        }
        if let Some(error) = self.context.as_mut().and_then(|check| check()) {
            self.context_error = Some(error);
            self.halted = true;
            return true;
        }
        false
    }
    fn publish_context_error(&mut self) {
        if let Some(error) = &self.context_error {
            self.errors = vec![ast::Error {
                message: error.to_string(),
                ..Default::default()
            }];
        }
    }
    pub(super) fn compile_map(
        &mut self,
        dst: NodeId,
        source: Shared<ast::Map>,
        scope: Shared<ast::Map>,
    ) {
        self.compile_map_with_checks(dst, source, scope, true);
    }

    pub(super) fn compile_map_with_checks(
        &mut self,
        dst: NodeId,
        source: Shared<ast::Map>,
        scope: Shared<ast::Map>,
        check_filters: bool,
    ) {
        if self.stopped() {
            return;
        }
        self.push_map_globs(dst);
        let nodes = if !check_filters || self.filter_map(dst, source.clone(), scope.clone()) {
            source.read().children()
        } else {
            Vec::new()
        };
        for node in nodes {
            if self.stopped() {
                break;
            }
            match node {
                ast::Child::Key(key) => {
                    if self.glob_warnings.is_some() {
                        self.register_glob_warning(&key, dst);
                    }
                    self.compile_key(Shared::new(RefContext {
                        key: Some(key),
                        scope: Some(source.clone()),
                        scope_map: Some(dst),
                        scope_ast: Some(scope.clone()),
                        ..Default::default()
                    }))
                }
                ast::Child::Import(import) => self.compile_spread_import(dst, import),
                ast::Child::Substitution(sub) => {
                    self.substitution_placeholder(dst, sub, source.clone(), scope.clone())
                }
                ast::Child::Comment(_) | ast::Child::BlockComment(_) => {}
                _ => unreachable!("untranslated map entry passed preflight"),
            }
        }
        self.save_map_globs(dst);
    }
    pub(super) fn compile_field(&mut self, context: Shared<RefContext>) {
        let map = context.read().scope_map.unwrap();
        let path = context
            .read()
            .key
            .as_ref()
            .unwrap()
            .read()
            .key
            .clone()
            .unwrap();
        self.compile_field_path(map, path, context);
    }
    pub(super) fn compile_field_path(
        &mut self,
        map: NodeId,
        path: Shared<ast::KeyPath>,
        context: Shared<RefContext>,
    ) {
        if self.stopped() {
            return;
        }
        let key = context.read().key.clone().unwrap();
        if key.read().ampersand || key.read().not_ampersand {
            return;
        }
        let result = self.ensure_fields(map, path, context.clone(), true);
        if let Some(error) = result.error {
            self.errors.push(error);
            return;
        }
        for field in result.fields {
            let before = self.arena.primary(field);
            self.apply_field_value(field, context.clone());
            if self.filter_reads != 0
                && self.arena.primary(field) != before
                && !self.glob_ref_context_stack.is_empty()
                && self.arena.is_var(field)
            {
                self.update_filter_variable(field);
            }
        }
    }
    pub(super) fn ignore_lazy_glob(&self, node: NodeId) -> bool {
        let Some(primary) = self
            .arena
            .primary(node)
            .filter(|_| self.lazy_glob_being_applied)
        else {
            return false;
        };
        // A match that only became visible when a spread was expanded would
        // have been evaluated in source order in an inline map.
        if self.replaying_spread_globs
            && let Some(rule) = self.glob_ref_context_stack.first()
        {
            let Node::Scalar(s) = self.arena.node(primary) else {
                unreachable!()
            };
            return !s.order.before(&rule.read().order);
        }
        self.arena
            .last_primary_ref(node)
            .is_some_and(|r| !r.due_to_lazy_glob())
    }
    /// Go nextFieldOrder.
    pub(super) fn next_field_order(&mut self) -> FieldOrder {
        self.field_order += 1;
        FieldOrder::new(self.field_order)
    }
    /// Go assignmentOrder: a lazy glob's assignment occurs at its rule.
    pub(super) fn assignment_order(&mut self) -> FieldOrder {
        let order = self.next_field_order();
        match self.glob_ref_context_stack.first() {
            Some(rule) => order.within(&rule.read().order),
            None => order,
        }
    }
    /// Go setFieldPrimary (d2ir/spread_null.go) and the ordered edge primaries
    /// of compileEdges.
    pub(super) fn set_primary(&mut self, field: NodeId, value: ast::ScalarBox) {
        let order = self.assignment_order();
        let null = value.null.is_some();
        self.set_primary_with_order(field, value, order.clone());
        if null && let Node::Field(f) = self.arena.node_mut(field) {
            self.has_template_null = true;
            // A null inside vars remains a value so it can shadow a variable
            // from an outer scope.
            f.template_null = Some(order);
        }
    }
    pub(super) fn set_primary_with_order(
        &mut self,
        field: NodeId,
        value: ast::ScalarBox,
        order: FieldOrder,
    ) {
        let old_primary = self.arena.primary(field);
        let old_shape = self.known_shape_primary(field);
        let old_order = self.primary_order(field);
        let scalar = self.arena.insert(
            Some(field),
            Node::Scalar(Scalar {
                value,
                order: order.clone(),
                ..Default::default()
            }),
        );
        let new_shape = {
            let Node::Scalar(scalar) = self.arena.node(scalar) else {
                unreachable!()
            };
            self.known_shape_scalar(&scalar.value)
        };
        match self.arena.node_mut(field) {
            Node::Field(f) => f.primary = Some(scalar),
            Node::Edge(e) => e.primary = Some(scalar),
            _ => unreachable!(),
        }
        self.note_warning_field(field);
        if !self.is_shape_option_field(field)
            || old_order.is_some_and(|previous| order.before(&previous))
        {
            return;
        }
        if let (Some(old), Some(new)) = (old_shape, new_shape) {
            if old != new {
                self.reset_shape_options_before(field, &order);
            }
        } else if let Some(prev) = old_primary
            && self.deferred_shape_scalar(prev)
            && self.deferred_shape_scalar(scalar)
        {
            self.shape_changes.push((field, prev, scalar, order));
        }
    }
    fn deferred_shape_scalar(&self, scalar: NodeId) -> bool {
        let Node::Scalar(scalar) = self.arena.node(scalar) else {
            return false;
        };
        scalar.value.null.is_none() && scalar.value.unbox().is_some()
    }
    fn resolve_shape_changes(&mut self) {
        for (field, prev, next, order) in std::mem::take(&mut self.shape_changes) {
            if self.stopped() {
                return;
            }
            let (Some(prev), Some(next)) =
                (self.known_shape_node(prev), self.known_shape_node(next))
            else {
                continue;
            };
            if prev != next {
                self.reset_shape_options_before(field, &order);
            }
        }
    }
    fn known_shape_node(&self, scalar: NodeId) -> Option<String> {
        let Node::Scalar(scalar) = self.arena.node(scalar) else {
            return None;
        };
        self.known_shape_scalar(&scalar.value)
    }
    fn known_shape_primary(&self, field: NodeId) -> Option<String> {
        let primary = self.arena.primary(field)?;
        let Node::Scalar(scalar) = self.arena.node(primary) else {
            return None;
        };
        self.known_shape_scalar(&scalar.value)
    }
    fn known_shape_scalar(&self, value: &ast::ScalarBox) -> Option<String> {
        if value.null.is_some()
            || value.unbox().is_none()
            || super::substitutions::scalar_has_substitution(value)
        {
            return None;
        }
        String::from_utf8(super::graph::canonical_internal_shape(
            &value.scalar_bytes(),
        ))
        .ok()
    }
    /// Go isShapeOptionField: a reserved shape attribute, not icon.shape or a board named shape.
    fn is_shape_option_field(&self, field: NodeId) -> bool {
        let Node::Field(holder) = self.arena.node(field) else {
            return false;
        };
        if super::keyword(&holder.name) != Some("shape") {
            return false;
        }
        let Some(parent_map) = self.arena.parent_map(field) else {
            return false;
        };
        if !self.arena.board_kind(parent_map).is_empty() {
            return true;
        }
        let Some(parent) = self.arena.parent(parent_map) else {
            return false;
        };
        if !matches!(self.arena.node(parent), Node::Field(_))
            || !self.arena.board_kind(field).is_empty()
        {
            return false;
        }
        if let Some(grandparent) = self.arena.parent_field(parent) {
            let Node::Field(grand) = self.arena.node(grandparent) else {
                unreachable!()
            };
            match super::keyword(&grand.name) {
                Some("classes") => {
                    return self
                        .arena
                        .parent_map(grandparent)
                        .is_some_and(|map| !self.arena.board_kind(map).is_empty());
                }
                Some("vars") => {
                    let Node::Field(parent) = self.arena.node(parent) else {
                        unreachable!()
                    };
                    return super::keyword(&parent.name) != Some("vars");
                }
                _ => {}
            }
        }
        let Node::Field(parent) = self.arena.node(parent) else {
            unreachable!()
        };
        super::keyword(&parent.name).is_none()
    }
    /// Go resetShapeOptionsBefore for a primary written after the current shape.
    fn reset_shape_options_before(&mut self, field: NodeId, cutoff: &FieldOrder) {
        let Node::Field(holder) = self.arena.node_mut(field) else {
            return;
        };
        if holder.map_reset.before(cutoff) {
            holder.map_reset = cutoff.clone();
        }
        let Some(composite) = holder.composite else {
            return;
        };
        if self.arena.parent(composite) != Some(field)
            || matches!(self.arena.node(composite), Node::Array(_))
        {
            let Node::Field(holder) = self.arena.node(field) else {
                return;
            };
            if holder.composite_order.before(cutoff) {
                self.arena.set_composite(field, None);
            }
            return;
        }
        let Node::Map(map) = self.arena.node(composite) else {
            return;
        };
        let children = map.fields.clone().unwrap_or_default();
        for child in children {
            if !self.field_retained_after(child, cutoff) {
                self.arena.delete_field_node(composite, child);
            }
        }
        let Node::Map(map) = self.arena.node(composite) else {
            return;
        };
        let edges = map.edges.clone().unwrap_or_default();
        for (index, edge) in edges.into_iter().enumerate().rev() {
            let Node::Edge(holder) = self.arena.node(edge) else {
                continue;
            };
            let keep = holder.references.as_ref().is_some_and(|refs| {
                refs.iter()
                    .any(|reference| cutoff.before(&reference.read().order))
            });
            if !keep {
                self.arena.remove_edge(composite, index);
            }
        }
        let Node::Map(map) = self.arena.node(composite) else {
            return;
        };
        let empty = map.fields.as_ref().is_none_or(|fields| fields.is_empty())
            && map.edges.as_ref().is_none_or(|edges| edges.is_empty());
        if empty {
            let Node::Field(holder) = self.arena.node(field) else {
                return;
            };
            if holder.composite_order.before(cutoff) {
                self.arena.set_composite(field, None);
            }
        }
    }
    fn field_retained_after(&self, field: NodeId, cutoff: &FieldOrder) -> bool {
        let Node::Field(holder) = self.arena.node(field) else {
            return false;
        };
        if cutoff.before(&holder.declaration) || cutoff.before(&holder.composite_order) {
            return true;
        }
        if let Some(primary) = holder.primary
            && let Node::Scalar(scalar) = self.arena.node(primary)
            && cutoff.before(&scalar.order)
        {
            return true;
        }
        holder.references.as_ref().is_some_and(|refs| {
            refs.iter()
                .any(|reference| cutoff.before(&reference.read().order))
        })
    }
    fn apply_field_value(&mut self, field: NodeId, context: Shared<RefContext>) {
        if !self.filter_value_map(field, context.clone()) || self.stopped() {
            return;
        }
        let key = context.read().key.clone().unwrap();
        if self.glob_warnings.is_some() {
            self.record_glob_match(&key);
        }
        let (primary, value) = {
            let key = key.read();
            (key.primary.clone(), key.value.clone())
        };
        let no_edges = key.read().edges.as_ref().is_none_or(|e| e.is_empty());
        let has_primary = primary.unbox().is_some();
        if (primary.null.is_some() || value.null.is_some())
            && (no_edges || key.read().edge_key.is_some())
            && let Some(map) = self.arena.parent_map(field)
            && !self.arena.is_var(map)
        {
            self.record_spread_property_clear(map, field, &key);
            if self.keep_child_after_glob_deletion(field, &context) {
                return;
            }
            if self.arena.parent_edge(map).is_some() {
                self.clear_edge_property(map, field);
            } else {
                self.arena.delete_field_node(map, field);
            }
            return;
        }
        if let Some(suspension) = primary.suspension.as_ref().or(value.suspension.as_ref())
            && no_edges
        {
            if !self.lazy_glob_being_applied {
                let Node::Field(f) = self.arena.node_mut(field) else {
                    unreachable!()
                };
                f.suspended = suspension.read().value
            }
            return;
        }
        if has_primary {
            if self.ignore_lazy_glob(field) {
                return;
            }
            self.set_primary(field, primary)
        }
        if let Some(array) = value.array {
            let id = self
                .arena
                .insert(Some(field), Node::Array(Array::default()));
            self.compile_array(id, array, context.read().scope_ast.clone().unwrap());
            let order = self.assignment_order();
            {
                let Node::Field(f) = self.arena.node_mut(field) else {
                    unreachable!()
                };
                f.composite = Some(id);
                f.composite_order = order.clone();
                f.map_reset = order;
            }
            self.note_warning_field(field);
        } else if let Some(map) = value.map {
            let order = self.assignment_order();
            let Node::Field(f) = self.arena.node_mut(field) else {
                unreachable!()
            };
            f.composite_order = order;
            let mut scope = map.clone();
            if self.arena.map(field).is_none() {
                self.ensure_map(field);
                self.inherit_board(field);
                if self.arena.board_kind(field).is_empty() {
                    scope = context.read().scope_ast.clone().unwrap()
                }
            } else {
                scope = context.read().scope_ast.clone().unwrap()
            }
            let dst = self.arena.map(field).unwrap();
            self.map_ref_context_stack.push(context.clone());
            self.compile_map_with_checks(dst, map, scope, !has_primary);
            self.map_ref_context_stack.pop();
            if matches!(self.arena.board_kind(field), "scenario" | "step") {
                self.overlay_classes(self.arena.map(field).unwrap())
            }
        } else if let Some(import) = value.import {
            self.compile_field_import(field, import, context.read().scope_map.unwrap());
        } else if value.scalar_box().unbox().is_some() {
            if self.ignore_lazy_glob(field) {
                return;
            }
            self.set_primary(field, value.scalar_box());
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            // d2ast.Keyword: an unquoted `link`, in any case.
            if f.name.unquoted_string.is_some()
                && d2_rs_core::ir::go_lowercase(&f.name.scalar_bytes()) == b"link"
            {
                self.compile_link(field, context.read().scope_map.unwrap());
            }
        }
    }
    pub(super) fn compile_array(
        &mut self,
        dst: NodeId,
        array: Shared<ast::Array>,
        scope: Shared<ast::Map>,
    ) {
        if self.stopped() {
            return;
        }
        self.register_array(dst);
        for value in array.read().children() {
            if self.stopped() {
                return;
            }
            if !self.glob_ref_context_stack.is_empty() && !self.reserve_glob_work(Some(&value), 1) {
                return;
            }
            let node = match value {
                ast::Child::Array(array) => {
                    let node = self.arena.insert(Some(dst), Node::Array(Array::default()));
                    self.compile_array(node, array, scope.clone());
                    node
                }
                ast::Child::Map(map) => {
                    let node = self.arena.insert(Some(dst), Node::Map(Map::default()));
                    self.compile_map(node, map, scope.clone());
                    node
                }
                ast::Child::Import(import) => {
                    let Some(node) = self.import_node(import.clone(), dst) else {
                        continue;
                    };
                    self.set_import_ast(node, import.clone());
                    let spread = import.read().spread;
                    match self.arena.node(node).clone() {
                        Node::Field(field) => {
                            if spread {
                                let Some(array) = field
                                    .composite
                                    .filter(|a| matches!(self.arena.node(*a), Node::Array(_)))
                                else {
                                    self.errors.push(super::edge_creation::error(
                                        &ast::Child::Import(import),
                                        "can only spread import array into array",
                                    ));
                                    continue;
                                };
                                if !self.reserve_variable_copy(
                                    &ast::Child::Import(import.clone()),
                                    array,
                                ) {
                                    return;
                                }
                                let Node::Array(array) = self.arena.node(array) else {
                                    unreachable!()
                                };
                                let values = array.values.clone().unwrap_or_default();
                                self.append_compiled_array(dst, &values);
                                continue;
                            }
                            field
                                .composite
                                .or(field.primary)
                                .unwrap_or_else(|| self.arena.nil_scalar())
                        }
                        Node::Map(_) => {
                            if spread {
                                self.errors.push(super::edge_creation::error(
                                    &ast::Child::Import(import),
                                    "can only spread import array into array",
                                ));
                                continue;
                            }
                            node
                        }
                        _ => unreachable!(),
                    }
                }
                ast::Child::Substitution(sub) => self.substitution_array_value(dst, sub),
                ast::Child::Comment(_) | ast::Child::BlockComment(_) => continue,
                value => self.arena.insert(
                    Some(dst),
                    Node::Scalar(Scalar {
                        value: ast::ScalarBox::from_child(Some(value)),
                        ..Default::default()
                    }),
                ),
            };
            if self.stopped() {
                return;
            }
            self.append_compiled_array(dst, &[node]);
        }
    }
    fn remove_suspended_fields(&mut self, map: NodeId) {
        enum Frame {
            Enter(NodeId),
            Fields(NodeId, Vec<NodeId>, Vec<NodeId>),
            Edges(NodeId),
        }
        let mut frames = vec![Frame::Enter(map)];
        while let Some(frame) = frames.pop() {
            match frame {
                Frame::Enter(map) => {
                    let Node::Map(m) = self.arena.node(map) else {
                        unreachable!()
                    };
                    let fields = m.fields.clone().unwrap_or_default();
                    let edges = m.edges.clone().unwrap_or_default();
                    frames.push(Frame::Fields(map, fields.clone(), edges));
                    for field in fields.into_iter().rev() {
                        if let Some(child) = self.arena.map(field) {
                            frames.push(Frame::Enter(child));
                        }
                    }
                }
                Frame::Fields(map, fields, edges) => {
                    for field in fields.into_iter().rev() {
                        let Node::Field(f) = self.arena.node(field) else {
                            unreachable!()
                        };
                        if f.suspended
                            && f.name.unbox().is_some()
                            && !std::str::from_utf8(&f.name.scalar_bytes())
                                .is_ok_and(ast::keywords::is_reserved_keyword)
                        {
                            let bytes = f.name.scalar_bytes();
                            self.arena.delete_field(map, &[bytes.into()]);
                        }
                    }
                    frames.push(Frame::Edges(map));
                    for edge in edges.into_iter().rev() {
                        if let Some(child) = self.arena.map(edge) {
                            frames.push(Frame::Enter(child));
                        }
                    }
                }
                Frame::Edges(map) => {
                    // Go rereads the edge slice after visiting child maps.
                    let Node::Map(m) = self.arena.node(map) else {
                        unreachable!()
                    };
                    let edges = m.edges.clone().unwrap_or_default();
                    for edge in edges.into_iter().rev() {
                        let Node::Edge(e) = self.arena.node(edge) else {
                            unreachable!()
                        };
                        if e.suspended {
                            let id = e.id.as_ref().unwrap().read().clone();
                            self.arena.delete_edge(map, Some(&id));
                        }
                    }
                }
            }
        }
    }
}
impl Compiler {
    pub(super) fn compile_resolved_link(&mut self, node: NodeId) {
        let Node::Field(field) = self.arena.node(node) else {
            return;
        };
        if field.name.unquoted_string.is_none()
            || d2_rs_core::ir::go_lowercase(&field.name.scalar_bytes()) != b"link"
        {
            return;
        }
        let scope = field
            .references
            .as_ref()
            .and_then(|references| references.last())
            .and_then(|reference| reference.read().context.as_ref().cloned())
            .and_then(|context| context.read().scope_map)
            .unwrap_or_else(|| self.arena.root_map(node));
        self.compile_link(node, scope);
    }
    fn compile_link(&mut self, field: NodeId, scope_map: NodeId) {
        let Some(primary) = self.arena.primary(field) else {
            return;
        };
        let (bytes, source) = {
            let Node::Scalar(scalar) = self.arena.node(primary) else {
                return;
            };
            if super::substitutions::scalar_has_substitution(&scalar.value) {
                return;
            }
            (scalar.value.scalar_bytes(), scalar.value.scalar_string())
        };
        let Ok(link) = crate::parse_key(&bytes) else {
            return;
        };
        let mut scope = crate::ir::ida(&self.arena, scope_map).unwrap_or_default();
        let mut link = link.ida().unwrap_or_default();
        if scope.is_empty() || link.is_empty() || !unquoted_part(&link[0]) {
            return;
        }
        let head = part_bytes(&link[0]);
        if head == b"root" {
            // root.html is a file. root and root.layers.html address a board.
            let explicit = link.len() == 1 || link.get(1).is_some_and(board_keyword_part);
            if explicit {
                self.rewrite_board_link(primary, source, &link);
            }
            return;
        }
        if !board_keyword_part(&link[0]) && head != b"_" {
            return;
        }
        for i in (1..scope.len()).rev() {
            if board_keyword_part(&scope[i - 1]) {
                scope.truncate(i + 1);
                break;
            }
            if unquoted_part(&scope[i - 1]) && part_bytes(&scope[i - 1]) == b"root" {
                scope.truncate(i);
                break;
            }
        }
        while !link.is_empty() && unquoted_part(&link[0]) && part_bytes(&link[0]) == b"_" {
            if scope.len() < 2 {
                break;
            }
            scope.truncate(scope.len() - 2);
            link.remove(0);
        }
        if scope.is_empty() {
            scope.push(Some(ast::Child::Unquoted(Shared::new(
                ast::UnquotedString::flat("root"),
            ))));
        }
        scope.extend(link);
        self.rewrite_board_link(primary, source, &scope);
    }
    fn rewrite_board_link(&mut self, primary: NodeId, source: String, path: &[Option<ast::Child>]) {
        let value = format_board_path(path);
        let Node::Scalar(scalar) = self.arena.node_mut(primary) else {
            unreachable!()
        };
        scalar.board_link_source = Some(source);
        scalar.value = ast::ScalarBox::from_child(Some(ast::Child::Unquoted(Shared::new(
            ast::UnquotedString::flat(value),
        ))));
    }
}
fn unquoted_part(part: &Option<ast::Child>) -> bool {
    matches!(part, Some(ast::Child::Unquoted(_)))
}
fn part_bytes(part: &Option<ast::Child>) -> Vec<u8> {
    ast::ScalarBox::from_child(part.clone()).scalar_bytes()
}
fn board_keyword_part(part: &Option<ast::Child>) -> bool {
    if !unquoted_part(part) {
        return false;
    }
    matches!(
        go_lowercase(&part_bytes(part)).as_slice(),
        b"layers" | b"scenarios" | b"steps"
    )
}

/// d2ir formatBoardPath: `root` and leading underscores locate the board
/// scope; the rest is formatted as a declaration key, whose keyword scope
/// keeps board names such as `layers.WIDTH` in their authored case.
pub(super) fn format_board_path(path: &[Option<ast::Child>]) -> Vec<u8> {
    let bytes = |p: &Option<ast::Child>| ast::ScalarBox::from_child(p.clone()).scalar_bytes();
    let mut prefix = Vec::new();
    let mut path = path;
    while path.len() > 1
        && matches!(path[0], Some(ast::Child::Unquoted(_)))
        && (bytes(&path[0]) == b"_" || (prefix.is_empty() && bytes(&path[0]) == b"root"))
    {
        prefix.extend(bytes(&path[0]));
        prefix.push(b'.');
        path = &path[1..];
    }
    let key = ast::Key {
        key: Some(Shared::new(ast::KeyPath::from_strings(
            path.iter().map(bytes),
        ))),
        ..Default::default()
    };
    prefix.extend(crate::format::format(&ast::Child::Key(Shared::new(key))));
    prefix
}
