// SPDX-License-Identifier: MPL-2.0
//! Glob filter variables from v0.10.0 d2ir/glob_filter_variables.go, with
//! the interpolated operand patterns of d2ir/pattern.go and the filter import
//! frames of d2ir/import.go.
use super::{Compiler, edge_creation::error, filters::FilterValue};
use d2_rs_core::{
    ast::{self, Node as _, Shared},
    ir::*,
};

/// Go interpolatedGlobPattern: the literal spans between authored wildcards
/// of a substituted unquoted string.
#[derive(Debug)]
pub(super) struct InterpolatedGlobPattern {
    literals: Vec<Vec<u8>>,
}

impl InterpolatedGlobPattern {
    pub(super) fn matches(&self, value: &[u8]) -> bool {
        let value = go_lowercase(value);
        let prefix = go_lowercase(&self.literals[0]);
        let Some(mut rest) = value.strip_prefix(prefix.as_slice()) else {
            return false;
        };
        for literal in &self.literals[1..self.literals.len() - 1] {
            let literal = go_lowercase(literal);
            let Some(index) = find(rest, &literal) else {
                return false;
            };
            rest = &rest[index + literal.len()..];
        }
        rest.ends_with(&go_lowercase(self.literals.last().unwrap()))
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Go makeInterpolatedGlobPattern: keep slices of the coalesced text between
/// authored wildcards. An inserted or escaped star is part of a literal.
pub(super) fn make_interpolated_glob_pattern(
    text: &[u8],
    boxes: &[ast::InterpolationBox],
) -> Option<InterpolatedGlobPattern> {
    let mut literals = Vec::new();
    let (mut start, mut offset) = (0, 0);
    for b in boxes {
        let Some(string) = &b.string else {
            break;
        };
        let end = offset + string.read().as_bytes().len();
        if b.substitution.is_none() {
            let raw = match &b.raw_string {
                Some(raw) => raw.read().as_bytes().to_vec(),
                None => string.read().as_bytes().to_vec(),
            };
            // An escape consumes one extra backslash in raw. Its operand
            // occupies the same number of UTF-8 bytes in the decoded string.
            let (mut i, mut pos) = (0, offset);
            while i < raw.len() && pos < end {
                if raw[i] == b'\\' && i + 1 < raw.len() {
                    i += 1;
                } else if raw[i] == b'*' {
                    literals.push(text[start..pos].to_vec());
                    start = pos + 1;
                }
                i += 1;
                pos += 1;
            }
        }
        offset = end;
    }
    if literals.is_empty() {
        return None;
    }
    literals.push(text[start..].to_vec());
    Some(InterpolatedGlobPattern { literals })
}

#[derive(Clone)]
pub(super) struct FilterResult {
    value: Option<FilterValue>,
    pending: bool,
    errors: Vec<ast::Error>,
}

/// An import being attached while its filters run (Go filterImport).
pub(super) struct FilterImport {
    site: NodeId,
    source: Shared<ast::Import>,
    errors: Vec<(FilterPath, ast::Error)>,
}

type FilterPath = Vec<Option<ast::StringBox>>;

fn scalar_identity(value: &ast::ScalarBox) -> usize {
    if let Some(s) = &value.unquoted_string {
        &*s.read() as *const _ as usize
    } else if let Some(s) = &value.double_quoted_string {
        &*s.read() as *const _ as usize
    } else if let Some(s) = &value.block_string {
        &*s.read() as *const _ as usize
    } else {
        0
    }
}

/// Go makeFieldIndexKey.
fn field_index_key(name: &ast::StringBox) -> (String, bool) {
    let bytes = name.scalar_bytes();
    let lower = go_lowercase(&bytes);
    let reserved = std::str::from_utf8(&lower).is_ok_and(ast::keywords::is_reserved_keyword);
    (
        fold_string(&bytes),
        reserved && name.unquoted_string.is_some(),
    )
}

fn vars_key() -> [ast::StringBox; 1] {
    [ast::raw_string_box("vars", true)]
}

impl Compiler {
    /// Go globFilter.operand: the selector's lexical scope is shared by all
    /// its candidates.
    pub(super) fn filter_operand(
        &mut self,
        value: &ast::ScalarBox,
        scope: NodeId,
        context: Shared<RefContext>,
        last: Option<ast::Child>,
    ) -> Option<FilterValue> {
        if self.collect_filter_vars {
            self.filter_pending = true;
            return None;
        }
        let key = (scope, scalar_identity(value));
        let result = if let Some(result) = self.filter_operands.get(&key) {
            result.clone()
        } else {
            let operand = self.arena.insert(
                Some(scope),
                Node::Field(Field {
                    references: Some(vec![Shared::new(FieldReference {
                        context: Some(context),
                        string: last,
                        ..Default::default()
                    })]),
                    ..Default::default()
                }),
            );
            let scalar = self.arena.insert(
                Some(operand),
                Node::Scalar(Scalar {
                    value: value.clone(),
                    ..Default::default()
                }),
            );
            let before = self.errors.len();
            let (value, _) = self.filter_value(scalar, true);
            let result = FilterResult {
                value,
                pending: self.filter_pending,
                errors: self.take_filter_import_errors(before),
            };
            self.filter_operands.insert(key, result.clone());
            result
        };
        // One lexical read can affect several candidates, only some of which
        // belong to the selected export.
        for err in &result.errors {
            self.report_filter_import_error(self.filter_candidate, err.clone());
        }
        self.filter_pending = result.pending;
        result.value
    }

    fn take_filter_import_errors(&mut self, before: usize) -> Vec<ast::Error> {
        if self.filter_imports.is_empty() || self.stopped() {
            return Vec::new();
        }
        self.errors.split_off(before)
    }

    fn filter_scalar_value(&self, scalar: NodeId, operand: bool) -> FilterValue {
        let Node::Scalar(s) = self.arena.node(scalar) else {
            unreachable!()
        };
        FilterValue {
            value: s.value.clone(),
            glob: operand
                .then(|| self.glob_patterns.get(&scalar).cloned())
                .flatten(),
        }
    }

    /// Go globFilter.value. Evaluate a copy: the same filter expression can
    /// run in several boards, and a label's ordinary substitution still needs
    /// its original expression.
    pub(super) fn filter_value(
        &mut self,
        scalar: NodeId,
        operand: bool,
    ) -> (Option<FilterValue>, Option<NodeId>) {
        let Node::Scalar(s) = self.arena.node(scalar) else {
            unreachable!()
        };
        let value = s.value.clone();
        if !super::substitutions::scalar_has_substitution(&value) {
            return (Some(self.filter_scalar_value(scalar, operand)), None);
        }
        if self.collect_filter_vars {
            self.filter_pending = true;
            return (None, None);
        }
        self.filter_reads += 1;
        let local = self.arena.parent_map(scalar);
        let mut scopes = self.filter_var_scopes(local, Vec::new());
        if !self.filter_imports.is_empty() {
            scopes = self.imported_filter_scopes(local, scopes);
        }
        let source = value.unbox();
        if !self.reserve_variable(source.as_ref(), super::expansion::scalar_units(&value)) {
            return (None, None);
        }
        let parent = self.arena.parent(scalar);
        let copy = self.arena.copy(scalar, parent);
        if let Some(pattern) = self.glob_patterns.get(&scalar).cloned() {
            self.glob_patterns.insert(copy, pattern);
        }
        let before = self.errors.len();
        self.resolve_scalar_substitutions(scopes.clone(), copy);
        if self.errors.len() != before {
            if !operand {
                for err in self.take_filter_import_errors(before) {
                    self.report_filter_import_error(self.filter_candidate, err);
                }
            }
            self.filter_pending = true;
            return (None, None);
        }
        let Node::Scalar(resolved) = self.arena.node(copy) else {
            unreachable!()
        };
        if let Some(text) = resolved.value.unquoted_string.clone()
            && super::substitutions::scalar_has_substitution(&resolved.value)
        {
            // A whole-value substitution of a map or array supplies no scalar.
            if operand {
                if let Some(source) = &source {
                    self.errors
                        .push(error(source, "glob filters cannot be composites"));
                }
                self.filter_pending = true;
            } else {
                let slots = text.read().value.clone();
                if let Some(slots) = slots
                    && slots.len() == 1
                    && let Some(sub) = slots.get(0).unwrap().read().substitution.clone()
                    && let Some(field) = self.find_variable_field(&scopes, copy, &sub)
                    && let Node::Field(f) = self.arena.node(field)
                    && let Some(composite) = f.composite
                    && matches!(self.arena.node(composite), Node::Array(_))
                {
                    // readVariable already resolved this binding in these scopes.
                    return (None, Some(composite));
                }
            }
            return (None, None);
        }
        (Some(self.filter_scalar_value(copy, operand)), None)
    }

    fn imported_filter_scopes(
        &mut self,
        mut local: Option<NodeId>,
        mut scopes: Vec<NodeId>,
    ) -> Vec<NodeId> {
        let mut location = local.map_or_else(Vec::new, |l| self.import_filter_path(Some(l)));
        for i in (0..self.filter_imports.len()).rev() {
            let (site, source) = {
                let entry = &self.filter_imports[i];
                (entry.site, entry.source.clone())
            };
            let mut selected: FilterPath = source
                .read()
                .ida()
                .unwrap_or_default()
                .into_iter()
                .map(|p| Some(ast::ValueBox::from_child(p).string_box()))
                .collect();
            if !selected.is_empty()
                && let Some(local) = local
            {
                // The enclosing import can still be compiling. When available,
                // use its resolved field names (including quoted reserved names).
                let root = self.filter_root_map(local);
                let path: Vec<_> = selected.iter().flatten().cloned().collect();
                if let Some(f) = self.get_field_indexed_variables(root, &path) {
                    selected = self.import_filter_path(Some(f));
                }
            }
            let parent = self.arena.parent_map(site);
            if location.len() < selected.len()
                || !self.same_filter_path(&selected, &location[..selected.len()])
            {
                // The selected field's own primary reads the outer scope.
                local = parent;
                scopes = self.filter_var_scopes(parent, scopes);
                location = self.import_filter_path(parent);
                continue;
            }
            scopes = self.filter_attachment_scopes(site, parent, scopes);
            if i > 0 {
                let mut next = self.import_filter_path(Some(site));
                next.extend_from_slice(&location[selected.len()..]);
                location = next;
                local = self.arena.map(site).or(parent);
            }
        }
        scopes
    }

    fn filter_attachment_scopes(
        &mut self,
        site: NodeId,
        parent: Option<NodeId>,
        mut scopes: Vec<NodeId>,
    ) -> Vec<NodeId> {
        if let Some(m) = self.arena.map(site) {
            return self.filter_var_scopes(Some(m), scopes);
        }
        // A field import can create its map before declarations later in the
        // caller supply that map's vars. A spread imports directly into its map.
        if let Node::Field(field) = self.arena.node(site)
            && let Some(parent) = parent
        {
            let name = field.name.clone();
            if let Some(source) = self.filter_scope(parent)
                && let Some(target) = self
                    .arena
                    .get_field_indexed(source, std::slice::from_ref(&name))
                    .and_then(|f| self.arena.map(f))
                && let Some(vars) = self
                    .arena
                    .get_field_indexed(target, &vars_key())
                    .and_then(|f| self.arena.map(f))
            {
                scopes.push(vars);
            }
        }
        self.filter_var_scopes(parent, scopes)
    }

    fn filter_var_scopes(&mut self, scope: Option<NodeId>, mut scopes: Vec<NodeId>) -> Vec<NodeId> {
        let mut m = scope;
        while let Some(map) = m {
            if let Some(frozen) = self.filter_scope(map)
                && let Some(vars) = self
                    .arena
                    .get_field_indexed(frozen, &vars_key())
                    .and_then(|f| self.arena.map(f))
            {
                scopes.push(vars);
            }
            // An earlier matched rule can introduce bindings of its own.
            if let Some(vars) = self
                .arena
                .get_field_indexed(map, &vars_key())
                .and_then(|f| self.arena.map(f))
            {
                scopes.push(vars);
            }
            m = self.arena.parent_map(map);
        }
        scopes
    }

    fn filter_scope(&mut self, m: NodeId) -> Option<NodeId> {
        if let Some(cached) = self.filter_scopes.as_ref().and_then(|c| c.get(&m)) {
            return *cached;
        }
        let scope = if self.arena.root(m) {
            self.collect_variable_scopes(m)
        } else if let Some(parent_map) = self.arena.parent_map(m)
            && let Some(parent) = self.filter_scope(parent_map)
        {
            match self
                .arena
                .parent(m)
                .map(|owner| self.arena.node(owner).clone())
            {
                Some(Node::Field(owner)) => self
                    .arena
                    .get_field_indexed(parent, std::slice::from_ref(&owner.name))
                    .and_then(|f| self.arena.map(f)),
                Some(Node::Edge(owner)) => {
                    let id = owner.id.clone().unwrap();
                    let id = id.read().clone();
                    self.arena
                        .get_edges_indexed(parent, &id)
                        .and_then(|edges| edges.first().copied())
                        .and_then(|e| self.arena.map(e))
                }
                _ => None,
            }
        } else {
            None
        };
        self.filter_scopes.get_or_insert_default().insert(m, scope);
        scope
    }

    fn filter_root_map(&self, mut m: NodeId) -> NodeId {
        while !self.arena.root(m) {
            let Some(parent) = self.arena.parent_map(m) else {
                break;
            };
            m = parent;
        }
        m
    }

    /// A conditional rule can assign a variable after a previous predicate
    /// has read it. Refresh the snapshot on the next read so dependent
    /// variables also resolve against the new value.
    pub(super) fn update_filter_variable(&mut self, field: NodeId) {
        let Some(primary) = self.arena.primary(field) else {
            return;
        };
        let Node::Field(f) = self.arena.node(field) else {
            return;
        };
        if f.name.unbox().is_none() {
            return;
        }
        let Some(parent) = self.arena.parent_map(field) else {
            return;
        };
        let root = self.filter_root_map(parent);
        let writes = self.filter_writes.entry(root).or_default();
        match writes.iter_mut().find(|(f, _)| *f == field) {
            Some(write) => write.1 = primary,
            None => writes.push((field, primary)),
        }
        self.filter_scopes = None;
        self.filter_operands.clear();
    }

    fn apply_filter_writes(&mut self, root: NodeId) {
        let writes = self.filter_writes.get(&root).cloned().unwrap_or_default();
        for (field, primary) in writes {
            if self.arena.primary(field) != Some(primary) {
                continue;
            }
            let Some(parent) = self
                .arena
                .parent_map(field)
                .and_then(|m| self.filter_scope(m))
            else {
                continue;
            };
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let name = f.name.clone();
            let live_refs = f.references.clone().unwrap_or_default();
            let Node::Scalar(p) = self.arena.node(primary) else {
                unreachable!()
            };
            let primary_value = p.value.clone();
            let source = primary_value.unbox();
            let Some(frozen) = self
                .arena
                .get_field_indexed(parent, std::slice::from_ref(&name))
            else {
                if let Some(source) = &source
                    && self.reserve_variable_copy(source, field)
                {
                    let copy = self.arena.copy(field, Some(parent));
                    self.require_warning_walk();
                    self.arena.append_field(parent, copy);
                }
                continue;
            };
            // A later explicit declaration must still win. A source reference
            // shared with the live binding means that declaration has executed.
            let Some(position) = self
                .arena
                .last_primary_ref(frozen)
                .and_then(|r| r.ast())
                .map(|ast| ast.range())
            else {
                continue;
            };
            for live in &live_refs {
                if live.read().ast().map(|ast| ast.range()) == Some(position.clone()) {
                    if self.reserve_variable(
                        source.as_ref(),
                        super::expansion::scalar_units(&primary_value),
                    ) {
                        let copy = self.arena.copy(primary, Some(frozen));
                        self.require_warning_walk();
                        let Node::Field(f) = self.arena.node_mut(frozen) else {
                            unreachable!()
                        };
                        f.primary = Some(copy);
                    }
                    break;
                }
            }
        }
    }

    /// Go filterDeclarations: retain only explicit variable declarations and
    /// their containing maps when unrelated shapes cannot contribute bindings.
    /// Imports, spreads and rules writing vars use the full compiler semantics.
    fn filter_declarations(
        &mut self,
        m: &Shared<ast::Map>,
        board_group: bool,
    ) -> Option<Shared<ast::Map>> {
        let mut selected = Vec::new();
        let entries: Vec<ast::MapNodeBox> = m
            .read()
            .nodes
            .iter()
            .flat_map(ast::SharedSlice::iter)
            .map(|slot| slot.read().clone())
            .collect();
        for entry in entries {
            if self.stopped() || entry.import.is_some() || entry.substitution.is_some() {
                return None;
            }
            let Some(key) = entry.map_key.clone() else {
                continue;
            };
            let k = key.read().clone();
            let (mut vars, mut board, mut group) = (false, false, false);
            if let Some(path) = &k.key {
                let parts: Vec<_> = path
                    .read()
                    .path
                    .iter()
                    .flat_map(ast::SharedSlice::iter)
                    .map(|s| s.read().clone().unwrap())
                    .collect();
                for (i, part) in parts.iter().enumerate() {
                    let keyword = super::keyword(&part.read());
                    if matches!(keyword, Some("layers" | "scenarios" | "steps")) {
                        board = true;
                        group = i == parts.len() - 1;
                    }
                    vars = vars || keyword == Some("vars");
                }
            }
            if k.value.import.is_some() && !vars {
                return None;
            }
            if let Some(path) = &k.edge_key {
                for part in path.read().path.iter().flat_map(ast::SharedSlice::iter) {
                    let part = part.read().clone().unwrap();
                    if super::keyword(&part.read()) == Some("vars") {
                        return None;
                    }
                }
            }
            let children = match &k.value.map {
                Some(map) => Some(self.filter_declarations(map, group)?),
                None => None,
            };
            let has_children = children.as_ref().is_some_and(|c| {
                c.read()
                    .nodes
                    .as_ref()
                    .is_some_and(|nodes| !nodes.is_empty())
            });
            if vars {
                if k.has_glob() || has_children {
                    return None;
                }
                selected.push(entry);
            } else if board
                || board_group
                || has_children
                || k.value.null.is_some()
                || k.value.suspension.is_some()
                || k.value.array.is_some()
            {
                if k.has_glob() || k.edges.as_ref().is_some_and(|e| !e.is_empty()) {
                    return None;
                }
                let mut copy = k.clone();
                copy.value.map = children;
                if let Some(array) = &k.value.array {
                    copy.value.array = Some(Shared::new(ast::Array {
                        range: array.read().range.clone(),
                        ..Default::default()
                    }));
                }
                selected.push(ast::MapNodeBox {
                    map_key: Some(Shared::new(copy)),
                    ..Default::default()
                });
            }
        }
        Some(Shared::new(ast::Map {
            range: m.read().range.clone(),
            nodes: Some(selected.into()),
        }))
    }

    /// Go collectVariableScopes. Filter effects must occur at their
    /// declaration, but variable bindings can be declared, imported, or
    /// overridden later. Materialize those lexical scopes on demand using the
    /// ordinary compiler; both walks share work limits and parsed files.
    fn collect_variable_scopes(&mut self, root: NodeId) -> Option<NodeId> {
        let source = self.arena.last_ref(root)?.context()?.read().scope.clone()?;
        let selected = self
            .filter_declarations(&source, false)
            .unwrap_or_else(|| source.clone());
        if !self.reserve_variable_ast_copy(
            &ast::Child::Map(source.clone()),
            ast::Child::Map(selected.clone()),
        ) {
            return None;
        }
        let ast = match clone_ast_with_context(&ast::Child::Map(selected), &mut || {
            self.context.as_mut().and_then(|check| check())
        }) {
            Ok(ast::Child::Map(map)) => map,
            Err(err) => {
                self.context_error = Some(err);
                self.halted = true;
                return None;
            }
            _ => unreachable!(),
        };
        let source_path = source.read().range.path.clone();
        let mut stack = self.import_state.stack.clone();
        if let Some(i) = stack.iter().position(|path| *path == source_path) {
            stack.truncate(i + 1);
        }
        let mut collector = Compiler {
            variable_expansion: self.variable_expansion.clone(),
            collect_filter_vars: true,
            ..Default::default()
        };
        collector.import_state.stack = stack;
        collector.import_state.utf16_positions = self.import_state.utf16_positions;
        self.lend_compilation(&mut collector);
        let values = collector.arena.new_root();
        {
            let parent = collector.arena.parent(values).unwrap();
            let Node::Field(f) = collector.arena.node(parent) else {
                unreachable!()
            };
            let context = f.references.as_ref().unwrap()[0]
                .read()
                .context
                .clone()
                .unwrap();
            let mut context = context.write();
            context.scope = Some(ast.clone());
            context.scope_ast = Some(ast.clone());
        }
        let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            collector.compile_map(values, ast.clone(), ast.clone());
            collector.stopped()
        }));
        self.lend_compilation(&mut collector);
        let stopped = match compiled {
            Ok(stopped) => stopped,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        if self.filter_writes.get(&root).is_some_and(|w| !w.is_empty()) && !stopped {
            self.filter_scopes
                .get_or_insert_default()
                .insert(root, Some(values));
            self.apply_filter_writes(root);
        }
        self.lend_compilation(&mut collector);
        let finished = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            collector.compile_substitutions(values, Vec::new());
            collector.stopped()
        }));
        self.lend_compilation(&mut collector);
        let stopped = match finished {
            Ok(stopped) => stopped,
            Err(payload) => std::panic::resume_unwind(payload),
        };
        if stopped {
            self.halted = true;
            if collector.context_error.is_some() {
                self.context_error = collector.context_error.take();
            }
            if collector.variable_expansion_error.is_some() {
                self.variable_expansion_error = collector.variable_expansion_error.take();
            }
            if collector.parser_fault.is_some() {
                self.parser_fault = collector.parser_fault.take();
            }
            if let Some(last) = collector.errors.pop() {
                self.errors.push(last);
            }
            return None;
        }
        Some(values)
    }

    /// Exchange the state a Go collector compiler shares with its parent by
    /// pointer: the IR arena, the work budgets, parsed files, the filesystem
    /// and the context. Called in pairs around each collector phase.
    fn lend_compilation(&mut self, collector: &mut Compiler) {
        std::mem::swap(&mut self.arena, &mut collector.arena);
        std::mem::swap(&mut self.context, &mut collector.context);
        std::mem::swap(&mut self.glob_expansion, &mut collector.glob_expansion);
        // Edge expansion budgets are shared; the seen-pair set is per compiler.
        std::mem::swap(&mut self.edge_expansion, &mut collector.edge_expansion);
        std::mem::swap(
            &mut self.edge_expansion.pairs,
            &mut collector.edge_expansion.pairs,
        );
        std::mem::swap(&mut self.import_opener, &mut collector.import_opener);
        std::mem::swap(
            &mut self.import_state.parsed,
            &mut collector.import_state.parsed,
        );
        std::mem::swap(
            &mut self.import_state.path_resolver,
            &mut collector.import_state.path_resolver,
        );
        std::mem::swap(&mut self.glob_patterns, &mut collector.glob_patterns);
    }

    // Go _import: filters inside an attached import report their errors to
    // the import frame, which keeps those that can affect the selected export.
    pub(super) fn push_filter_import(
        &mut self,
        site: NodeId,
        source: Shared<ast::Import>,
    ) -> usize {
        self.filter_imports.push(FilterImport {
            site,
            source,
            errors: Vec::new(),
        });
        self.filter_imports.len() - 1
    }

    pub(super) fn pop_filter_import(&mut self, i: usize, importer: NodeId, node: Option<NodeId>) {
        let errors = std::mem::take(&mut self.filter_imports[i].errors);
        self.filter_imports.truncate(i);
        let Some(node) = node else {
            return;
        };
        if errors.is_empty() {
            return;
        }
        let selected = self.import_filter_path(Some(node));
        let destination = self.import_filter_path(Some(importer));
        let mut reported = Vec::new();
        for (path, err) in errors {
            // An error on a selected field or one of its ancestors/descendants
            // can affect the result. A sibling export's filters cannot.
            let n = selected.len().min(path.len());
            if !self.same_filter_path(&selected[..n], &path[..n]) {
                continue;
            }
            if i > 0 {
                // Keep the candidate's path below the attachment. An importing
                // file may select a narrower export from this module in turn.
                let mut moved = destination.clone();
                moved.extend_from_slice(&path[n..]);
                self.filter_imports[i - 1].errors.push((moved, err));
            } else if !reported.contains(&err) {
                self.errors.push(err.clone());
                reported.push(err);
            }
        }
    }

    fn report_filter_import_error(&mut self, site: Option<NodeId>, err: ast::Error) {
        if self.filter_imports.is_empty() {
            self.errors.push(err);
            return;
        }
        let path = self.import_filter_path(site);
        self.filter_imports
            .last_mut()
            .unwrap()
            .errors
            .push((path, err));
    }

    /// Go importFilterPath: the effective field names, so a path survives an
    /// import overlay or copy. An edge cannot be selected by name.
    fn import_filter_path(&self, mut node: Option<NodeId>) -> FilterPath {
        let mut path = Vec::new();
        while let Some(n) = node {
            match self.arena.node(n) {
                Node::Field(f) => {
                    if !self.arena.root(n) {
                        path.push(Some(f.name.clone()));
                    }
                }
                Node::Edge(_) => path.push(None),
                _ => {}
            }
            node = self.arena.parent(n);
        }
        path.reverse();
        path
    }

    fn same_filter_path(&self, a: &[Option<ast::StringBox>], b: &[Option<ast::StringBox>]) -> bool {
        a.len() == b.len()
            && a.iter().zip(b).all(|(x, y)| match (x, y) {
                (None, None) => true,
                (Some(x), Some(y)) => field_index_key(x) == field_index_key(y),
                _ => false,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::super::compile::compile_ir;
    use d2_rs_core::{
        ast::{self, Shared},
        ir::*,
    };

    fn compile(source: &str) -> (super::Compiler, NodeId) {
        let parsed = crate::parse("main.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none());
        compile_ir(Shared::new(parsed.map)).unwrap()
    }

    fn fill(compiler: &mut super::Compiler, root: NodeId, id: &str) -> Option<Vec<u8>> {
        let path: Vec<_> = id
            .split('.')
            .chain(["style", "fill"])
            .map(|p| ast::raw_string_box(p, true))
            .collect();
        let field = compiler.arena.get_field_indexed(root, &path)?;
        let primary = compiler.arena.primary(field)?;
        let Node::Scalar(s) = compiler.arena.node(primary) else {
            unreachable!()
        };
        Some(s.value.scalar_bytes())
    }

    #[test]
    fn filter_operands_read_variables_declared_later() {
        // v0.10.0 TestGlobFilterReadsResolvedScalars: a rule's operand and
        // its candidates' labels resolve against the completed scopes.
        let (mut c, root) = compile(
            "vars: {s: circle}\na: {shape: circle}\nb\n*: {&shape: ${s}; style.fill: red}\n\
             **: {&label: ${state}; style.fill: blue}\nlater: ${state}\nvars.state: healthy\n",
        );
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert_eq!(fill(&mut c, root, "a").as_deref(), Some(&b"red"[..]));
        assert_eq!(fill(&mut c, root, "b"), None);
        assert_eq!(fill(&mut c, root, "later").as_deref(), Some(&b"blue"[..]));
    }

    #[test]
    fn unresolved_candidate_label_is_reported_by_the_filter_and_the_compile() {
        let (c, _) = compile("node: ${state}\n*: {&label: ready; style.fill: green}\n");
        let messages: Vec<_> = c.errors.iter().map(ToString::to_string).collect();
        assert_eq!(
            messages,
            [r#"main.d2:1:1: could not resolve variable "state""#; 2]
        );
    }

    #[test]
    fn interpolated_operands_keep_their_authored_wildcards() {
        // v0.10.0 TestGlobClassArrayMatches.
        let (mut c, root) = compile(
            "vars: {role: worker; roles: [${role}; urgent]; prefix: work}\n\
             box: {\n  a.class: worker\n  b.class: [...${roles}]\n  c.class: [urgent]\n  \
             *: {&class: ${prefix}*; style.fill: green}\n}\n",
        );
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        assert_eq!(fill(&mut c, root, "box.a").as_deref(), Some(&b"green"[..]));
        assert_eq!(fill(&mut c, root, "box.b").as_deref(), Some(&b"green"[..]));
        assert_eq!(fill(&mut c, root, "box.c"), None);
    }
}
