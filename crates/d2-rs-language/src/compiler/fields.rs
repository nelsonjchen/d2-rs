// SPDX-License-Identifier: MPL-2.0
//! Field construction with explicit traversal frames from d2ir/d2ir.go. Queue scheduling in
//! ensureFieldMode is separate; this returns both selected and created fields.
use super::Compiler;
use crate::{format, ir};
use d2_rs_core::ast::Node as AstNode;
use d2_rs_core::{
    ast::{self, Shared, keywords::*},
    ir::*,
};

pub struct FieldQuery {
    pub path: Shared<ast::KeyPath>,
    pub context: Option<Shared<RefContext>>,
    pub create: bool,
    pub glob: Option<GlobId>,
    pub indexed: bool,
}
#[derive(Default)]
pub struct FieldQueryResult {
    pub fields: Vec<NodeId>,
    pub created: Vec<NodeId>,
    pub error: Option<ast::Error>,
}
// A continuation is retained for each glob sibling walk and Go defer. In
// particular, filtering a sibling must happen after its predecessor's subtree.
enum FieldFrame {
    Enter(NodeId, usize),
    Candidates {
        fields: std::vec::IntoIter<NodeId>,
        index: usize,
        pattern: Option<Vec<ast::ByteString>>,
        source: Option<ast::Child>,
    },
    Applied(NodeId, usize),
}

pub(super) fn format_applied_path(
    path: Option<Vec<Option<ast::Child>>>,
    absolute: bool,
) -> Vec<u8> {
    let parts: Vec<_> = path
        .into_iter()
        .flatten()
        .map(|part| ast::ValueBox::from_child(part).string_box())
        .collect();
    let mut key = format::format_key_path(&parts);
    if absolute {
        // A leading dot distinguishes foreign-board paths from local keys.
        key.insert(0, b'.');
    }
    key
}

/// `shape.primary-key` is the one dotted shape path the IR must keep so
/// sql-table keys match v0.10.1. The next part has to be an unquoted
/// `primary-key`; quoted and other shape options stay on the old path.
fn shape_primary_key_continuation(q: &FieldQuery, index: usize, keyword: &str) -> bool {
    if keyword != "shape" {
        return false;
    }
    let Some(next) = q
        .path
        .read()
        .path
        .as_ref()
        .and_then(|parts| parts.get(index + 1))
        .and_then(|slot| slot.read().clone())
    else {
        return false;
    };
    let next = next.read();
    next.unquoted_string.is_some() && go_lowercase(&next.scalar_bytes()) == b"primary-key"
}

