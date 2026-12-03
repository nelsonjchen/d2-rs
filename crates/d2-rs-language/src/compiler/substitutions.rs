fn markdown_reference_end(s: &[u8], start: usize) -> (usize, usize) {
    let mut quote = 0u8;
    let mut segment_start = true;
    let mut i = start;
    while i < s.len() {
        let c = s[i];
        if c == b'\n' {
            return (0, i + 1);
        }
        if c == b'\\' && quote != b'\'' {
            i += 2;
            segment_start = false;
            continue;
        }
        if quote != 0 {
            if c == quote {
                if quote == b'\'' && i + 1 < s.len() && s[i + 1] == b'\'' {
                    i += 1;
                } else {
                    quote = 0;
                }
            }
            i += 1;
            continue;
        }
        match c {
            b'}' => return (i + 1, i + 1),
            b'{' => {
                if i > start && s[i - 1] == b'$' {
                    return (0, i - 1);
                }
                return (0, i + 1);
            }
            b'.' => segment_start = true,
            b'"' | b'\'' => {
                if segment_start {
                    quote = c;
                }
                segment_start = false;
            }
            _ => {
                if segment_start {
                    let (ch, size) = decode_markdown_rune(&s[i..]);
                    segment_start = ch.is_whitespace();
                    i += size.max(1) - 1;
                }
            }
        }
        i += 1;
    }
    (0, s.len())
}
fn decode_markdown_rune(bytes: &[u8]) -> (char, usize) {
    let width = bytes.len().min(4);
    for n in (1..=width).rev() {
        if let Ok(text) = std::str::from_utf8(&bytes[..n])
            && let Some(ch) = text.chars().next()
            && ch.len_utf8() == n
        {
            return (ch, n);
        }
    }
    ('\u{FFFD}', 1)
}
// SPDX-License-Identifier: MPL-2.0
// Scope lookup and IR substitution from pinned d2ir/compile.go.
use super::{
    Compiler, edge_creation::error, substitution_maps::SpreadSite, tween::tween_scope_count,
};
use d2_rs_core::{
    ast::{self, Shared},
    ir::*,
};
use d2_rs_text::markdown::substitute::{
    SubstitutionError, resolve_substitutions_bounded_with_context,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
};

#[derive(Clone)]
struct VariableScopes {
    maps: Rc<[NodeId]>,
    start: usize,
}

impl VariableScopes {
    fn new(maps: Vec<NodeId>) -> Self {
        Self {
            maps: maps.into(),
            start: 0,
        }
    }

    fn maps(&self) -> &[NodeId] {
        &self.maps[self.start..]
    }

    fn suffix(&self, index: usize) -> Self {
        Self {
            maps: self.maps.clone(),
            start: self.start + index,
        }
    }

    fn prepend(&mut self, map: NodeId) {
        let mut maps = Vec::with_capacity(self.maps().len() + 1);
        maps.push(map);
        maps.extend_from_slice(self.maps());
        *self = Self::new(maps);
    }
}

enum ScalarResolution {
    Resolving,
    Resolved,
    Failed,
}

#[derive(Default)]
struct SubstitutionState {
    visited: HashSet<NodeId>,
    scalars: HashMap<NodeId, ScalarResolution>,
    maps_without_spreads: HashMap<NodeId, u64>,
}

struct SubstitutionFrame {
    node: NodeId,
    primary: NodeId,
    value: ast::ScalarBox,
    vars: VariableScopes,
    slots: Option<ast::SharedSlice<ast::InterpolationBox>>,
    next: usize,
    errors_before: usize,
    subbed: bool,
    // Go `missing`: an imported module leaves unresolved references for its
    // importer and keeps the boxes it did bind.
    missing: bool,
}

enum VariableRead {
    Pending {
        field: NodeId,
        scope: usize,
        source: ast::Child,
    },
    Composite {
        node: NodeId,
        scope: usize,
        source: ast::Child,
    },
    Failed,
}

enum Frame {
    Enter(NodeId, VariableScopes, Option<ast::Child>),
    Fields(NodeId, VariableScopes, usize),
    FieldComposite(NodeId, VariableScopes, usize, NodeId, Option<ast::Child>),
    Config(NodeId),
    Edges(std::vec::IntoIter<NodeId>, VariableScopes),
    EdgeMap(
        std::vec::IntoIter<NodeId>,
        VariableScopes,
        NodeId,
        Option<ast::Child>,
    ),
    Array(NodeId, VariableScopes, Option<ast::Child>),
    ArrayValues(NodeId, VariableScopes, usize, Option<ast::Child>),
    ArrayNext(NodeId, VariableScopes, usize, usize, Option<ast::Child>),
    Resolve(SubstitutionFrame),
}

pub(super) fn scalar_has_substitution(value: &ast::ScalarBox) -> bool {
    fn has_slot(slots: &Option<ast::SharedSlice<ast::InterpolationBox>>) -> bool {
        slots
            .iter()
            .flat_map(ast::SharedSlice::iter)
            .any(|slot| slot.read().substitution.is_some())
    }

    if let Some(value) = &value.unquoted_string {
        has_slot(&value.read().value)
    } else if let Some(value) = &value.double_quoted_string {
        has_slot(&value.read().value)
    } else {
        value
            .block_string
            .as_ref()
            .is_some_and(|block| block.read().value.as_bytes().windows(2).any(|v| v == b"${"))
    }
}

// The ASCII letters in "vars" have no non-ASCII Go lowercase equivalents.
fn is_vars_keyword(name: &ast::StringBox) -> bool {
    name.unquoted_string.is_some()
        && name.with_scalar_bytes(|bytes| bytes.eq_ignore_ascii_case(b"vars"))
}

