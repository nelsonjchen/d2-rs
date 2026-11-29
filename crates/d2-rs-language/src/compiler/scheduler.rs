// SPDX-License-Identifier: MPL-2.0
//! Source-ordered lazy glob worklist from d2ir/compile.go.
use super::{Compiler, FieldQuery, FieldQueryResult};
use d2_rs_core::{
    ast::{self, Node as AstNode, Shared},
    ir::*,
};
impl Compiler {
    pub(super) fn version(&self, map: NodeId) -> u64 {
        let Node::Map(m) = self.arena.node(map) else {
            panic!("expected map")
        };
        m.structure_version
    }
    pub(super) fn ensure_fields(
        &mut self,
        map: NodeId,
        path: Shared<ast::KeyPath>,
        context: Shared<RefContext>,
        create: bool,
    ) -> FieldQueryResult {
        self.ensure_fields_mode(map, path, Some(context), create, true)
    }
    pub(super) fn ensure_fields_mode(
        &mut self,
        mut map: NodeId,
        path: Shared<ast::KeyPath>,
        context: Option<Shared<RefContext>>,
        create: bool,
        active: bool,
    ) -> FieldQueryResult {
        let mut i = 0;
        loop {
            let head = path
                .read()
                .path
                .as_ref()
                .unwrap()
                .get(i)
                .unwrap()
                .read()
                .clone()
                .unwrap();
            let head = head.read();
            if head.scalar_bytes() != b"_" || head.unquoted_string.is_none() {
                break;
            }
            let range = head.unbox().unwrap().range();
            let failure = |message: &str| FieldQueryResult {
                error: Some(ast::Error {
                    range: range.clone(),
                    message: format!("{range}: {message}"),
                }),
                ..Default::default()
            };
            let Some(parent) = self.arena.parent_map(map) else {
                return failure("invalid underscore: no parent");
            };
            map = parent;
            if i + 1 == path.read().path.as_ref().unwrap().len() {
                return failure("field key must contain more than underscores");
            }
            i += 1;
        }
        let glob = context
            .as_ref()
            .filter(|c| active && c.read().key.as_ref().unwrap().read().has_glob())
            .and_then(|c| self.get_glob_context(c));
        let result = self.construct_fields(
            map,
            i,
            &FieldQuery {
                path,
                context,
                create,
                glob,
                indexed: true,
            },
        );
        if active
            && self.applying_lazy_worklist
            && !self.glob_ref_context_stack.is_empty()
            && !result.created.is_empty()
        {
            self.enqueue_lazy_fields(&result.fields)
        }
        if active && !result.fields.is_empty() && self.glob_ref_context_stack.is_empty() {
            let created = !result.created.is_empty();
            if created {
                self.enqueue_post_targets(&result.fields);
            }
            self.apply_field_globs(map, &result.fields, created);
        }
        result
    }
    pub(super) fn compile_key(&mut self, context: Shared<RefContext>) {
        #[cfg(feature = "compiler-trace")]
        {
            self.trace_key("enter", &context);
            self.compile_key_body(context.clone());
            self.trace_key("exit", &context);
        }
        #[cfg(not(feature = "compiler-trace"))]
        self.compile_key_body(context);
    }
    fn compile_key_body(&mut self, context: Shared<RefContext>) {
        if self.stopped() {
            return;
        }
        let post_start = self.lazy_post_targets.len();
        let inherit_start = self.inheriting_boards.len();
        let pending_step_start = self.pending_step_copies.len();
        let map = context.read().scope_map.unwrap();
        let has_glob = context.read().key.as_ref().unwrap().read().has_glob();
        if (has_glob || !self.glob_ref_context_stack.is_empty())
            && !self.reserve_glob_work(self.glob_source(Some(&context)).as_ref(), 1)
        {
            return;
        }
        if context.read().order.sequence == 0 {
            let order = self.assignment_order();
            context.write().order = order;
        }
        let mut board_connection = None;
        let mut previous_steps = None;
        if has_glob {
            // Go compileKey: replaying a property may first create its style
            // map. Finish that write before evaluating the next deferred
            // selector in source order.
            if self.replaying_spread_globs
                && let Some(top) = self.glob_ref_context_stack.last()
                && replays_edge_properties(&top.read().key.as_ref().unwrap().read())
                && replays_edge_properties(&context.read().key.as_ref().unwrap().read())
            {
                return;
            }
            if self
                .glob_ref_context_stack
                .iter()
                .any(|c| c.read().equals(&context.read()))
            {
                return;
            }
            let in_boards = self.is_board_group(map)
                && Self::connects_in_boards(&context.read().key.as_ref().unwrap().read());
            let declared = in_boards && self.get_glob_context(&context).is_none();
            self.glob_ref_context_stack.push(context.clone());
            previous_steps = self.glob_steps.take();
            let glob = self.ensure_glob_context(context.clone());
            if in_boards {
                board_connection = Some((glob, declared));
            } else if !self.lazy_glob_being_applied
                && replays_edge_properties(&context.read().key.as_ref().unwrap().read())
            {
                self.arena.add_edge_rule(map, glob);
                self.has_edge_property_glob = true;
            }
        }
        let old_version = self.version(map);
        if let Some((glob, declared)) = board_connection {
            if declared {
                // The board copy compares equal to its declaration for recursion checks.
                self.glob_ref_context_stack.pop();
                self.apply_in_boards(map, glob);
                self.glob_ref_context_stack.push(context.clone());
            }
        } else if context
            .read()
            .key
            .as_ref()
            .unwrap()
            .read()
            .edges
            .as_ref()
            .is_some_and(|e| !e.is_empty())
        {
            self.compile_edges(context.clone())
        } else {
            self.compile_field(context.clone())
        }
        let inheriting = if has_glob && self.pending_step_copies.len() > pending_step_start {
            self.pending_step_copies.split_off(pending_step_start)
        } else if !has_glob && self.inheriting_boards.len() > inherit_start {
            self.inheriting_boards.split_off(inherit_start)
        } else {
            Vec::new()
        };
        for field in inheriting {
            if self.stopped() {
                break;
            }
            self.open_field_map(field);
        }
        let root = self.arena.root_map(map);
        let mut settled = self
            .lazy_settled_versions
            .as_ref()
            .is_some_and(|v| v.get(&root).copied().unwrap_or(0) == self.version(root));
        if old_version != self.version(map)
            && !self.applying_lazy_worklist
            && self.lazy_post_targets.len() > post_start
        {
            let targets = self.take_post_targets(post_start);
            self.apply_lazy_globs(&targets);
            settled = true;
        }
        if old_version != self.version(map) && !self.applying_lazy_worklist && !settled {
            for glob in self.glob_contexts().to_vec() {
                let context = self.arena.glob(glob).context.clone().unwrap();
                let old = self.lazy_glob_being_applied;
                self.lazy_glob_being_applied = true;
                self.compile_key(context);
                self.lazy_glob_being_applied = old;
            }
        }
        if has_glob {
            self.glob_ref_context_stack.pop();
            self.glob_steps = previous_steps;
        }
    }
    fn take_post_targets(&mut self, start: usize) -> Vec<NodeId> {
        let targets = self.lazy_post_targets.split_off(start);
        if let Some(queued) = &mut self.lazy_post_queued {
            for target in &targets {
                queued.remove(target);
            }
            if queued.is_empty() {
                self.lazy_post_queued = None
            }
        }
        targets
    }
    fn enqueue_post_targets(&mut self, fields: &[NodeId]) {
        let queued = self.lazy_post_queued.get_or_insert_default();
        for field in fields {
            if queued.insert(*field) {
                self.lazy_post_targets.push(*field)
            }
        }
    }
    fn enqueue_lazy_fields(&mut self, fields: &[NodeId]) {
        if fields.is_empty() {
            return;
        }
        let queued = self.lazy_glob_queued.get_or_insert_default();
        for field in fields {
            if queued.insert(*field) {
                self.lazy_glob_worklist.push_back(*field)
            }
        }
    }
    // Go enclosingBoardMap / ParentBoard(f).Map().
    fn enclosing_board_map(&self, node: NodeId) -> Option<NodeId> {
        if matches!(self.arena.node(node), Node::Map(_)) && !self.arena.board_kind(node).is_empty()
        {
            return Some(node);
        }
        let board = self.arena.parent_board(node)?;
        match self.arena.node(board) {
            Node::Map(_) => Some(board),
            _ => self.arena.map(board),
        }
    }
    /// Go applyFieldGlobs: a dotted write replays rules in its scope, and
    /// enters each written board's own rules for evaluation.
    fn apply_field_globs(&mut self, scope: NodeId, fields: &[NodeId], created: bool) {
        let targets = |fields: &[NodeId]| if created { fields.to_vec() } else { Vec::new() };
        if self.applying_lazy_worklist {
            self.apply_lazy_globs(&targets(fields));
            return;
        }
        let origin = self.enclosing_board_map(scope);
        let mut rest = fields;
        while let Some(&first) = rest.first() {
            let board = self.enclosing_board_map(first);
            let n = rest
                .iter()
                .take_while(|&&f| self.enclosing_board_map(f) == board)
                .count();
            let push = board.filter(|&b| Some(b) != origin && !self.arena.root(b));
            let mut saved = false;
            if let Some(board) = push {
                let top = self.glob_context_stack.last().cloned().unwrap_or_default();
                let saved_rules: Vec<_> = self.map_globs(board).collect();
                if saved_rules.is_empty() {
                    let inherited = self.inherited_globs(board, top);
                    self.glob_context_stack.push(inherited);
                    saved = true;
                } else {
                    // Go dottedBoardGlobs: replay the rules declared in this
                    // board, then the rules visible across its boundary from
                    // the writing scope, in source order.
                    let root = |c: &Self, g: GlobId| c.arena.glob(g).root.unwrap_or(g);
                    let mut frame: Vec<_> = saved_rules
                        .into_iter()
                        .filter(|&g| {
                            let scope = self.glob_scope(root(self, g));
                            self.enclosing_board_map(scope) == Some(board)
                        })
                        .collect();
                    let inherited = self.inherited_globs(board, top);
                    for g in inherited {
                        if !frame.iter().any(|&f| root(self, f) == root(self, g)) {
                            frame.push(g);
                        }
                    }
                    self.glob_context_stack.push(frame);
                }
            }
            self.apply_lazy_globs(&targets(&rest[..n]));
            if let Some(board) = push {
                if saved {
                    self.save_map_globs(board);
                } else {
                    self.glob_context_stack.pop();
                }
            }
            rest = &rest[n..];
        }
    }
    fn apply_lazy_globs(&mut self, created: &[NodeId]) {
        if self.stopped() {
            return;
        }
        if created.is_empty() {
            for glob in self.glob_contexts().to_vec() {
                let context = self.arena.glob(glob).context.clone().unwrap();
                let old = self.lazy_glob_being_applied;
                self.lazy_glob_being_applied = true;
                self.compile_key(context);
                self.lazy_glob_being_applied = old;
            }
            return;
        }
        if self.applying_lazy_worklist {
            self.enqueue_lazy_fields(created);
            return;
        }
        let root = self
            .arena
            .root_map(self.arena.parent_map(created[0]).unwrap());
        if self.glob_contexts().is_empty() {
            let version = self.version(root);
            self.lazy_settled_versions
                .get_or_insert_default()
                .insert(root, version);
            return;
        }
        self.applying_lazy_worklist = true;
        self.enqueue_lazy_fields(created);
        while let Some(target) = self.lazy_glob_worklist.pop_front() {
            if self.stopped() {
                break;
            }
            let mut edge_globs = Vec::new();
            for glob in self.glob_contexts().to_vec() {
                let context = self.arena.glob(glob).context.clone().unwrap();
                if context
                    .read()
                    .key
                    .as_ref()
                    .unwrap()
                    .read()
                    .edges
                    .as_ref()
                    .is_some_and(|e| !e.is_empty())
                {
                    edge_globs.push(context);
                    continue;
                }
                self.lazy_glob_target = Some(target);
                let old = self.lazy_glob_being_applied;
                self.lazy_glob_being_applied = true;
                self.compile_key(context);
                self.lazy_glob_being_applied = old;
            }
            self.lazy_glob_target = None;
            let root = self.arena.root_map(self.arena.parent_map(target).unwrap());
            while !edge_globs.is_empty() {
                let before = self.version(root);
                for context in &edge_globs {
                    let old = self.lazy_glob_being_applied;
                    self.lazy_glob_being_applied = true;
                    self.compile_key(context.clone());
                    self.lazy_glob_being_applied = old;
                }
                if before == self.version(root) {
                    break;
                }
            }
        }
        let version = self.version(root);
        self.lazy_settled_versions
            .get_or_insert_default()
            .insert(root, version);
        self.applying_lazy_worklist = false;
        self.lazy_glob_target = None;
        self.lazy_glob_worklist.clear();
        self.lazy_glob_queued = None;
    }
}