impl Compiler {
    /// Execute the recursive ensureField primitive, preserving partial effects
    /// on error. The caller handles leading underscores and lazy scheduling.
    pub fn construct_fields(
        &mut self,
        map: NodeId,
        start: usize,
        query: &FieldQuery,
    ) -> FieldQueryResult {
        let mut result = FieldQueryResult::default();
        result.error = self.ensure_field(map, start, query, &mut result).err();
        result
    }
    pub(super) fn applied_key(&self, node: NodeId, glob: GlobId) -> Vec<u8> {
        let g = self.arena.glob(glob);
        let context = g.context.as_ref().unwrap().read();
        let triple = context
            .key
            .as_ref()
            .expect("nil key")
            .read()
            .has_triple_glob();
        let (path, absolute) = if triple {
            (ir::ida(&self.arena, node), false)
        } else {
            let root = g.root.unwrap();
            let origin = if root == glob {
                None
            } else {
                self.arena
                    .glob(root)
                    .context
                    .as_ref()
                    .unwrap()
                    .read()
                    .scope_map
            };
            let scope = origin
                .filter(|m| self.is_board_group(*m))
                .or(context.scope_map);
            let (relative_path, board) = ir::board_path(&self.arena, node);
            let is_board = board.is_some() && relative_path.is_none();
            let absolute = is_board || scope.is_some_and(|m| board != self.board_field(m));
            if absolute {
                (ir::ida(&self.arena, node), true)
            } else {
                (relative_path, false)
            }
        };
        format_applied_path(path, absolute)
    }
    pub(super) fn applied_glob(&self, glob: GlobId, key: &[u8]) -> &GlobContext {
        let g = self.arena.glob(glob);
        if key.starts_with(b".") {
            self.arena.glob(g.root.unwrap())
        } else {
            g
        }
    }
    pub(super) fn record_glob_field(&self, field: NodeId) {
        let tree = self.arena.root_map(self.arena.parent_map(field).unwrap());
        for context in &self.glob_ref_context_stack {
            let Some(glob) = self.get_glob_context(context) else {
                // The rule can be out of scope in the board opened by its value.
                continue;
            };
            let scope = self
                .arena
                .glob(glob)
                .context
                .as_ref()
                .unwrap()
                .read()
                .scope_map;
            if scope.is_some_and(|map| self.arena.root_map(map) != tree) {
                // The import's fields belong to its detached tree until attachment.
                continue;
            }
            let key = self.applied_key(field, glob);
            self.applied_glob(glob, &key)
                .applied_fields
                .as_ref()
                .unwrap()
                .write()
                .insert(key);
        }
    }
    fn filter_field(&mut self, field: NodeId, passthrough: bool, q: &FieldQuery) -> bool {
        let Some(glob) = q.glob else {
            return true;
        };
        let context = q.context.as_ref().expect("nil glob reference");
        let key_string = self.applied_key(field, glob);
        let applied = &self.applied_glob(glob, &key_string).applied_fields;
        let has_glob = q.path.read().has_glob();
        let mut inherited = false;
        let mut copy_board = false;
        if has_glob {
            let context = context.read();
            let key = context.key.as_ref().expect("nil key").read();
            let path = q.path.read();
            let last = path
                .path
                .as_ref()
                .unwrap()
                .get(path.path.as_ref().unwrap().len() - 1)
                .unwrap()
                .read()
                .clone()
                .unwrap();
            let last = last.read();
            let terminal_pattern = last
                .unquoted_string
                .as_ref()
                .is_some_and(|s| s.read().pattern.as_ref().is_some_and(|p| !p.is_empty()));
            let same_path =
                |p: &Option<Shared<ast::KeyPath>>| p.as_ref().is_some_and(|p| p.ptr_eq(&q.path));
            if key.edges.as_ref().is_none_or(|e| e.is_empty())
                || !terminal_pattern
                || same_path(&key.key)
                || same_path(&key.edge_key)
            {
                if applied
                    .as_ref()
                    .is_some_and(|set| set.read().contains(&key_string))
                {
                    return false;
                }
                if !passthrough
                    && self.arena.map(field).is_none()
                    && let Some(base) = self.board_base(field)
                {
                    let base = self.applied_key(base, glob);
                    inherited = self
                        .applied_glob(glob, &base)
                        .applied_fields
                        .as_ref()
                        .is_some_and(|set| set.read().contains(&base));
                    copy_board =
                        inherited && (key.value.map.is_some() || key.value.import.is_some());
                }
            }
        }
        if !passthrough {
            applied
                .as_ref()
                .expect("nil applied field map")
                .write()
                .insert(key_string);
        }
        if copy_board {
            self.inheriting_boards.push(field);
        }
        !inherited
    }
    fn select_fields(
        &mut self,
        fields: impl IntoIterator<Item = NodeId>,
        q: &FieldQuery,
        result: &mut FieldQueryResult,
    ) {
        for field in fields {
            if self.filter_field(field, false, q) {
                result.fields.push(field);
            }
        }
    }
    pub(super) fn ensure_map(&mut self, field: NodeId) -> NodeId {
        if let Some(map) = self.arena.map(field) {
            return map;
        }
        let map = self.arena.insert(Some(field), Node::Map(Map::default()));
        let Node::Field(f) = self.arena.node_mut(field) else {
            panic!("expected field");
        };
        f.composite = Some(map);
        map
    }
    fn field_path_map(&mut self, field: NodeId, query: &FieldQuery) -> Option<NodeId> {
        if !query.create && self.arena.map(field).is_none() {
            return None;
        }
        if query.glob.is_some() && self.awaits_glob_step_base(field) {
            return None;
        }
        let map = self.open_field_map(field);
        if query.glob.is_some() {
            self.enter_glob_step(field);
        }
        Some(map)
    }
    /// Go Map.fieldName with variable names enabled: whether `name` is kept
    /// as a literal (double-quoted) name in `map`.
    pub(super) fn literal_field_name(&self, map: NodeId, name: &ast::StringBox) -> bool {
        let Some(keyword) = super::keyword(name) else {
            return false;
        };
        let board = BOARD_KEYWORDS.contains(&keyword);
        if (!board && keyword != "classes") || !self.arena.board_kind(map).is_empty() {
            return false;
        }
        let in_shape = board
            && self.arena.parent(map).is_some_and(|parent| {
                matches!(self.arena.node(parent), Node::Field(f) if super::keyword(&f.name).is_none())
            });
        in_shape || self.in_variable_data(map)
    }
    /// Go Map.inVariableData.
    pub(super) fn in_variable_data(&self, map: NodeId) -> bool {
        let mut child: Option<NodeId> = None;
        let mut current = self.arena.parent_field(map);
        while let Some(field) = current {
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            if super::keyword(&f.name) == Some("vars") {
                if let Some(child) = child
                    && let Node::Field(c) = self.arena.node(child)
                    && c.name.unbox().is_some()
                {
                    let name = c.name.scalar_string();
                    return !name.eq_ignore_ascii_case("d2-config")
                        && !name.eq_ignore_ascii_case("d2-legend");
                }
                return true;
            }
            if !self.arena.board_kind(field).is_empty() {
                break;
            }
            child = Some(field);
            current = self.arena.parent_field(field);
        }
        false
    }
    fn add_reference(&mut self, field: NodeId, string: Option<ast::Child>, q: &FieldQuery) {
        let Some(context) = &q.context else {
            return;
        };
        let Node::Field(f) = self.arena.node_mut(field) else {
            panic!("expected field");
        };
        f.append_reference(Shared::new(FieldReference {
            string,
            key_path: Some(q.path.clone()),
            context: Some(context.clone()),
            due_to_glob: !self.glob_ref_context_stack.is_empty(),
            due_to_lazy_glob: self.lazy_glob_being_applied,
            order: context.read().order.clone(),
        }));
    }
    fn parent_shape(&self, mut node: NodeId) -> String {
        loop {
            if matches!(self.arena.node(node), Node::Field(_))
                && let Some(map) = self.arena.map(node)
                && let Some(shape) = self
                    .arena
                    .get_field(map, &[ast::raw_string_box("shape", true)])
                && let Some(primary) = self.arena.primary(shape)
                && let Node::Scalar(s) = self.arena.node(primary)
            {
                return super::graph::canonical_shape_text(go_lowercase_text(
                    &s.value.scalar_string(),
                ));
            }
            let Some(parent) = self.arena.parent(node) else {
                return String::new();
            };
            node = parent;
        }
    }
    fn ensure_field(
        &mut self,
        map: NodeId,
        i: usize,
        q: &FieldQuery,
        result: &mut FieldQueryResult,
    ) -> Result<(), ast::Error> {
        let mut frames = Vec::new();
        let mut outcome = self.ensure_field_step(map, i, q, result, &mut frames);
        while let Some(frame) = frames.pop() {
            match frame {
                FieldFrame::Applied(field, index) => {
                    // Go's defers run on errors too, innermost first.
                    if index as isize >= q.path.read().first_glob() {
                        self.record_glob_field(field);
                    }
                }
                _ if outcome.is_err() => {}
                FieldFrame::Enter(map, index) => {
                    outcome = self.ensure_field_step(map, index, q, result, &mut frames);
                }
                FieldFrame::Candidates {
                    mut fields,
                    index,
                    pattern,
                    source,
                } => {
                    while let Some(field) = fields.next() {
                        if let Some(pattern) = &pattern {
                            if q.glob.is_some() && !self.reserve_glob_work(source.as_ref(), 1) {
                                break;
                            }
                            let Node::Field(f) = self.arena.node(field) else {
                                panic!("expected field");
                            };
                            if f.name.unbox().is_none()
                                || super::keyword(&f.name).is_some()
                                || !match_pattern(&f.name.scalar_bytes(), pattern)
                            {
                                continue;
                            }
                        }
                        if index + 1 == q.path.read().path.as_ref().unwrap().len() {
                            let step_value_map = q.glob.is_some()
                                && self.arena.board_kind(field) == "step"
                                && q.context.as_ref().is_some_and(|r| {
                                    let context = r.read();
                                    let key = context.key.as_ref().unwrap().read();
                                    key.value.map.is_some() || key.value.import.is_some()
                                });
                            if step_value_map && self.awaits_glob_step_base(field) {
                                continue;
                            }
                            if self.filter_field(field, false, q) {
                                result.fields.push(field);
                                if step_value_map {
                                    self.enter_glob_step(field);
                                }
                            }
                        } else if self.filter_field(field, true, q)
                            && let Some(child) = self.field_path_map(field, q)
                        {
                            frames.push(FieldFrame::Candidates {
                                fields,
                                index,
                                pattern,
                                source,
                            });
                            frames.push(FieldFrame::Enter(child, index + 1));
                            break;
                        }
                    }
                }
            }
        }
        outcome
    }
    fn ensure_field_step(
        &mut self,
        map: NodeId,
        i: usize,
        q: &FieldQuery,
        result: &mut FieldQueryResult,
        frames: &mut Vec<FieldFrame>,
    ) -> Result<(), ast::Error> {
        if self.stopped() {
            return Ok(());
        }
        let path_len = q.path.read().path.as_ref().unwrap().len();
        let head = q
            .path
            .read()
            .path
            .as_ref()
            .unwrap()
            .get(i)
            .unwrap()
            .read()
            .clone()
            .unwrap();
        let head = head.read().clone();
        let pattern = head.unquoted_string.as_ref().and_then(|s| {
            s.read()
                .pattern
                .as_ref()
                .map(|p| p.iter().map(|s| s.read().clone()).collect::<Vec<_>>())
        });
        if let Some(pattern) = pattern {
            let source = self.glob_source(q.context.as_ref());
            let mut failure = None;
            let budget = &mut self.glob_expansion;
            let mut visit = |_| {
                if q.glob.is_none() {
                    return true;
                }
                match budget.reserve(1) {
                    Ok(()) => true,
                    Err(message) => {
                        failure = Some(message);
                        false
                    }
                }
            };
            let (fields, multi) = if let Some(target) = self.lazy_glob_target
                && q.glob.is_some()
                && (ast::is_double_glob(&pattern) || ast::is_triple_glob(&pattern))
            {
                (
                    self.arena.multi_glob_matches_toward_with_visit(
                        map,
                        Some(target),
                        &pattern,
                        &mut visit,
                    ),
                    true,
                )
            } else {
                self.arena.multi_glob_with_visit(map, &pattern, &mut visit)
            };
            if let Some(message) = failure {
                self.glob_failure(source.as_ref(), message);
                return Ok(());
            }
            if multi {
                if i + 1 == path_len {
                    self.select_fields(fields.into_iter().flatten(), q, result);
                } else {
                    frames.push(FieldFrame::Candidates {
                        fields: fields.into_iter().flatten().collect::<Vec<_>>().into_iter(),
                        index: i,
                        pattern: None,
                        source: None,
                    });
                }
                return Ok(());
            }
            let fields = if let Some(target) = self.lazy_glob_target
                && q.glob.is_some()
            {
                self.arena
                    .direct_child_toward(map, Some(target))
                    .into_iter()
                    .collect()
            } else {
                let Node::Map(m) = self.arena.node(map) else {
                    panic!("expected map");
                };
                m.fields.clone().unwrap_or_default()
            };
            frames.push(FieldFrame::Candidates {
                fields: fields.into_iter(),
                index: i,
                pattern: Some(pattern),
                source,
            });
            return Ok(());
        }
        let child = head.unbox().expect("nil path string");
        let raw = head.scalar_bytes();
        // Go Map.fieldName: outside their declaration contexts, board
        // keywords name shapes and keywords in variable data name variables.
        let head = if self.literal_field_name(map, &head) {
            let mut literal = ast::DoubleQuotedString::flat(raw.clone());
            literal.range = child.range();
            ast::StringBox {
                double_quoted_string: Some(Shared::new(literal)),
                ..Default::default()
            }
        } else {
            head
        };
        let lower = go_lowercase(&raw);
        let lower = std::str::from_utf8(&lower).unwrap();
        let unquoted = head.unquoted_string.is_some();
        let reserved = is_reserved_keyword(lower) && unquoted;
        let text = if reserved {
            lower.to_owned()
        } else {
            ast::ByteString::from(raw).to_text().into_owned()
        };
        let range = child.range();
        let error = |message: String| ast::Error {
            range: range.clone(),
            message: format!("{range}: {message}"),
        };
        // v0.10.1 lists `shape` in CompositeReservedKeywords, so
        // `shape.primary-key` is stored on the shape field
        // (d2ast/keywords.go). Other dotted shape keys stay rejected
        // here until shape-option validation is ported; Go reports
        // those later from d2compiler/shape_options.go with the same
        // message.
        if reserved
            && lower != "vars"
            && !COMPOSITE_RESERVED_KEYWORDS.contains(&lower)
            && i + 1 < path_len
            && !self.in_variable_data(map)
            && !shape_primary_key_continuation(q, i, lower)
        {
            return Err(error(format!(
                "\"{text}\" must be the last part of the key"
            )));
        }
        if unquoted && text == "_" {
            return Err(error(
                "parent \"_\" can only be used in the beginning of paths, e.g. \"_.x\"".into(),
            ));
        }
        if unquoted
            && (text == "classes" || BOARD_KEYWORDS.contains(&lower))
            && self.arena.board_kind(map).is_empty()
        {
            return Err(error(format!(
                "{text} must be declared at a board root scope"
            )));
        }
        if unquoted
            && BOARD_KEYWORDS.contains(&lower)
            && i + 1 == path_len
            && q.context.as_ref().is_some_and(|context| {
                context.read().edge.as_ref().is_some_and(|edge| {
                    let edge = edge.read();
                    [&edge.src, &edge.dst]
                        .into_iter()
                        .flatten()
                        .any(|endpoint| endpoint.ptr_eq(&q.path))
                })
            })
        {
            return Err(error(
                "edge with board keyword alone doesn't make sense".into(),
            ));
        }
        let found = if q.indexed {
            self.arena
                .get_field_indexed(map, std::slice::from_ref(&head))
        } else {
            self.arena.get_field(map, std::slice::from_ref(&head))
        };
        if let Some(field) = found {
            self.add_reference(field, Some(child), q);
            if i + 1 == path_len {
                self.select_fields([field], q, result);
                return Ok(());
            }
            if !self.filter_field(field, true, q) {
                return Ok(());
            }
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            if f.composite
                .is_some_and(|c| matches!(self.arena.node(c), Node::Array(_)))
            {
                return Err(error("cannot index into array".into()));
            }
            if !q.create && self.arena.map(field).is_none() {
                return Ok(());
            }
            // d2ir.go ensureField: re-entering a board group replays rules;
            // creating one applies them only to the new board field.
            self.apply_board_entry_globs(field, false);
            if let Some(nested) = self.field_path_map(field, q) {
                frames.push(FieldFrame::Enter(nested, i + 1));
            }
            return Ok(());
        }
        if !q.create {
            return Ok(());
        }
        if !reserved
            && !self.glob_ref_context_stack.is_empty()
            && matches!(self.parent_shape(map).as_str(), "class" | "sql-table")
            && !self.arena.parent(map).is_some_and(|parent| {
                matches!(self.arena.node(parent), Node::Field(field) if super::keyword(&field.name) == Some("shape"))
            })
        {
            return Ok(());
        }
        let source = self.glob_source(q.context.as_ref());
        if !self.glob_ref_context_stack.is_empty()
            && !self.reserve_glob_generated_field_work(map, source.as_ref())
        {
            return Ok(());
        }
        let field = self.arena.insert(
            Some(map),
            Node::Field(Field {
                name: head,
                ..Default::default()
            }),
        );
        self.add_reference(field, Some(child), q);
        // Register the defer before filtering or reserving insertion work.
        if !self.glob_ref_context_stack.is_empty() {
            frames.push(FieldFrame::Applied(field, i));
        }
        if !self.filter_field(field, true, q) {
            return Ok(());
        }
        if !self.glob_ref_context_stack.is_empty() && !self.reserve_glob_field(source.as_ref()) {
            return Ok(());
        }
        let declaration = self.next_field_order();
        let Node::Field(f) = self.arena.node_mut(field) else {
            unreachable!()
        };
        f.declaration = declaration;
        self.arena.append_field(map, field);
        result.created.push(field);
        if i + 1 == path_len {
            self.select_fields([field], q, result);
            return Ok(());
        }
        self.apply_board_entry_globs(field, true);
        let nested = self.open_field_map(field);
        frames.push(FieldFrame::Enter(nested, i + 1));
        Ok(())
    }
}