fn substitution_value(substitution: Shared<ast::Substitution>) -> ast::ScalarBox {
    ast::ScalarBox {
        unquoted_string: Some(Shared::new(ast::UnquotedString {
            value: Some(
                vec![ast::InterpolationBox {
                    substitution: Some(substitution),
                    ..Default::default()
                }]
                .into(),
            ),
            ..Default::default()
        })),
        ..Default::default()
    }
}
impl Compiler {
    // d2ir.collectVariables: reserve every prepared ${name} before allocating
    // joined names, and share visitation accounting across nested namespaces.
    fn collect_markdown_variables(
        &mut self,
        map: NodeId,
        prefix: &str,
        variables: &mut BTreeMap<String, String>,
        seen: &mut HashSet<NodeId>,
        source: Option<&ast::Child>,
    ) {
        if !self.visit_substitution_node(map, source, seen) {
            return;
        }
        for field in self.substitution_fields(map) {
            if !self.visit_substitution_node(field, source, seen) {
                return;
            }
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            // d2ir collectVariables: a field with neither a primary nor a map
            // contributes no name. The first spelling wins; nested maps keep
            // the primary and still walk children (`key}tail.child`).
            if f.name.unbox().is_none() || (f.primary.is_none() && self.arena.map(field).is_none())
            {
                continue;
            }
            let name = f.name.scalar_string();
            let primary = f.primary;
            let child = self.arena.map(field);
            if !self.reserve_variable(source, (prefix.len() + name.len() + 3) as u64) {
                return;
            }
            let path = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}{name}")
            };
            if let Some(primary) = primary
                && let Node::Scalar(s) = self.arena.node(primary)
            {
                variables
                    .entry(path.clone())
                    .or_insert_with(|| s.value.scalar_string());
            }
            if let Some(child) = child {
                let nested = format!("{path}.");
                self.collect_markdown_variables(child, &nested, variables, seen, source);
                if self.stopped() {
                    return;
                }
            }
        }
    }
    pub(super) fn substitution_placeholder(
        &mut self,
        dst: NodeId,
        substitution: Shared<ast::Substitution>,
        source: Shared<ast::Map>,
        scope: Shared<ast::Map>,
    ) {
        self.spread_deletions.get_or_insert_default();
        let source_node = ast::Child::Substitution(substitution.clone());
        if !self.glob_ref_context_stack.is_empty()
            && (!self.reserve_glob_generated_field_work(dst, Some(&source_node))
                || !self.reserve_glob_field(Some(&source_node)))
        {
            return;
        }
        let field = self.arena.insert(
            Some(dst),
            Node::Field(Field {
                references: Some(vec![Shared::new(FieldReference {
                    context: Some(Shared::new(RefContext {
                        scope: Some(source),
                        scope_map: Some(dst),
                        scope_ast: Some(scope),
                        ..Default::default()
                    })),
                    ..Default::default()
                })]),
                ..Default::default()
            }),
        );
        // The Go placeholder primary has no parent; array placeholders do.
        let primary = self.arena.insert(
            None,
            Node::Scalar(Scalar {
                value: substitution_value(substitution),
                ..Default::default()
            }),
        );
        let order = self.assignment_order();
        let Node::Scalar(s) = self.arena.node_mut(primary) else {
            unreachable!()
        };
        s.order = order.clone();
        let Node::Field(f) = self.arena.node_mut(field) else {
            unreachable!()
        };
        f.primary = Some(primary);
        f.references.as_ref().unwrap()[0].write().order = order.clone();
        f.declaration = order;
        self.arena.append_field(dst, field);
    }
    pub(super) fn substitution_array_value(
        &mut self,
        dst: NodeId,
        substitution: Shared<ast::Substitution>,
    ) -> NodeId {
        self.arena.insert(
            Some(dst),
            Node::Scalar(Scalar {
                value: substitution_value(substitution),
                ..Default::default()
            }),
        )
    }
    // Go removeFieldsWithoutReferences: createEdge makes an edge's common
    // prefix without references, for the edge's keys to add theirs. Remove
    // the empty ones it left behind; every later pass reads references.
    fn remove_fields_without_references(&mut self, map: NodeId) {
        let mut i = 0;
        loop {
            let Node::Map(m) = self.arena.node(map) else {
                unreachable!()
            };
            let Some(&field) = m.fields.as_ref().and_then(|fields| fields.get(i)) else {
                return;
            };
            let child = self.arena.map(field);
            if let Some(child) = child {
                self.remove_fields_without_references(child);
            }
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let keep = f.references.as_ref().is_some_and(|r| !r.is_empty())
                || f.primary.is_some()
                || (f.composite.is_some()
                    && child.is_none_or(|child| {
                        let Node::Map(m) = self.arena.node(child) else {
                            unreachable!()
                        };
                        m.fields.as_ref().is_some_and(|f| !f.is_empty())
                            || m.edges.as_ref().is_some_and(|e| !e.is_empty())
                    }));
            if keep {
                i += 1;
            } else {
                self.arena.remove_field(map, i);
            }
        }
    }
    pub(super) fn compile_substitutions(&mut self, map: NodeId, vars: Vec<NodeId>) {
        if self.unreferenced_fields {
            self.remove_fields_without_references(map);
        }
        let outer_nulls = std::mem::take(&mut self.spread_nulls);
        let outer_checks = std::mem::take(&mut self.array_access);
        let outer_fields = std::mem::take(&mut self.field_array_access);
        let mut state = SubstitutionState::default();
        self.run_substitution_frames(
            vec![Frame::Enter(map, VariableScopes::new(vars), None)],
            &mut state,
        );
        self.finish_spread_nulls();
        for check in std::mem::take(&mut self.array_access) {
            let check = check.borrow();
            if !check.reopened
                && let Some(string) = check.reference.read().string.clone()
            {
                self.errors.push(error(&string, "cannot index into array"));
            }
        }
        self.spread_nulls = outer_nulls;
        self.array_access = outer_checks;
        self.field_array_access = outer_fields;
    }

    /// Go resolveSubstitutions(varsStack, node) on one scalar holder, with
    /// fresh scalar resolutions and substitution visits (glob filter reads).
    pub(super) fn resolve_scalar_substitutions(&mut self, vars: Vec<NodeId>, node: NodeId) {
        if self.stopped() {
            return;
        }
        let mut state = SubstitutionState::default();
        if let Some(frame) =
            self.start_substitution(node, VariableScopes::new(vars), &mut state.scalars)
        {
            self.run_substitution_frames(vec![Frame::Resolve(frame)], &mut state);
        }
    }

    /// Go resolveVariable: find a binding without resolving it.
    pub(super) fn find_variable_field(
        &mut self,
        vars: &[NodeId],
        node: NodeId,
        sub: &Shared<ast::Substitution>,
    ) -> Option<NodeId> {
        for fallback in [false, true] {
            for (scope, &map) in vars.iter().enumerate() {
                if let Ok(Some(field)) =
                    self.lookup_substitution(map, node, sub, scope, None, fallback)
                {
                    return Some(field);
                }
            }
        }
        None
    }

    // Both scalar reads and map walks can suspend for forward declarations.
    // Keep their continuations on the same stack so neither needs recursion.
    fn run_substitution_frames(&mut self, mut frames: Vec<Frame>, state: &mut SubstitutionState) {
        while let Some(frame) = frames.pop() {
            match frame {
                Frame::Enter(map, mut vars, source) => {
                    if !self.visit_substitution_node(map, source.as_ref(), &mut state.visited) {
                        continue;
                    }
                    let Node::Map(m) = self.arena.node(map) else {
                        unreachable!()
                    };
                    for &field in m.fields.iter().flatten() {
                        let Node::Field(f) = self.arena.node(field) else {
                            unreachable!()
                        };
                        if is_vars_keyword(&f.name)
                            && let Some(map) = self.arena.map(field)
                        {
                            vars.prepend(map);
                        }
                    }
                    frames.push(Frame::Fields(map, vars, 0));
                }
                Frame::Fields(map, vars, i) => {
                    let Node::Map(m) = self.arena.node(map) else {
                        unreachable!()
                    };
                    // A completed spread can replace the field at the current index.
                    let Some(&field) = m.fields.as_ref().and_then(|fields| fields.get(i)) else {
                        frames.push(Frame::Edges(
                            m.edges.clone().unwrap_or_default().into_iter(),
                            vars,
                        ));
                        continue;
                    };
                    let source = self.arena.last_ref(field).and_then(|r| r.ast());
                    if !self.visit_substitution_node(field, source.as_ref(), &mut state.visited) {
                        continue;
                    }
                    let primary = self.arena.primary(field);
                    if let Some(primary) = primary
                        && !self.visit_substitution_node(
                            primary,
                            source.as_ref(),
                            &mut state.visited,
                        )
                    {
                        continue;
                    }
                    let resolve = primary.and_then(|_| {
                        self.start_substitution(field, vars.clone(), &mut state.scalars)
                    });
                    frames.push(Frame::FieldComposite(map, vars, i, field, source));
                    if let Some(resolve) = resolve {
                        frames.push(Frame::Resolve(resolve));
                    }
                }
                Frame::FieldComposite(map, vars, i, field, source) => {
                    let Node::Field(f) = self.arena.node(field) else {
                        unreachable!()
                    };
                    let composite = f.composite;
                    let is_vars = is_vars_keyword(&f.name);
                    // Revisit this position when a spread has replaced the placeholder.
                    let next = i + usize::from(
                        f.name.unbox().is_some() || self.field_position(map, field).is_some(),
                    );
                    frames.push(Frame::Fields(map, vars.clone(), next));
                    if let Some(composite) = composite {
                        // Whole-value aliases share the declaration's composite,
                        // even when the traversal reaches the alias first.
                        let vars = if self.arena.parent(composite) == Some(field) {
                            vars
                        } else {
                            self.composite_scopes(composite, vars)
                        };
                        if matches!(self.arena.node(composite), Node::Array(_)) {
                            frames.push(Frame::Array(composite, vars, source));
                        } else if let Some(child) = self.arena.map(field) {
                            if is_vars {
                                frames.push(Frame::Config(child));
                            }
                            frames.push(Frame::Enter(child, vars, source));
                        }
                    }
                }
                Frame::Config(map) => {
                    let config = self
                        .arena
                        .get_field_indexed(map, &[ast::raw_string_box("d2-config", true)]);
                    self.validate_configs(config);
                }
                Frame::Edges(mut edges, vars) => {
                    let Some(edge) = edges.next() else {
                        continue;
                    };
                    let source = self.arena.last_ref(edge).and_then(|r| r.ast());
                    if !self.visit_substitution_node(edge, source.as_ref(), &mut state.visited) {
                        continue;
                    }
                    let primary = self.arena.primary(edge);
                    if let Some(primary) = primary
                        && !self.visit_substitution_node(
                            primary,
                            source.as_ref(),
                            &mut state.visited,
                        )
                    {
                        continue;
                    }
                    let resolve = primary.and_then(|_| {
                        self.start_substitution(edge, vars.clone(), &mut state.scalars)
                    });
                    frames.push(Frame::EdgeMap(edges, vars, edge, source));
                    if let Some(resolve) = resolve {
                        frames.push(Frame::Resolve(resolve));
                    }
                }
                Frame::EdgeMap(edges, vars, edge, source) => {
                    frames.push(Frame::Edges(edges, vars.clone()));
                    if let Some(child) = self.arena.map(edge) {
                        frames.push(Frame::Enter(child, vars, source));
                    }
                }
                Frame::Array(array, vars, source) => {
                    if self.visit_substitution_node(array, source.as_ref(), &mut state.visited) {
                        frames.push(Frame::ArrayValues(array, vars, 0, source));
                    }
                }
                Frame::ArrayValues(array, vars, i, source) => {
                    let Node::Array(a) = self.arena.node(array) else {
                        unreachable!()
                    };
                    let values = a.values.as_deref().unwrap_or_default();
                    let Some(&value) = values.get(i) else {
                        continue;
                    };
                    let before = values.len();
                    if !self.visit_substitution_node(value, source.as_ref(), &mut state.visited) {
                        continue;
                    }
                    let resolve = if matches!(self.arena.node(value), Node::Scalar(_)) {
                        self.start_substitution(value, vars.clone(), &mut state.scalars)
                    } else {
                        None
                    };
                    if let Some(resolve) = resolve {
                        frames.push(Frame::ArrayNext(array, vars, i, before, source));
                        frames.push(Frame::Resolve(resolve));
                    } else {
                        frames.push(Frame::ArrayValues(array, vars, i + 1, source));
                    }
                }
                Frame::ArrayNext(array, vars, i, before, source) => {
                    // The replacement's members were already walked in
                    // the source array. Resume at the first original tail value.
                    let Node::Array(a) = self.arena.node(array) else {
                        unreachable!()
                    };
                    let after = a.values.as_ref().map_or(0, Vec::len);
                    let next = i + 1 + after - before;
                    frames.push(Frame::ArrayValues(array, vars, next, source));
                }
                Frame::Resolve(mut frame) => {
                    let result = self.continue_substitution(&mut frame, state);
                    let resolution = match result {
                        Ok(()) if frame.errors_before == self.errors.len() => {
                            if !frame.missing {
                                self.compile_resolved_link(frame.node);
                            }
                            ScalarResolution::Resolved
                        }
                        Err(VariableRead::Pending {
                            field,
                            scope,
                            source,
                        }) if self.reserve_variable(Some(&source), 1) => {
                            let vars = self.declaration_scopes(field, frame.vars.suffix(scope));
                            let dependency = self
                                .start_substitution(field, vars, &mut state.scalars)
                                .unwrap();
                            frames.push(Frame::Resolve(frame));
                            frames.push(Frame::Resolve(dependency));
                            continue;
                        }
                        Err(VariableRead::Composite {
                            node,
                            scope,
                            source,
                        }) => {
                            let vars = self.composite_scopes(node, frame.vars.suffix(scope));
                            let walk = if matches!(self.arena.node(node), Node::Array(_)) {
                                Frame::Array(node, vars, Some(source))
                            } else {
                                Frame::Enter(node, vars, Some(source))
                            };
                            frames.push(Frame::Resolve(frame));
                            frames.push(walk);
                            continue;
                        }
                        _ => ScalarResolution::Failed,
                    };
                    state.scalars.insert(frame.primary, resolution);
                }
            }
        }
    }

    fn composite_scopes(&mut self, composite: NodeId, vars: VariableScopes) -> VariableScopes {
        match self.arena.parent(composite) {
            Some(owner) if matches!(self.arena.node(owner), Node::Field(_)) => {
                self.declaration_scopes(owner, vars)
            }
            _ => vars,
        }
    }

    fn substitution_fields(&self, map: NodeId) -> Vec<NodeId> {
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        m.fields.clone().unwrap_or_default()
    }
    fn substitution_error(&mut self, node: NodeId, message: impl Into<String>) {
        let ast = self.arena.last_ref(node).unwrap().ast().unwrap();
        self.errors.push(error(&ast, message));
    }
    fn lookup_substitution(
        &mut self,
        mut vars: NodeId,
        node: NodeId,
        sub: &Shared<ast::Substitution>,
        scope: usize,
        mut resolving: Option<&mut SubstitutionState>,
        fallback: bool,
    ) -> Result<Option<NodeId>, VariableRead> {
        let substitution = sub.read();
        let Some(path) = &substitution.path else {
            return Ok(None);
        };
        for (i, part) in path.iter().enumerate() {
            let part = part.read();
            let name = part.as_ref().unwrap().read();
            let Some(field) = self
                .arena
                .get_field_indexed(vars, std::slice::from_ref(&*name))
                .or_else(|| {
                    fallback
                        .then(|| flipped_reserved_name(&name))
                        .flatten()
                        .and_then(|flipped| {
                            self.arena
                                .get_field_indexed(vars, std::slice::from_ref(&flipped))
                        })
                })
            else {
                return Ok(None);
            };
            let last = i + 1 == path.len();
            if last && scope == 0 && field == node {
                return Ok(None);
            }
            if let Some(state) = resolving.as_deref()
                && field != node
                && let Some(primary) = self.arena.primary(field)
            {
                match state.scalars.get(&primary) {
                    Some(ScalarResolution::Resolving) => {
                        // An open map's existing children remain visible while
                        // its primary is being resolved.
                        if last || self.arena.map(field).is_none() {
                            let Node::Field(field) = self.arena.node(field) else {
                                unreachable!()
                            };
                            self.errors.push(error(
                                &ast::Child::Substitution(sub.clone()),
                                format!(
                                    r#"cyclic variable reference "{}""#,
                                    field.name.scalar_string()
                                ),
                            ));
                            return Err(VariableRead::Failed);
                        }
                    }
                    Some(ScalarResolution::Failed) => return Err(VariableRead::Failed),
                    Some(ScalarResolution::Resolved) => {}
                    None => {
                        let Node::Scalar(scalar) = self.arena.node(primary) else {
                            unreachable!()
                        };
                        if scalar_has_substitution(&scalar.value) {
                            return Err(VariableRead::Pending {
                                field,
                                scope,
                                source: ast::Child::Substitution(sub.clone()),
                            });
                        }
                    }
                }
            }
            if last {
                return Ok(Some(field));
            }
            let Some(map) = self.arena.map(field) else {
                return Ok(None);
            };
            if let Some(state) = resolving.as_deref_mut()
                && !state.visited.contains(&map)
                && self.has_unresolved_map_spread(map, &mut state.maps_without_spreads)
            {
                return Err(VariableRead::Composite {
                    node: map,
                    scope,
                    source: ast::Child::Substitution(sub.clone()),
                });
            }
            vars = map;
        }
        Ok(None)
    }

    // A forward reference reads the declaration using its own lexical bindings.
    // The common case reuses a suffix of the existing scope stack.
    fn declaration_scopes(&mut self, field: NodeId, vars: VariableScopes) -> VariableScopes {
        let mut local = Vec::new();
        let mut parent = self.arena.parent_map(field);
        while let Some(map) = parent {
            if let Some(index) = vars.maps().iter().position(|&scope| scope == map) {
                if local.is_empty() {
                    return vars.suffix(index);
                }
                local.extend_from_slice(&vars.maps()[index..]);
                break;
            }
            if let Some(vars) = self
                .arena
                .get_field_indexed(map, &[ast::raw_string_box("vars", true)])
                && let Node::Field(field) = self.arena.node(vars)
                && is_vars_keyword(&field.name)
                && let Some(scope) = self.arena.map(vars)
            {
                local.push(scope);
            }
            parent = self.arena.parent_map(map);
        }
        VariableScopes::new(local)
    }

    fn start_substitution(
        &mut self,
        node: NodeId,
        vars: VariableScopes,
        resolutions: &mut HashMap<NodeId, ScalarResolution>,
    ) -> Option<SubstitutionFrame> {
        // Go's array walk can pass a typed nil *Scalar to resolveSubstitutions.
        // Keep the fault at that boundary, before projecting the partial IR.
        let primary = self.arena.primary(node).unwrap();
        if resolutions.contains_key(&primary) {
            return None;
        }
        let Node::Scalar(scalar) = self.arena.node(primary) else {
            unreachable!()
        };
        if !scalar_has_substitution(&scalar.value) {
            return None;
        }
        let value = scalar.value.clone();
        let slots = if let Some(value) = &value.unquoted_string {
            value.read().value.clone()
        } else if let Some(value) = &value.double_quoted_string {
            value.read().value.clone()
        } else {
            None
        };
        self.save_tween_binding(node, primary, &value, vars.maps());
        let vars = if let Some(scopes) = self.tweens.template_scopes.get(&primary) {
            // d2ir resolveSubstitutions: sampledTemplateScopes replaces the stack.
            VariableScopes::new(scopes.to_vec())
        } else if let Some(module) = self.tweens.sample_scopes.get(&primary) {
            let scopes = vars.maps();
            let live = tween_scope_count(&self.arena, scopes).unwrap_or(0);
            let mut restored = Vec::with_capacity(scopes.len() + module.len());
            restored.extend_from_slice(&scopes[..live]);
            restored.extend_from_slice(module);
            restored.extend_from_slice(&scopes[live..]);
            VariableScopes::new(restored)
        } else {
            vars
        };
        resolutions.insert(primary, ScalarResolution::Resolving);
        Some(SubstitutionFrame {
            node,
            primary,
            value,
            vars,
            slots,
            next: 0,
            errors_before: self.errors.len(),
            subbed: false,
            missing: false,
        })
    }

    fn resolve_block_substitutions(
        &mut self,
        vars: &[NodeId],
        node: NodeId,
        block: &Shared<ast::BlockString>,
    ) {
        let source = self.arena.last_ref(node).and_then(|r| r.ast());
        let mut variables = BTreeMap::new();
        let mut seen = HashSet::new();
        // Innermost scope first. or_insert keeps that spelling; an imported
        // step does not walk the stack backwards and overwrite it.
        for scope in vars {
            self.collect_markdown_variables(*scope, "", &mut variables, &mut seen, source.as_ref());
        }
        if self.stopped() {
            return;
        }
        // Go newMarkdownReplay: Markdown can be evaluated in its source module
        // and again in the importer. Keep the authored text and completed
        // substitutions together so a value containing ${...} stays literal
        // while unresolved references can bind later.
        let in_import = self.import_state.stack.len() > 1;
        let primary = self.arena.primary(node);
        let binding = primary.and_then(|p| match self.arena.node(p) {
            Node::Scalar(s) => s.markdown.clone(),
            _ => None,
        });
        let replay_source = binding
            .as_ref()
            .map_or_else(|| block.read().value.clone(), |b| b.source.clone());
        // An imported board can leave the scope that supplied a literal pattern.
        for (name, text) in binding.iter().flat_map(|b| b.bound.iter()) {
            if !variables.contains_key(name) {
                if !self.reserve_variable(source.as_ref(), name.len() as u64 + 3) {
                    return;
                }
                variables.insert(name.clone(), text.clone());
            }
        }
        // resolveMarkdown returns early only without names and without an
        // escaped `\${` (d2ir/markdown.go).
        if !variables.is_empty()
            || block
                .read()
                .value
                .as_bytes()
                .windows(3)
                .any(|window| window == b"\\${")
        {
            let current = block.read().value.clone();
            let original = replay_source.as_bytes();
            let mut updated: Option<BTreeMap<String, String>> = None;
            let remaining =
                self.variable_expansion.limit.get() - self.variable_expansion.used.get();
            // Go resolveMarkdown's resolve callback (d2ir/markdown.go:62),
            // without the import replay: a parseable reference reads its
            // variable lexically, so case-folded names and local maps shadow
            // the collected spellings.
            let mut context = self.context.take();
            let result = {
                let mut record = |key: &str, text: &str| {
                    if in_import {
                        updated
                            .get_or_insert_with(|| {
                                binding
                                    .as_ref()
                                    .map(|b| b.bound.clone())
                                    .unwrap_or_default()
                            })
                            .insert(key.to_owned(), text.to_owned());
                    }
                };
                let mut resolve = |key: &str| -> Option<String> {
                    // Go markdownReplay.lookup: a completed substitution is final.
                    if let Some(previous) = binding.as_ref().and_then(|b| b.bound.get(key)) {
                        return Some(previous.clone());
                    }
                    let token = format!("${{{key}}}");
                    let known = variables.get(key).cloned();
                    let sub = match crate::parse::parse_value(token.as_bytes()) {
                        Ok(ast::Child::Unquoted(text)) => {
                            let text = text.read();
                            let slots = text.value.as_ref();
                            slots
                                .filter(|slots| slots.iter().count() == 1)
                                .and_then(|slots| slots.iter().next())
                                .and_then(|slot| slot.read().substitution.clone())
                        }
                        _ => None,
                    };
                    let Some(sub) = sub else {
                        if let Some(text) = &known {
                            record(key, text);
                        }
                        return known;
                    };
                    let Some(field) = self.find_variable_field(vars, node, &sub) else {
                        // A literal pattern can spell an unavailable path.
                        return known.map(|_| token);
                    };
                    let Some(primary) = self.arena.primary(field) else {
                        // A local map or empty declaration shadows an outer scalar.
                        return Some(token);
                    };
                    let Node::Scalar(scalar) = self.arena.node(primary) else {
                        unreachable!()
                    };
                    let text = String::from_utf8_lossy(&scalar.value.scalar_bytes()).into_owned();
                    record(key, &text);
                    Some(text)
                };
                resolve_substitutions_bounded_with_context(
                    original,
                    &variables,
                    remaining as i64,
                    Some(&mut resolve),
                    &mut || context.as_mut().and_then(|check| check()),
                )
            };
            self.context = context;
            let (substituted, used) = match result {
                Ok(result) => result,
                Err(SubstitutionError::Context(error)) => {
                    self.context_error = Some(error);
                    self.halted = true;
                    return;
                }
                Err(_) => {
                    self.reserve_variable(source.as_ref(), remaining + 1);
                    return;
                }
            };
            if !self.reserve_variable(source.as_ref(), used) {
                return;
            }
            // Go markdownReplay.finish.
            if let Some(primary) = primary {
                let keep = in_import && substituted.contains("${");
                let Node::Scalar(s) = self.arena.node_mut(primary) else {
                    unreachable!()
                };
                if !keep {
                    s.markdown = None;
                } else if let Some(bound) = updated {
                    s.markdown = Some(std::rc::Rc::new(MarkdownBinding {
                        source: replay_source.clone(),
                        bound,
                    }));
                }
            }
            if substituted.as_bytes() != current.as_bytes() {
                block.write().value = substituted.into();
            }
        }
    }

    fn markdown_pending_binding(
        &mut self,
        vars: &[NodeId],
        node: NodeId,
        block: &Shared<ast::BlockString>,
        state: &SubstitutionState,
    ) -> Result<(), VariableRead> {
        let text = block.read().value.clone();
        let text = text.as_bytes();
        if !text.windows(2).any(|w| w == b"${") {
            return Ok(());
        }
        let mut names = HashSet::new();
        for (scope, &map) in vars.iter().enumerate() {
            let mut stack = vec![(map, Vec::new())];
            let mut seen = HashSet::new();
            while let Some((map, prefix)) = stack.pop() {
                if !seen.insert(map) {
                    continue;
                }
                for field in self.substitution_fields(map) {
                    let Node::Field(f) = self.arena.node(field) else {
                        unreachable!()
                    };
                    if f.name.unbox().is_none() {
                        continue;
                    }
                    let mut name = prefix.clone();
                    name.extend_from_slice(&f.name.scalar_bytes());
                    if let Some(child) = self.arena.map(field) {
                        let mut nested = name.clone();
                        nested.push(b'.');
                        stack.push((child, nested));
                    }
                    let Some(primary) = self.arena.primary(field) else {
                        continue;
                    };
                    // The innermost declaration of a name supplies its value.
                    if !names.insert(name.clone()) || field == node {
                        continue;
                    }
                    let Node::Scalar(scalar) = self.arena.node(primary) else {
                        unreachable!()
                    };
                    if state.scalars.contains_key(&primary)
                        || !scalar_has_substitution(&scalar.value)
                    {
                        continue;
                    }
                    let mut token = b"${".to_vec();
                    token.extend_from_slice(&name);
                    token.push(b'}');
                    if text.windows(token.len()).any(|w| w == token.as_slice()) {
                        return Err(VariableRead::Pending {
                            field,
                            scope,
                            source: ast::Child::Block(block.clone()),
                        });
                    }
                }
            }
        }
        self.pending_markdown_reference(vars, node, block, text, state)
    }
    /// A case-folded, spaced, or quoted `${key}` is not the collected bytes.
    /// Suspend when the substituter would read a field that still has an
    /// unresolved substitution (d2ir/markdown.go readVariable).
    fn pending_markdown_reference(
        &mut self,
        vars: &[NodeId],
        node: NodeId,
        block: &Shared<ast::BlockString>,
        text: &[u8],
        state: &SubstitutionState,
    ) -> Result<(), VariableRead> {
        let mut i = 0;
        while i < text.len() {
            if i + 1 < text.len() && text[i] == b'$' && text[i + 1] == b'{' {
                let (end, next) = markdown_reference_end(text, i + 2);
                if end > i + 2
                    && let Some((field, scope)) =
                        self.unresolved_markdown_key(vars, node, &text[i + 2..end - 1], state)?
                {
                    return Err(VariableRead::Pending {
                        field,
                        scope,
                        source: ast::Child::Block(block.clone()),
                    });
                }
                i = next;
                continue;
            }
            i += 1;
        }
        Ok(())
    }
    fn unresolved_markdown_key(
        &mut self,
        vars: &[NodeId],
        node: NodeId,
        key: &[u8],
        state: &SubstitutionState,
    ) -> Result<Option<(NodeId, usize)>, VariableRead> {
        let mut token = b"${".to_vec();
        token.extend_from_slice(key);
        token.push(b'}');
        let Ok(ast::Child::Unquoted(parsed)) = crate::parse::parse_value(&token) else {
            return Ok(None);
        };
        let sub = {
            let parsed = parsed.read();
            let Some(sub) = parsed
                .value
                .as_ref()
                .filter(|slots| slots.iter().count() == 1)
                .and_then(|slots| slots.iter().next())
                .and_then(|slot| slot.read().substitution.clone())
            else {
                return Ok(None);
            };
            sub
        };
        for fallback in [false, true] {
            for (scope, &map) in vars.iter().enumerate() {
                let field = match self.lookup_substitution(map, node, &sub, scope, None, fallback) {
                    Ok(Some(field)) => field,
                    Ok(None) => continue,
                    Err(err) => return Err(err),
                };
                if field == node {
                    return Ok(None);
                }
                let Some(primary) = self.arena.primary(field) else {
                    return Ok(None);
                };
                if state.scalars.contains_key(&primary) {
                    return Ok(None);
                }
                let Node::Scalar(scalar) = self.arena.node(primary) else {
                    return Ok(None);
                };
                if scalar_has_substitution(&scalar.value) {
                    return Ok(Some((field, scope)));
                }
                return Ok(None);
            }
        }
        Ok(None)
    }

    fn continue_substitution(
        &mut self,
        frame: &mut SubstitutionFrame,
        state: &mut SubstitutionState,
    ) -> Result<(), VariableRead> {
        let node = frame.node;
        let vars = frame.vars.maps();
        let value = &frame.value;
        if let Some(block) = &value.block_string {
            // Go resolveMarkdown reads each referenced binding with
            // readVariable, which first resolves a forward declaration.
            self.markdown_pending_binding(vars, node, block, state)?;
            self.resolve_block_substitutions(vars, node, block);
            return Ok(());
        }
        let Some(slots) = &frame.slots else {
            return Ok(());
        };
        let quoted = value.double_quoted_string.is_some();
        while let Some(slot) = slots.get(frame.next) {
            if self.stopped() {
                return Err(VariableRead::Failed);
            }
            let i = frame.next;
            // Go: a box bound in an imported module keeps its String, so a
            // partially resolved import keeps its module-local values.
            let Some(sub) = slot
                .read()
                .substitution
                .clone()
                .filter(|_| slot.read().string.is_none())
            else {
                frame.next += 1;
                continue;
            };
            let spread = sub.read().spread;
            let mut resolved = None;
            // Go findVariable searches every scope for the original spelling
            // before accepting the other spelling of a reserved name.
            'passes: for fallback in [false, true] {
                for (scope, &map) in vars.iter().enumerate() {
                    if let Some(field) = self.lookup_substitution(
                        map,
                        node,
                        &sub,
                        scope,
                        Some(&mut *state),
                        fallback,
                    )? {
                        if quoted
                            || !self.arena.primary(field).is_some_and(|primary| {
                                matches!(self.arena.node(primary), Node::Scalar(s) if s.value.null.is_some())
                            })
                        {
                            resolved = Some((field, scope));
                        }
                        break 'passes;
                    }
                }
            }
            let name = ast::ByteString::from(
                sub.read()
                    .path
                    .iter()
                    .flat_map(ast::SharedSlice::iter)
                    .map(|p| p.read().as_ref().unwrap().read().scalar_bytes())
                    .collect::<Vec<_>>()
                    .join(&b'.'),
            )
            .to_text()
            .into_owned();
            let Some((field, scope)) = resolved else {
                self.substitution_error(node, format!("could not resolve variable \"{name}\""));
                if self.import_state.stack.len() <= 1 {
                    return Err(VariableRead::Failed);
                }
                frame.missing = true;
                frame.next += 1;
                continue;
            };
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let composite = f.composite;
            let resolved_primary = f.primary;
            if !quoted
                && let Some(composite) = composite
                && (matches!(self.arena.node(node), Node::Field(_) | Node::Edge(_)) || spread)
                && (self.composite_contains(composite, node)
                    || (spread && self.spread_references_node(composite, node, vars)))
            {
                // A substitution can be visited through multiple valid aliases.
                let identity = &*sub.read() as *const ast::Substitution as usize;
                if self.reported_composite_cycles.insert(identity) {
                    self.errors.push(error(
                        &ast::Child::Substitution(sub.clone()),
                        format!("cyclic composite variable reference \"{name}\""),
                    ));
                }
                return Err(VariableRead::Failed);
            }
            if !quoted
                && let Some(composite) = composite
                && !state.visited.contains(&composite)
            {
                // Bind source entries in their declaration scope before
                // copying map fields or sharing array elements.
                let source = ast::Child::Substitution(sub.clone());
                let walk_scope = match (self.arena.node(node), self.arena.node(composite)) {
                    (Node::Field(_), Node::Map(_)) if spread || self.arena.map(node).is_some() => {
                        (!spread
                            || !self.has_unresolved_map_spread(
                                composite,
                                &mut state.maps_without_spreads,
                            ))
                        .then_some(scope)
                    }
                    (Node::Edge(_), Node::Map(_)) => Some(scope),
                    (Node::Scalar(_), Node::Array(_)) if spread => {
                        if !self.reserve_variable(Some(&source), 1) {
                            return Err(VariableRead::Failed);
                        }
                        Some(0)
                    }
                    _ => None,
                };
                if let Some(scope) = walk_scope {
                    return Err(VariableRead::Composite {
                        node: composite,
                        scope,
                        source,
                    });
                }
            }
            frame.next += 1;
            if quoted {
                let Some(resolved_primary) = resolved_primary else {
                    let message = if composite.is_some() {
                        format!("cannot substitute map variable \"{name}\" in quotes")
                    } else {
                        format!("cannot substitute variable without value: \"{name}\"")
                    };
                    self.substitution_error(node, message);
                    return Err(VariableRead::Failed);
                };
                let Node::Scalar(s) = self.arena.node(resolved_primary) else {
                    unreachable!()
                };
                slot.write().string = Some(Shared::new(s.value.scalar_bytes().into()));
                // d2ir compile.go: a quoted string that is exactly one
                // substitution keeps its sample's TweenOffset.
                if slots.len() == 1 {
                    let offset = self.tween_offset(&s.value);
                    self.inherit_tween_offset(&frame.value, offset);
                }
                frame.subbed = true;
                continue;
            }
            if spread {
                let Some(composite) = composite else {
                    self.errors.push(error(
                        &ast::Child::Substitution(sub.clone()),
                        "cannot spread non-composite",
                    ));
                    continue;
                };
                match self.arena.node(node) {
                    Node::Scalar(_) => {
                        if !matches!(self.arena.node(composite), Node::Array(_)) {
                            self.errors.push(error(
                                &ast::Child::Substitution(sub.clone()),
                                "cannot spread non-array into array",
                            ));
                            continue;
                        }
                        let parent = self.arena.parent(node).unwrap();
                        if !self.reserve_variable_copy(
                            &ast::Child::Substitution(sub.clone()),
                            composite,
                        ) {
                            return Err(VariableRead::Failed);
                        }
                        self.spread_array(parent, node, composite);
                    }
                    Node::Field(_) => {
                        let map = self.arena.parent_map(node).unwrap();
                        if let Some(resolved_map) = self.arena.map(field) {
                            if self.has_unresolved_map_spread(
                                resolved_map,
                                &mut state.maps_without_spreads,
                            ) {
                                self.errors.push(error(&ast::Child::Substitution(sub.clone()), format!("cannot spread composite variable \"{name}\" before its spread substitutions are resolved")));
                                return Err(VariableRead::Failed);
                            }
                            let source = ast::Child::Substitution(sub.clone());
                            if !self.reserve_variable_copy(&source, resolved_map) {
                                return Err(VariableRead::Failed);
                            }
                            let Some(resolved_map) =
                                self.apply_spread_deletions(resolved_map, node, &source)
                            else {
                                return Err(VariableRead::Failed);
                            };
                            // Go expandSubstitution: mergeMap at the placeholder's
                            // declaration, so a later explicit assignment wins.
                            if !self.expand_spread(map, resolved_map, node, source) {
                                return Err(VariableRead::Failed);
                            }
                        }
                        let removed = if let Some(index) = self.field_position(map, node) {
                            self.arena.remove_field(map, index);
                            true
                        } else {
                            false
                        };
                        let Node::Map(m) = self.arena.node(map) else {
                            unreachable!()
                        };
                        let mut globs: Vec<_> = m
                            .globs
                            .iter()
                            .flat_map(ast::SharedSlice::iter)
                            .filter_map(|g| *g.read())
                            .collect();
                        if removed
                            && !self.lazy_glob_being_applied
                            && self.has_edge_property_glob
                            && self.should_replay_edge_properties(map, self.arena.map(field))
                        {
                            globs = self.edge_property_globs_for_spread(
                                map,
                                &ast::Child::Substitution(sub.clone()),
                            );
                        }
                        if removed && !globs.is_empty() && !self.lazy_glob_being_applied {
                            let original = self.glob_context_stack.clone();
                            self.glob_context_stack.push(globs.clone());
                            for g in globs {
                                let old = self.lazy_glob_being_applied;
                                let prior_replay = self.replaying_spread_globs;
                                self.lazy_glob_being_applied = true;
                                self.replaying_spread_globs = true;
                                let context = self.arena.glob(g).context.clone().unwrap();
                                self.compile_key(context);
                                self.lazy_glob_being_applied = old;
                                self.replaying_spread_globs = prior_replay;
                            }
                            self.glob_context_stack = original;
                        }
                    }
                    _ => {}
                }
            }
            // Go useOrder: the occurrence of this substitution's primary.
            let use_order = self
                .arena
                .primary(node)
                .map_or_else(FieldOrder::default, |p| {
                    let Node::Scalar(s) = self.arena.node(p) else {
                        unreachable!()
                    };
                    s.order.clone()
                });
            // Spread replay can modify the resolved field before value assignment.
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let composite = f.composite;
            let resolved_primary = f.primary;
            if let Some(resolved_primary) = resolved_primary {
                let Node::Scalar(s) = self.arena.node(resolved_primary) else {
                    unreachable!()
                };
                let mut replacement = s.value.clone();
                let markdown = s.markdown.clone();
                if i == 0 && slots.len() == 1 {
                    // Go: the two labels can resolve again in different import
                    // scopes, so a block string is copied.
                    if let Some(block) = replacement.block_string.clone() {
                        replacement.block_string = Some(Shared::new(block.read().clone()));
                    }
                    if !self.reserve_variable(
                        Some(&ast::Child::Substitution(sub.clone())),
                        replacement.scalar_bytes().len() as u64,
                    ) {
                        return Err(VariableRead::Failed);
                    }
                    let primary = self.arena.primary(node).unwrap();
                    let Node::Scalar(s) = self.arena.node_mut(primary) else {
                        unreachable!()
                    };
                    s.value = replacement;
                    s.markdown = markdown;
                    // node.Primary().globPattern = value.globPattern
                    match self.glob_patterns.get(&resolved_primary).cloned() {
                        Some(pattern) => self.glob_patterns.insert(primary, pattern),
                        None => self.glob_patterns.remove(&primary),
                    };
                } else {
                    slot.write().string = Some(Shared::new(replacement.scalar_bytes().into()));
                    frame.subbed = true;
                }
            } else {
                if composite.is_none() {
                    self.substitution_error(
                        node,
                        format!("cannot substitute variable without value: \"{name}\""),
                    );
                    return Err(VariableRead::Failed);
                }
                if slots.len() > 1 {
                    self.substitution_error(
                        node,
                        format!(
                            "cannot substitute composite variable \"{name}\" as part of a string"
                        ),
                    );
                    return Err(VariableRead::Failed);
                }
                match self.arena.node_mut(node) {
                    Node::Field(f) => f.primary = None,
                    Node::Edge(e) => e.primary = None,
                    _ => {}
                }
            }
            if let Some(composite) = composite.filter(|_| !spread) {
                let site = SpreadSite::new(use_order, ast::Child::Substitution(sub));
                match self.arena.node(node) {
                    Node::Field(_) => {
                        // Go applyCompositeSubstitution.
                        if !self.apply_composite_substitution(node, composite, &site) {
                            return Err(VariableRead::Failed);
                        }
                    }
                    Node::Edge(_) => {
                        let Some(map) = self.arena.map(composite) else {
                            self.substitution_error(
                                node,
                                format!("cannot substitute array variable \"{name}\" to an edge"),
                            );
                            return Err(VariableRead::Failed);
                        };
                        if !self.apply_edge_substitution(node, map, &site) {
                            return Err(VariableRead::Failed);
                        }
                    }
                    _ => {}
                }
            }
        }
        if frame.subbed && !frame.missing {
            let produced = slots
                .iter()
                .map(|slot| {
                    let slot = slot.read();
                    if slot.substitution.is_some() {
                        slot.string
                            .as_ref()
                            .map_or(0, |s| s.read().as_bytes().len() as u64)
                    } else {
                        0
                    }
                })
                .sum::<u64>();
            // At most one literal span per parsed token plus the tail.
            let pattern = value.unquoted_string.as_ref().and_then(|us| {
                us.read()
                    .pattern
                    .as_ref()
                    .map(|pattern| pattern.len() as u64 + 1)
            });
            let units = produced.saturating_add(pattern.unwrap_or(0));
            let source = self.arena.last_ref(node).and_then(|r| r.ast());
            if !self.reserve_variable(source.as_ref(), units) {
                return Err(VariableRead::Failed);
            }
            if let Some(us) = &value.unquoted_string {
                let boxes: Vec<_> = slots.iter().map(|slot| slot.read().clone()).collect();
                us.write().coalesce();
                if pattern.is_some() {
                    let text = {
                        use ast::Scalar as _;
                        us.read().scalar_bytes().into_owned()
                    };
                    match super::filter_variables::make_interpolated_glob_pattern(&text, &boxes) {
                        Some(glob) => self.glob_patterns.insert(frame.primary, Rc::new(glob)),
                        None => self.glob_patterns.remove(&frame.primary),
                    };
                }
            } else if let Some(ds) = &value.double_quoted_string {
                ds.write().coalesce()
            }
        }
        Ok(())
    }
    fn field_position(&self, map: NodeId, field: NodeId) -> Option<usize> {
        let Node::Map(map) = self.arena.node(map) else {
            unreachable!()
        };
        map.fields.iter().flatten().position(|&id| id == field)
    }

    fn has_unresolved_map_spread(
        &self,
        map: NodeId,
        maps_without_spreads: &mut HashMap<NodeId, u64>,
    ) -> bool {
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        // Repeated qualified lookups into the same forward declaration should
        // only scan it again if the compiler has added or removed fields.
        if maps_without_spreads.get(&map) == Some(&m.structure_version) {
            return false;
        }
        if m.fields.iter().flatten().any(|&field| {
            matches!(self.arena.node(field), Node::Field(field) if field.name.unbox().is_none())
        }) {
            return true;
        }
        maps_without_spreads.insert(map, m.structure_version);
        false
    }

    // Follow unresolved spread dependencies before map-copy/array-alias
    // mutation; direct child containment alone misses indirect cycles.
    fn spread_references_node(&mut self, root: NodeId, target: NodeId, vars: &[NodeId]) -> bool {
        let mut stack = vec![root];
        let mut seen = HashSet::new();
        while let Some(composite) = stack.pop() {
            if !seen.insert(composite) {
                continue;
            }
            if self.composite_contains(composite, target) {
                return true;
            }
            let mut nodes = vec![composite];
            let mut walked = HashSet::new();
            while let Some(node) = nodes.pop() {
                if !walked.insert(node) {
                    continue;
                }
                let candidate = match self.arena.node(node) {
                    Node::Field(f) => f.name.unbox().is_none(),
                    Node::Scalar(_) => self
                        .arena
                        .parent(node)
                        .is_some_and(|p| matches!(self.arena.node(p), Node::Array(_))),
                    _ => false,
                };
                if candidate
                    && let Some(primary) = self.arena.primary(node)
                    && let Node::Scalar(s) = self.arena.node(primary)
                    && let Some(unquoted) = &s.value.unquoted_string
                {
                    let slots = unquoted.read().value.clone();
                    for slot in slots.iter().flat_map(ast::SharedSlice::iter) {
                        if let Some(sub) = slot.read().substitution.clone()
                            && sub.read().spread
                        {
                            'passes: for fallback in [false, true] {
                                for (i, vars) in vars.iter().enumerate() {
                                    if let Ok(Some(field)) = self
                                        .lookup_substitution(*vars, node, &sub, i, None, fallback)
                                    {
                                        if let Node::Field(f) = self.arena.node(field)
                                            && let Some(c) = f.composite
                                        {
                                            stack.push(c);
                                        }
                                        break 'passes;
                                    }
                                }
                            }
                        }
                    }
                }
                nodes.extend(super::expansion::children(&self.arena, node));
            }
        }
        false
    }
}

