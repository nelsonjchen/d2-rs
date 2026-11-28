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
            let mut ok = self.filter(context);
            if key.read().not_ampersand {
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
                    return self.filter_property(&second, &value.scalar_bytes(), node, key.clone());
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
            let Some(label) = self.filter_label(owner) else {
                return false;
            };
            return self.filter_scalar(Some(label), None, key);
        }
        if !fields.is_empty() {
            for f in fields {
                let matches = self.filter_field_value(f, key.clone());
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
        if value.unbox().is_some() && value.scalar_bytes() == b"*" {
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
            return self.filter_scalar(Some(default.to_vec()), None, key);
        }
        if last == b"label" {
            let Some(label) = self.filter_label(owner) else {
                return false;
            };
            return self.filter_scalar(Some(label), None, key);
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
            if !prefix.is_empty() && !equal_fold(&parts[0], &prefix[0]) {
                prefix.extend(parts);
                parts = prefix;
            }
            return parts.join(&b'.') == value.scalar_bytes();
        }
        matches!(self.arena.node(owner), Node::Field(_))
            && self.filter_property(&last, &value.scalar_bytes(), owner, key)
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
    fn filter_label(&self, node: NodeId) -> Option<Vec<u8>> {
        if let Some(primary) = self.arena.primary(node) {
            let Node::Scalar(s) = self.arena.node(primary) else {
                unreachable!()
            };
            Some(s.value.scalar_bytes())
        } else if let Node::Field(f) = self.arena.node(node) {
            Some(f.name.scalar_bytes())
        } else {
            None
        }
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
            b"label" => self.filter_scalar(self.filter_label(node), None, key),
            _ => false,
        }
    }
    fn filter_field_value(&mut self, field: NodeId, key: Shared<ast::Key>) -> bool {
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        let composite = f.composite;
        let primary = f.primary.map(|p| {
            let Node::Scalar(s) = self.arena.node(p) else {
                unreachable!()
            };
            s.value.scalar_bytes()
        });
        self.filter_scalar(primary, composite, key)
    }
    fn filter_scalar(
        &mut self,
        primary: Option<Vec<u8>>,
        composite: Option<NodeId>,
        key: Shared<ast::Key>,
    ) -> bool {
        let value = key.read().value.scalar_box();
        if value.unbox().is_none() {
            self.errors.push(error(
                &ast::Child::Key(key),
                "glob filters cannot be composites",
            ));
            return false;
        }
        let bytes = value.scalar_bytes();
        let pattern = value.unquoted_string.as_ref().and_then(|us| {
            us.read()
                .pattern
                .as_ref()
                .map(|p| p.iter().map(|p| p.read().clone()).collect::<Vec<_>>())
        });
        // matchesFilterValue: a glob pattern matches each candidate value.
        let matches = |candidate: &[u8]| match &pattern {
            Some(pattern) => match_pattern(candidate, pattern),
            None => candidate == bytes.as_slice(),
        };
        if let Some(primary) = &primary
            && matches(primary)
        {
            return true;
        }
        if let Some(composite) = composite
            && let Node::Array(a) = self.arena.node(composite)
        {
            for v in a.values.iter().flatten() {
                if let Node::Scalar(s) = self.arena.node(*v)
                    && matches(&s.value.scalar_bytes())
                {
                    return true;
                }
            }
        }
        false
    }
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
