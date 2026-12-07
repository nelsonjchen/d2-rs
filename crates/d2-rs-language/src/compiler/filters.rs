// SPDX-License-Identifier: MPL-2.0
//! Glob predicates from pinned d2ir/compile.go.
use super::{Compiler, edge_creation::error};
use d2_rs_core::{
    ast::{self, Node as AstNode, Shared},
    ir::*,
};
impl Compiler {
    pub(super) fn filter_map(
        &mut self,
        dst: NodeId,
        source: Shared<ast::Map>,
        scope: Shared<ast::Map>,
    ) -> bool {
        for node in source.read().children() {
            let ast::Child::Key(key) = node else { continue };
            let context = Shared::new(RefContext {
                key: Some(key.clone()),
                scope: Some(source.clone()),
                scope_map: Some(dst),
                scope_ast: Some(scope.clone()),
                ..Default::default()
            });
            // Go globFilter{candidate: dst.Parent()}: one evaluation per key.
            let saved = (self.filter_candidate, self.filter_pending);
            self.filter_candidate = self.arena.parent(dst);
            self.filter_pending = false;
            let mut ok = self.filter(context);
            let pending = self.filter_pending;
            (self.filter_candidate, self.filter_pending) = saved;
            // An unresolved variable operand matches neither way.
            if key.read().not_ampersand && !pending {
                ok = !ok;
            }
            if !ok {
                if let Some(parent) = self.map_ref_context_stack.last().cloned()
                    && let Some(glob) = self.get_glob_context(&parent)
                {
                    let path = self.applied_key(dst, glob);
                    let applied = self.applied_glob(glob, &path);
                    for set in [&applied.applied_fields, &applied.applied_edges]
                        .into_iter()
                        .flatten()
                    {
                        set.write().remove(&path);
                    }
                }
                return false;
            }
        }
        true
    }
    pub(super) fn filter_value_map(&mut self, node: NodeId, context: Shared<RefContext>) -> bool {
        let source = context
            .read()
            .key
            .as_ref()
            .unwrap()
            .read()
            .value
            .map
            .clone();
        let Some(source) = source.filter(|m| m.read().has_filter()) else {
            return true;
        };
        let created_board = self.arena.map(node).is_none()
            && matches!(self.arena.board_kind(node), "scenario" | "step");
        let dst = if matches!(self.arena.node(node), Node::Edge(_)) {
            self.ensure_edge_map(node)
        } else {
            self.ensure_map(node)
        };
        self.map_ref_context_stack.push(context.clone());
        let scope = context.read().scope_ast.clone().unwrap();
        let ok = self.filter_map(dst, source, scope);
        self.map_ref_context_stack.pop();
        if created_board {
            if ok {
                if let Some(base) = self.board_base(node) {
                    self.overlay_board(Some(base), node);
                }
            } else if let Node::Map(map) = self.arena.node(dst)
                && map.fields.as_ref().is_none_or(Vec::is_empty)
                && map.edges.as_ref().is_none_or(Vec::is_empty)
            {
                // Leave base copying to the board's own declaration.
                self.arena.set_composite(node, None);
            }
        }
        ok
    }
    fn filter(&mut self, context: Shared<RefContext>) -> bool {
        let key = context.read().key.clone().unwrap();
        if !key.read().ampersand && !key.read().not_ampersand {
            return true;
        }
        if !self.map_ref_context_stack.last().is_some_and(|r| {
            r.read()
                .key
                .as_ref()
                .unwrap()
                .read()
                .supports_glob_filters()
        }) {
            self.errors.push(error(
                &ast::Child::Key(key),
                "glob filters cannot be used outside globs",
            ));
            return false;
        }
        if key.read().edges.as_ref().is_some_and(|e| !e.is_empty()) {
            return true;
        }
        let Some(path) = key.read().key.clone() else {
            return false;
        };
        let parts: Vec<_> = path
            .read()
            .path
            .iter()
            .flat_map(ast::SharedSlice::iter)
            .map(|s| s.read().clone().unwrap())
            .collect();
        if parts.is_empty() {
            return false;
        }
        let first = glob_filter_key(&parts[0].read());
        let map = context.read().scope_map.unwrap();
        let value = key.read().value.scalar_box();
        // ampersandFilter rejects a composite filter before anything else.
        if value.unbox().is_none() {
            self.errors.push(error(
                &ast::Child::Key(key),
                "glob filters cannot be composites",
            ));
            return false;
        }
        let mut filter = FilterValue {
            value: value.clone(),
            glob: None,
        };
        if super::substitutions::scalar_has_substitution(&value) {
            let rule = self.map_ref_context_stack.last().cloned().unwrap();
            let rule_scope = rule.read().scope_map.unwrap();
            let last = parts.last().unwrap().read().unbox();
            match self.filter_operand(&value, rule_scope, context.clone(), last) {
                Some(operand) => filter = operand,
                None => return false,
            }
        }
        if parts.len() == 1 {
            self.warn_deprecated_filter(&key, &first, &filter);
        } else {
            let last = glob_filter_key(&parts[parts.len() - 1].read());
            self.warn_deprecated_filter(&key, &last, &filter);
        }
        // Go globFilter: owner is the map's parent, or an edge endpoint.
        let mut owner = self.arena.parent(map).unwrap();
        let mut scope = Some(map);
        let mut path = path;
        let mut key = key;
        let mut context = context;
        let mut parts = parts;
        let endpoint = matches!(first.as_slice(), b"src" | b"dst") && parts.len() > 1;
        if endpoint {
            let Some(edge) = self.arena.parent_edge(map) else {
                return false;
            };
            let boxes = self.filter_endpoint(edge, first == b"src");
            // Edge IDs are relative to the edge's own map.
            let Some(edge_map) = self.arena.parent_map(edge) else {
                return false;
            };
            let Some(node) = self.arena.get_field_indexed(edge_map, &boxes) else {
                return false;
            };
            owner = node;
            scope = self.arena.map(node);
            parts.remove(0);
            if parts.len() == 1 {
                let second = glob_filter_key(&parts[0].read());
                if matches!(second.as_slice(), b"level" | b"leaf" | b"connected") {
                    return self.filter_property(
                        &second,
                        &filter.value.scalar_bytes(),
                        node,
                        key.clone(),
                    );
                }
            }
            let suffix = path.read().path.as_ref().unwrap().suffix(1);
            path = Shared::new(ast::KeyPath {
                path: Some(suffix),
                ..Default::default()
            });
            let filter_value = key.read().value.clone();
            key = Shared::new(ast::Key {
                key: Some(path.clone()),
                value: filter_value,
                ..Default::default()
            });
            let scope_ast = context.read().scope_ast.clone();
            context = Shared::new(RefContext {
                key: Some(key.clone()),
                scope_map: scope,
                scope_ast,
                ..Default::default()
            });
        }
        let fields = match scope {
            Some(scope) => {
                let found = self.ensure_fields(scope, path.clone(), context.clone(), false);
                if let Some(err) = found.error {
                    self.errors.push(err);
                    return false;
                }
                found.fields
            }
            None => Vec::new(),
        };
        let last = glob_filter_key(&parts.last().unwrap().read());
        // A missing or position-only label inherits the owner's primary or ID.
        if parts.len() == 1
            && last == b"label"
            && fields
                .first()
                .is_none_or(|&f| self.arena.primary(f).is_none())
        {
            return self.filter_label_matches(owner, &filter);
        }
        if !fields.is_empty() {
            for f in fields {
                let matches = self.filter_field_matches(f, &filter, FilterCanon::of(&last));
                if endpoint == matches {
                    return matches;
                }
            }
            return !endpoint;
        }
        if endpoint
            && parts.len() > 1
            && !(parts.len() == 2 && super::keyword(&parts[0].read()) == Some("style"))
        {
            return false;
        }
        let filter_bytes = filter.value.scalar_bytes();
        if filter_bytes == b"*" {
            return false;
        }
        let default: Option<&[u8]> = match last.as_slice() {
            b"shape" => Some(b"rectangle"),
            b"border-radius" | b"stroke-dash" => Some(b"0"),
            b"opacity" => Some(b"1"),
            b"stroke-width" => Some(b"2"),
            b"icon" | b"tooltip" | b"link" => Some(b""),
            b"shadow" | b"multiple" | b"3d" | b"animated" | b"filled" => Some(b"false"),
            _ => None,
        };
        if let Some(default) = default {
            return FilterCanon::of(&last).matches(Some(default), &filter);
        }
        if last == b"label" {
            return self.filter_label_matches(owner, &filter);
        }
        if matches!(last.as_slice(), b"src" | b"dst") {
            let Node::Edge(_) = self.arena.node(owner) else {
                return false;
            };
            let edge = owner;
            let mut parts: Vec<Vec<u8>> = self
                .filter_endpoint(edge, last == b"src")
                .iter()
                .map(|s| s.scalar_bytes())
                .collect();
            let mut parent = self.arena.parent_field(edge);
            let mut prefix = Vec::new();
            while let Some(p) = parent {
                let Node::Field(f) = self.arena.node(p) else {
                    unreachable!()
                };
                // RelIDA stops at the board root (Field.Root: no parent),
                // not at a shape that happens to be named root.
                if self.arena.root(p) {
                    break;
                }
                prefix.insert(0, f.name.scalar_bytes());
                parent = self.arena.parent_field(p);
            }
            // Edge IDs are relative to their owning map:
            // append(RelIDA(nil, ParentMap(edge)), path...).
            prefix.extend(parts);
            parts = prefix;
            return parts.join(&b'.') == filter_bytes;
        }
        matches!(self.arena.node(owner), Node::Field(_))
            && self.filter_property(&last, &filter_bytes, owner, key)
    }
    fn filter_endpoint(&self, edge: NodeId, src: bool) -> Vec<ast::StringBox> {
        let Node::Edge(e) = self.arena.node(edge) else {
            unreachable!()
        };
        let id = e.id.as_ref().unwrap().read();
        let path = if src { &id.src_path } else { &id.dst_path };
        path.iter()
            .flatten()
            .map(|s| ast::ValueBox::from_child(s.clone()).string_box())
            .collect()
    }
    /// Go globFilter.labelMatches.
    fn filter_label_matches(&mut self, node: NodeId, filter: &FilterValue) -> bool {
        if let Some(primary) = self.arena.primary(node) {
            let (value, _) = self.filter_value(primary, false);
            if value.is_some() || self.filter_pending {
                let bytes = value.map(|v| v.value.scalar_bytes());
                return matches_filter_value(bytes.as_deref(), filter);
            }
        }
        // A label-less shape uses its ID, including a map-only variable.
        if let Node::Field(f) = self.arena.node(node) {
            let name = f.name.scalar_bytes();
            return matches_filter_value(Some(&name), filter);
        }
        false
    }
    fn filter_property(
        &mut self,
        prop: &[u8],
        value: &[u8],
        node: NodeId,
        key: Shared<ast::Key>,
    ) -> bool {
        match prop {
            b"level" => {
                let level = std::str::from_utf8(value)
                    .ok()
                    .and_then(|v| v.parse::<i64>().ok());
                let Some(level) = level else {
                    self.errors.push(error(
                        &ast::Child::Key(key),
                        format!(
                            "&level must be a non-negative integer, got {}",
                            crate::parser::quote_input(value)
                        ),
                    ));
                    return false;
                };
                if level < 0 {
                    self.errors.push(error(
                        &ast::Child::Key(key),
                        format!("&level must be a non-negative integer, got {level}"),
                    ));
                    return false;
                }
                let mut actual = 0;
                let mut parent = self.arena.parent_field(node);
                while let Some(p) = parent {
                    // NodeBoardKind is a layer for the root field itself.
                    if self.arena.root(p) || !self.arena.board_kind(p).is_empty() {
                        break;
                    }
                    actual += 1;
                    parent = self.arena.parent_field(p);
                }
                actual == level
            }
            b"leaf" | b"connected" => {
                let expected = match value {
                    b"1" | b"t" | b"T" | b"TRUE" | b"true" | b"True" => true,
                    b"0" | b"f" | b"F" | b"FALSE" | b"false" | b"False" => false,
                    _ => {
                        self.errors.push(error(
                            &ast::Child::Key(key),
                            format!(
                                "&{} must be \"true\" or \"false\", got {}",
                                String::from_utf8_lossy(prop),
                                crate::parser::quote_input(value)
                            ),
                        ));
                        return false;
                    }
                };
                let actual = if prop == b"leaf" {
                    !self.is_container(self.arena.map(node))
                } else {
                    let Node::Field(f) = self.arena.node(node) else {
                        unreachable!()
                    };
                    f.references.iter().flatten().any(|r| r.read().in_edge())
                };
                actual == expected
            }
            _ => false,
        }
    }
    /// Go globFilter.matches.
    fn filter_field_matches(
        &mut self,
        field: NodeId,
        filter: &FilterValue,
        canon: FilterCanon,
    ) -> bool {
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        let mut array = f
            .composite
            .filter(|&c| matches!(self.arena.node(c), Node::Array(_)));
        if let Some(primary) = self.arena.primary(field) {
            let (value, resolved) = self.filter_value(primary, false);
            let bytes = value.map(|v| v.value.scalar_bytes());
            if canon.matches(bytes.as_deref(), filter) {
                return true;
            }
            if let Some(resolved) = resolved {
                let Node::Scalar(s) = self.arena.node(primary) else {
                    unreachable!()
                };
                let source = s.value.unbox();
                let Node::Array(a) = self.arena.node(resolved) else {
                    unreachable!()
                };
                let units = a.values.as_ref().map_or(0, Vec::len) as u64;
                if !self.reserve_variable(source.as_ref(), units) {
                    return false;
                }
                array = Some(resolved);
            }
        }
        array.is_some_and(|array| self.filter_array_matches(array, filter, canon))
    }
    /// Go globFilter.arrayMatches.
    fn filter_array_matches(
        &mut self,
        array: NodeId,
        filter: &FilterValue,
        canon: FilterCanon,
    ) -> bool {
        let Node::Array(a) = self.arena.node(array) else {
            unreachable!()
        };
        let values = a.values.clone().unwrap_or_default();
        for v in values {
            if self.stopped() {
                return false;
            }
            let Node::Scalar(s) = self.arena.node(v) else {
                continue;
            };
            let original = s.value.clone();
            let (value, nested) = self.filter_value(v, false);
            let bytes = value.map(|v| v.value.scalar_bytes());
            if canon.matches(bytes.as_deref(), filter) {
                return true;
            }
            if let Some(nested) = nested {
                // Only a spread contributes the referenced array's elements.
                let spread = original.unquoted_string.as_ref().is_some_and(|text| {
                    text.read()
                        .value
                        .as_ref()
                        .and_then(|slots| slots.get(0))
                        .and_then(|slot| slot.read().substitution.clone())
                        .is_some_and(|sub| sub.read().spread)
                });
                if !spread {
                    continue;
                }
                let Node::Array(a) = self.arena.node(nested) else {
                    unreachable!()
                };
                let units = a.values.as_ref().map_or(0, Vec::len) as u64;
                if !self.reserve_variable(original.unbox().as_ref(), units) {
                    return false;
                }
                if self.filter_array_matches(nested, filter, canon) {
                    return true;
                }
            }
        }
        false
    }
}