/// Go lookupVariableField's fallback key: a reserved name with its other
/// quoting (unquoted and quoted bindings were historically distinct).
fn flipped_reserved_name(name: &ast::StringBox) -> Option<ast::StringBox> {
    let bytes = name.scalar_bytes();
    let lower = d2_rs_core::ir::go_lowercase(&bytes);
    if !std::str::from_utf8(&lower).is_ok_and(d2_rs_core::ast::keywords::is_reserved_keyword) {
        return None;
    }
    Some(if name.unquoted_string.is_some() {
        ast::StringBox {
            double_quoted_string: Some(Shared::new(ast::DoubleQuotedString::flat(bytes))),
            ..Default::default()
        }
    } else {
        ast::StringBox {
            unquoted_string: Some(Shared::new(ast::UnquotedString::flat(bytes))),
            ..Default::default()
        }
    })
}

#[cfg(test)]
mod markdown_resolve_tests {
    use d2_rs_core::{
        ast::{self, Shared},
        ir::Node,
    };

    #[test]
    fn markdown_references_read_variables_lexically() {
        // Go resolveMarkdown's resolve callback reads each reference through
        // readVariable, so `${URL}` finds the scope's case-folded `url`
        // (v0.10.0 markdown_variables_test.go L57).
        let source = "vars.url: https://example.com\nservice: {\n  vars: {url: https://example.com/runbook; name: Runbook}\n  markdown: |md [${name}](${URL}) |\n}\n";
        let parsed = crate::parse("main.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none());
        let (mut c, root) = super::super::compile::compile_ir(Shared::new(parsed.map)).unwrap();
        assert!(c.errors.is_empty(), "{:?}", c.errors);
        let path: Vec<_> = ["service", "markdown"]
            .into_iter()
            .map(|p| ast::raw_string_box(p, true))
            .collect();
        let field = c.arena.get_field_indexed(root, &path).unwrap();
        let primary = c.arena.primary(field).unwrap();
        let Node::Scalar(s) = c.arena.node(primary) else {
            unreachable!()
        };
        let text = String::from_utf8_lossy(&s.value.scalar_bytes()).into_owned();
        assert!(
            text.contains("[Runbook](https://example.com/runbook)"),
            "{text}"
        );
    }
}