/// A resolved filter operand or candidate value (Go d2ast.Scalar, or
/// interpolatedGlobOperand for an operand with authored wildcards).
#[derive(Clone)]
pub(super) struct FilterValue {
    pub value: ast::ScalarBox,
    pub glob: Option<std::rc::Rc<super::filter_variables::InterpolatedGlobPattern>>,
}

/// The match function Go globFilter picks by the filter key: shape and
/// constraint compare the way the compiler resolves those names
/// (d2ir matchesShapeFilterValue, matchesConstraintFilterValue).
#[derive(Clone, Copy)]
enum FilterCanon {
    Plain,
    Shape,
    Constraint,
}

impl FilterCanon {
    fn of(key: &[u8]) -> Self {
        match key {
            b"shape" => Self::Shape,
            b"constraint" => Self::Constraint,
            _ => Self::Plain,
        }
    }

    /// d2target.CanonicalShape and CanonicalSQLConstraint.
    fn canonicalize(self, value: &[u8]) -> Vec<u8> {
        let replace = |text: Vec<u8>, replacement: fn(&str) -> Option<&'static str>| {
            match std::str::from_utf8(&text).ok().and_then(replacement) {
                Some(canonical) => canonical.as_bytes().to_vec(),
                None => text,
            }
        };
        match self {
            Self::Plain => value.to_vec(),
            Self::Shape => replace(
                d2_rs_core::ir::go_lowercase(value),
                super::graph::deprecated_shape_replacement,
            ),
            Self::Constraint => replace(
                value.to_vec(),
                super::graph::deprecated_constraint_replacement,
            ),
        }
    }

    /// Go matchesCanonicalFilterValue: the written value, then its canonical
    /// name, then (for a literal operand) the operand's canonical name.
    fn matches(self, value: Option<&[u8]>, filter: &FilterValue) -> bool {
        if matches!(self, Self::Plain) {
            return matches_filter_value(value, filter);
        }
        let Some(value) = value else {
            return false;
        };
        if matches_filter_value(Some(value), filter) {
            return true;
        }
        let canonical = self.canonicalize(value);
        if matches_filter_value(Some(&canonical), filter) {
            return true;
        }
        let pattern = filter.glob.is_some()
            || filter
                .value
                .unquoted_string
                .as_ref()
                .is_some_and(|text| text.read().pattern.is_some());
        !pattern && self.canonicalize(&filter.value.scalar_bytes()) == canonical
    }
}

/// Go matchesFilterValue.
fn matches_filter_value(value: Option<&[u8]>, filter: &FilterValue) -> bool {
    let Some(value) = value else {
        return false;
    };
    if let Some(glob) = &filter.glob {
        return glob.matches(value);
    }
    if let Some(us) = &filter.value.unquoted_string
        && let Some(pattern) = us.read().pattern.as_ref()
    {
        let pattern: Vec<_> = pattern.iter().map(|p| p.read().clone()).collect();
        return match_pattern(value, &pattern);
    }
    value == filter.value.scalar_bytes().as_slice()
}

/// d2ir globFilterKey: a quoted filter key names no property; an unquoted
/// reserved keyword matches in any case.
fn glob_filter_key(name: &ast::StringBox) -> Vec<u8> {
    if name.unquoted_string.is_none() {
        return Vec::new();
    }
    super::keyword(name).map_or_else(
        || name.scalar_bytes(),
        |keyword| keyword.as_bytes().to_vec(),
    )
}
