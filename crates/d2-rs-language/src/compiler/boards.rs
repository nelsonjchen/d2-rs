// SPDX-License-Identifier: MPL-2.0
//! Board inheritance and glob-frame scoping from pinned d2ir/compile.go.
use super::{Compiler, fields::format_applied_path};
use crate::ir;
use d2_rs_core::stable_sort::StableSort;
use d2_rs_core::{ast, ir::*};
use std::collections::HashSet;

/// Pinned compileBoardsField rejects a name already used by an earlier
/// layer, scenario, or step before compiling that board's attributes.
pub(super) fn validate_board_name(
    compiler: &Compiler,
    field: NodeId,
    names: &mut HashSet<String>,
) -> Option<ast::Error> {
    let Node::Field(field) = compiler.arena.node(field) else {
        return None;
    };
    let name = field.name.scalar_string();
    if names.insert(name.clone()) {
        return None;
    }
    let node = field.references.as_ref()?.first()?.read().ast()?;
    Some(super::edge_creation::error(
        &node,
        format!("board name {name} already used by another board"),
    ))
}

/// Error returned when a CLI or library board target cannot be resolved.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum BoardTargetError {
    /// The target key could not be parsed using D2 key syntax.
    InvalidKey(String),
    /// A board target must start with `layers`, `scenarios`, or `steps`.
    InvalidRoot(String),
    /// A board wrapper or board name is absent from the compiled IR.
    NotFound(String),
    /// A path selected an object map rather than a board path.
    InvalidShape(String),
}

impl std::fmt::Display for BoardTargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidKey(message) => write!(f, "invalid board target: {message}"),
            Self::InvalidRoot(target) => write!(
                f,
                "invalid board target {target:?}: path must start with layers, scenarios, or steps"
            ),
            Self::NotFound(target) => write!(f, "render target {target:?} not found"),
            Self::InvalidShape(target) => write!(
                f,
                "invalid board target {target:?}: expected alternating board wrapper and name"
            ),
        }
    }
}

impl std::error::Error for BoardTargetError {}

/// Resolve a D2 board path to its compiled IR map, or its field when mapless.
/// Graph lowering gives mapless boards an empty map, as compileBoardsField does.
///
/// Follows pinned d2target.Diagram.GetBoard (d2target.go:108–169): wrapper
/// components are optional, and a final component matching the current board
/// selects that board. Only board children participate, never object maps.
pub fn resolve_board_target(
    compiler: &Compiler,
    root: NodeId,
    target: &str,
) -> Result<NodeId, BoardTargetError> {
    if target.is_empty() {
        return Ok(root);
    }
    let key = crate::parse_key(target.as_bytes())
        .map_err(|error| BoardTargetError::InvalidKey(error.to_string()))?;
    let parts = key
        .string_ida()
        .filter(|parts| !parts.is_empty())
        .ok_or_else(|| BoardTargetError::InvalidKey("empty key".into()))?;
    resolve_board_parts(compiler, root, &parts)
        .ok_or_else(|| BoardTargetError::NotFound(parts.join(".")))
}

/// Resolve already split board names (a key's StringIDA), as d2compiler
/// hasBoard and d2target GetBoard compare them: by exact scalar text.
pub(super) fn resolve_board_parts(
    compiler: &Compiler,
    root: NodeId,
    parts: &[String],
) -> Option<NodeId> {
    fn child(compiler: &Compiler, map: NodeId, wrapper: &str, name: &str) -> Option<NodeId> {
        let wrapper_field = compiler
            .arena
            .get_field(map, &[ast::raw_string_box(wrapper, true)])?;
        let Node::Field(field) = compiler.arena.node(wrapper_field) else {
            return None;
        };
        field.name.unquoted_string.as_ref()?;
        let wrapper_map = compiler.arena.map(wrapper_field)?;
        // GetBoard compares board names exactly (b.Name == name), whatever
        // their quoting: `layers: {"STEPS"}` is the board named STEPS.
        let Node::Map(wrapper_node) = compiler.arena.node(wrapper_map) else {
            return None;
        };
        let board = wrapper_node.fields.iter().flatten().copied().find(|id| {
            matches!(compiler.arena.node(*id), Node::Field(board) if board.name.scalar_string() == name)
        })?;
        Some(compiler.arena.map(board).unwrap_or(board))
    }
    fn resolve(compiler: &Compiler, map: NodeId, parts: &[String]) -> Option<NodeId> {
        let Some(head) = parts.first() else {
            return Some(map);
        };
        if parts.len() == 1
            && !compiler.arena.root(map)
            && let Some(field) = match compiler.arena.node(map) {
                Node::Field(_) => Some(map),
                _ => compiler.arena.parent_field(map),
            }
            && let Node::Field(field) = compiler.arena.node(field)
            && field.name.scalar_string() == *head
        {
            return Some(map);
        }
        if matches!(head.as_str(), "layers" | "scenarios" | "steps") {
            let name = parts.get(1)?;
            if let Some(board) = child(compiler, map, head, name) {
                return resolve(compiler, board, &parts[2..]);
            }
        }
        for wrapper in ["layers", "scenarios", "steps"] {
            if let Some(board) = child(compiler, map, wrapper, head) {
                return resolve(compiler, board, &parts[1..]);
            }
        }
        None
    }
    resolve(compiler, root, parts)
}

/// Return every layer/scenario/step board in source order, including mapless fields.
///
/// The root board is intentionally omitted. Callers that package a complete
/// document can render it separately and then append these paths. IDs identify
/// already overlaid maps, or fields without maps, preserving the inheritance
/// and glob replay decisions of an explicit target.
pub fn board_targets(compiler: &Compiler, root: NodeId) -> Vec<(String, NodeId)> {
    collect_board_targets(compiler, root, false, true)
}

/// Go CLI rendering visits layers, scenarios and steps before their parent.
pub fn board_targets_postorder(compiler: &Compiler, root: NodeId) -> Vec<(String, NodeId)> {
    collect_board_targets(compiler, root, true, true)
}

/// MCP board lists print d2format.Format(MakeKeyPath). Reserved components
/// are lowercased. File paths keep the authored spelling via board_targets.
pub fn board_target_labels(compiler: &Compiler, root: NodeId) -> Vec<(String, NodeId)> {
    collect_board_targets(compiler, root, false, false)
}

fn collect_board_targets(
    compiler: &Compiler,
    root: NodeId,
    postorder: bool,
    preserve_authored_case: bool,
) -> Vec<(String, NodeId)> {
    fn visit(
        compiler: &Compiler,
        map: NodeId,
        prefix: Option<&str>,
        output: &mut Vec<(String, NodeId)>,
        postorder: bool,
        preserve_authored_case: bool,
    ) {
        let mut fields = match compiler.arena.node(map) {
            Node::Map(map) => map.fields.clone().unwrap_or_default(),
            _ => return,
        };
        // Original Graph/Diagram stores these as separate slices. Both public
        // preorder traversal and CLI postorder visit layers, scenarios, steps,
        // independently of the wrappers' textual declaration order.
        fields.stable_sort_by_key(|id| match compiler.arena.node(*id) {
            Node::Field(field) => match go_lowercase(&field.name.scalar_bytes()).as_slice() {
                b"layers" => 0,
                b"scenarios" => 1,
                b"steps" => 2,
                _ => 3,
            },
            _ => 3,
        });
        for wrapper in fields {
            let Node::Field(wrapper_field) = compiler.arena.node(wrapper) else {
                continue;
            };
            let wrapper_name = wrapper_field.name.scalar_string();
            if wrapper_field.name.unquoted_string.is_none()
                || !matches!(
                    go_lowercase(wrapper_name.as_bytes()).as_slice(),
                    b"layers" | b"scenarios" | b"steps"
                )
            {
                continue;
            }
            let Some(wrapper_map) = compiler.arena.map(wrapper) else {
                continue;
            };
            let children = match compiler.arena.node(wrapper_map) {
                Node::Map(map) => map.fields.clone().unwrap_or_default(),
                _ => continue,
            };
            for board in children {
                let Node::Field(board_field) = compiler.arena.node(board) else {
                    continue;
                };
                let board_map = compiler.arena.map(board).unwrap_or(board);
                // Board names are key components, not dot-separated paths.
                let mut suffix =
                    crate::format::format_key_path(std::slice::from_ref(&wrapper_field.name));
                suffix.push(b'.');
                // Go names board outputs by Field.Name. The key formatter
                // lowercases a reserved word, so keep its authored case.
                let raw = board_field.name.scalar_bytes();
                let formatted =
                    crate::format::format_key_path(std::slice::from_ref(&board_field.name));
                if preserve_authored_case
                    && formatted != raw
                    && formatted.eq_ignore_ascii_case(&raw)
                {
                    suffix.extend(raw);
                } else {
                    suffix.extend(formatted);
                }
                let suffix = String::from_utf8(suffix).expect("formatted board path is UTF-8");
                let path = match prefix {
                    Some(prefix) => format!("{prefix}.{suffix}"),
                    None => suffix,
                };
                if !postorder {
                    output.push((path.clone(), board_map));
                }
                visit(
                    compiler,
                    board_map,
                    Some(&path),
                    output,
                    postorder,
                    preserve_authored_case,
                );
                if postorder {
                    output.push((path, board_map));
                }
            }
        }
    }

    let mut output = Vec::new();
    visit(
        compiler,
        root,
        None,
        &mut output,
        postorder,
        preserve_authored_case,
    );
    output
}

impl Compiler {
    pub(super) fn is_board_group(&self, map: NodeId) -> bool {
        let Some(field) = self.arena.parent(map) else {
            return false;
        };
        let Node::Field(field_node) = self.arena.node(field) else {
            return false;
        };
        field_node.name.unquoted_string.is_some()
            && field_node.name.with_scalar_bytes(|name| {
                matches!(
                    go_lowercase(name).as_slice(),
                    b"layers" | b"scenarios" | b"steps"
                )
            })
            && self
                .arena
                .parent_map(field)
                .is_some_and(|m| !self.arena.board_kind(m).is_empty())
    }

    pub(super) fn board_field(&self, node: NodeId) -> Option<NodeId> {
        let board = if self.arena.board_kind(node).is_empty() {
            self.arena.parent_board(node)?
        } else {
            node
        };
        match self.arena.node(board) {
            Node::Field(_) => Some(board),
            _ => self.arena.parent_field(board),
        }
    }

    fn board_group_selects_boards(&self, glob: GlobId) -> bool {
        let glob = self.arena.glob(glob);
        let root = self.arena.glob(glob.root.unwrap());
        let declaration = root.context.as_ref().unwrap().read();
        if !declaration
            .scope_map
            .is_some_and(|m| self.is_board_group(m))
        {
            return false;
        }
        let key = declaration.key.as_ref().unwrap().read();
        // d2ir boardGlob: a board-group glob is copied into the child only
        // when it recurses (`**`) or connectsInBoards. Edge globs such as
        // `foo.* -> bar.*` select the boards themselves.
        if key.has_triple_glob() {
            return false;
        }
        !recurses_into_boards(&key) && !Self::connects_in_boards(&key)
    }

    // A single endpoint other than ** would select a board in a group map.
    pub(super) fn connects_in_boards(key: &ast::Key) -> bool {
        key.key.is_none()
            && key.has_glob()
            && !key.has_triple_glob()
            && key
                .edges
                .iter()
                .flat_map(ast::SharedSlice::iter)
                .any(|edge| {
                    let edge = edge.read();
                    let edge = edge.as_ref().unwrap().read();
                    [&edge.src, &edge.dst].into_iter().flatten().any(|path| {
                        let path = path.read();
                        let Some(segments) = &path.path else {
                            return false;
                        };
                        segments.len() == 1 && !path.has_multi_glob()
                    })
                })
    }

    pub(super) fn map_globs(&self, map: NodeId) -> impl Iterator<Item = GlobId> + '_ {
        let Node::Map(map) = self.arena.node(map) else {
            unreachable!()
        };
        map.globs
            .iter()
            .flat_map(ast::SharedSlice::iter)
            .filter_map(|g| *g.read())
    }

    pub(super) fn save_map_globs(&mut self, map: NodeId) {
        let globs = self.glob_context_stack.pop().unwrap();
        let Node::Map(map) = self.arena.node_mut(map) else {
            unreachable!()
        };
        map.globs =
            (!globs.is_empty()).then(|| globs.into_iter().map(Some).collect::<Vec<_>>().into());
    }

    fn board_connection_group(&self, source: GlobId) -> Option<NodeId> {
        let root = self.arena.glob(source).root.unwrap();
        let context = self.arena.glob(root).context.as_ref().unwrap().read();
        context.scope_map.filter(|&scope| {
            self.is_board_group(scope)
                && Self::connects_in_boards(&context.key.as_ref().unwrap().read())
        })
    }

    fn prior_board_glob(&self, source: GlobId, map: NodeId) -> Option<GlobId> {
        let root = self.arena.glob(source).root;
        self.map_globs(map).find(|&candidate| {
            let glob = self.arena.glob(candidate);
            glob.root == root && glob.context.as_ref().unwrap().read().scope_map == Some(map)
        })
    }

    fn board_glob(&mut self, source: GlobId, map: NodeId) -> GlobId {
        if let Some(prior) = self.prior_board_glob(source, map) {
            return prior;
        }
        let copy = self.copy_glob_to_map(source, map);
        if !self.glob_is_triple(source) && !self.is_group_glob(source) {
            if self.arena.board_kind(map) == "scenario" {
                let board = self
                    .arena
                    .parent_board(self.arena.parent_field(map).unwrap());
                let base = board.and_then(|board| self.arena.map(board)).unwrap();
                let applied = self.applied_in(base, source);
                self.arena.copy_glob_applied(copy, applied);
            } else {
                self.arena.copy_glob_applied(copy, copy);
            }
        }
        copy
    }

    fn is_group_glob(&self, glob: GlobId) -> bool {
        let root = self.arena.glob(glob).root.unwrap();
        let context = self.arena.glob(root).context.as_ref().unwrap().read();
        context
            .scope_map
            .is_some_and(|map| self.is_board_group(map))
    }

    pub(super) fn glob_scope(&self, glob: GlobId) -> NodeId {
        self.arena
            .glob(glob)
            .context
            .as_ref()
            .unwrap()
            .read()
            .scope_map
            .unwrap()
    }

    fn applied_in(&self, map: NodeId, source: GlobId) -> GlobId {
        if self.glob_scope(source) != map {
            return self.prior_board_glob(source, map).unwrap_or(source);
        }
        source
    }

    fn save_step_globs(&mut self, from: NodeId, to: NodeId) {
        let mut seen = HashSet::new();
        let sources: Vec<_> = self
            .glob_context_stack
            .last()
            .into_iter()
            .flatten()
            .copied()
            .filter(|&source| {
                !self.glob_is_triple(source)
                    && !self.is_group_glob(source)
                    && seen.insert(self.arena.glob(source).root.unwrap())
            })
            .collect();
        let mut globs = Vec::with_capacity(sources.len());
        for source in sources {
            let copy = self.copy_glob_to_map(source, to);
            let applied =
                if self.arena.board_kind(from) == "step" && self.glob_scope(source) != from {
                    self.prior_board_glob(source, from)
                } else {
                    Some(self.applied_in(from, source))
                };
            self.arena.copy_glob_applied(copy, applied.unwrap_or(copy));
            globs.push(Some(copy));
        }
        let Node::Map(map) = self.arena.node_mut(to) else {
            unreachable!()
        };
        map.globs = (!globs.is_empty()).then(|| globs.into());
    }

    pub(super) fn apply_in_boards(&mut self, group: NodeId, source: GlobId) {
        let Node::Map(group) = self.arena.node(group) else {
            unreachable!()
        };
        for field in group.fields.clone().into_iter().flatten() {
            if self.stopped() {
                return;
            }
            if self.arena.board_kind(field).is_empty() {
                continue;
            }
            let Some(map) = self.arena.map(field) else {
                continue;
            };
            let glob = self.board_glob(source, map);
            let mut frame: Vec<_> = self.map_globs(map).collect();
            if !frame.contains(&glob) {
                frame.push(glob);
            }
            self.glob_context_stack.push(frame);
            let context = self.arena.glob(glob).context.clone().unwrap();
            let old = self.lazy_glob_being_applied;
            self.lazy_glob_being_applied = true;
            self.compile_key(context);
            self.lazy_glob_being_applied = old;
            self.save_map_globs(map);

            // Scenarios and steps inherit their board's globs. Layers have their own scope.
            let Node::Map(board) = self.arena.node(map) else {
                unreachable!()
            };
            let nested: Vec<_> = board
                .fields
                .iter()
                .flatten()
                .filter_map(|&field| {
                    let Node::Field(field_node) = self.arena.node(field) else {
                        return None;
                    };
                    (field_node.name.unquoted_string.is_some()
                        && field_node
                            .name
                            .with_scalar_bytes(|name| matches!(name, b"scenarios" | b"steps")))
                    .then(|| self.arena.map(field))
                    .flatten()
                })
                .collect();
            for group in nested {
                self.apply_in_boards(group, glob);
            }
        }
    }

    pub(super) fn push_map_globs(&mut self, map: NodeId) {
        let previous = self.glob_context_stack.last().cloned().unwrap_or_default();
        let globs = self.inherited_globs(map, previous);
        self.glob_context_stack.push(globs);
    }

    pub(super) fn inherited_globs(&mut self, map: NodeId, previous: Vec<GlobId>) -> Vec<GlobId> {
        if previous.is_empty() {
            return previous;
        }
        let mut globs = Vec::new();
        match self.arena.board_kind(map) {
            "layer" if !self.arena.root(map) => {
                let parent = self
                    .arena
                    .parent_field(map)
                    .and_then(|f| self.arena.parent_map(f));
                for source in previous {
                    if self.glob_is_triple(source) {
                        globs.push(self.copy_glob_to_map(source, map));
                    } else if let Some(group) = self.board_connection_group(source)
                        && Some(group) == parent
                    {
                        globs.push(self.board_glob(source, map));
                    }
                }
            }
            "scenario" => {
                // Both passes run in source order. A reopened scenario
                // uses the same saved copy for both passes.
                for _ in 0..2 {
                    for source in &previous {
                        if self.board_group_selects_boards(*source) {
                            continue;
                        }
                        globs.push(self.board_glob(*source, map));
                    }
                }
            }
            "step" => {
                for source in previous {
                    if !self.board_group_selects_boards(source) {
                        globs.push(self.board_glob(source, map));
                    }
                }
            }
            _ => globs = previous,
        }
        globs
    }
    fn glob_is_triple(&self, glob: GlobId) -> bool {
        self.arena
            .glob(glob)
            .context
            .as_ref()
            .unwrap()
            .read()
            .key
            .as_ref()
            .unwrap()
            .read()
            .has_triple_glob()
    }
    fn copy_glob_to_map(&mut self, source: GlobId, map: NodeId) -> GlobId {
        let copy = self.arena.copy_glob_context(source);
        self.arena
            .glob(copy)
            .context
            .as_ref()
            .unwrap()
            .write()
            .scope_map = Some(map);
        copy
    }
    pub(super) fn overlay_board(&mut self, base: Option<NodeId>, field: NodeId) {
        let Some(existing) = self.arena.map(field) else {
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let context = f.references.as_ref().unwrap()[0]
                .read()
                .context
                .clone()
                .unwrap();
            let range = context.read().key.as_ref().unwrap().read().range.clone();
            self.errors.push(ast::Error {
                message: format!("{range}: invalid {}", self.arena.board_kind(field)),
                range,
            });
            return;
        };
        let Node::Field(board) = self.arena.node(field) else {
            unreachable!()
        };
        let source = board
            .references
            .as_ref()
            .and_then(|references| references.last())
            .and_then(|reference| reference.read().ast())
            .or_else(|| board.name.unbox())
            .expect("board has no name");
        // Go's walker checks ctx.Err before dereferencing a typed nil *Map.
        // A prior budget halt is not a context error and must not hide it.
        let Some(base) = base else {
            if let Some(error) = self.context.as_mut().and_then(|check| check()) {
                self.context_error = Some(error);
            }
            if self.context_error.is_none() {
                self.nil_board_base = true;
            }
            self.halted = true;
            return;
        };
        let (base_fields, board_fields) = self.arena.base_copy_fields(base);
        if !self.reserve_board_copy(&source, base, Some(&base_fields)) {
            return;
        }
        self.inherit_glob_applications(base, field);
        let copy = self
            .arena
            .copy_selected_base(base, Some(field), base_fields, board_fields);
        let Node::Map(board) = self.arena.node(copy) else {
            unreachable!()
        };
        // A board can be copied before its anonymous spread fields expand.
        if let Some((index, label)) =
            board
                .fields
                .iter()
                .flatten()
                .copied()
                .enumerate()
                .find(|&(_, id)| {
                    matches!(self.arena.node(id), Node::Field(f)
                    if f.name.unbox().is_some()
                        && f.name.with_scalar_bytes(|name| equal_fold(name, b"label")))
                })
        {
            self.arena.delete_edges_for_field_references(copy, label);
            self.arena.remove_field(copy, index);
        }
        self.delete_inherited_annotations(copy);
        if !self.reserve_board_copy(&source, existing, None) {
            return;
        }
        self.arena.overlay_map(copy, existing, true);

        self.arena.set_composite(field, Some(copy));
        if self.arena.board_kind(field) == "step" {
            self.save_step_globs(base, copy);
        }
    }

    // Go d2ir.Map.deleteAnnotations keeps declarations under reserved keys
    // and annotations supplied exclusively by globs.
    fn delete_inherited_annotations(&mut self, map: NodeId) {
        let Node::Map(board) = self.arena.node(map) else {
            unreachable!()
        };
        let field_count = board.fields.as_ref().map_or(0, Vec::len);
        for index in (0..field_count).rev() {
            let Node::Map(board) = self.arena.node(map) else {
                unreachable!()
            };
            let field = board.fields.as_ref().unwrap()[index];
            let Node::Field(node) = self.arena.node(field) else {
                unreachable!()
            };
            match super::keyword(&node.name) {
                Some("annotation") => {
                    let from_glob = node.references.as_ref().is_some_and(|references| {
                        !references.is_empty() && references.iter().all(|r| r.read().due_to_glob)
                    });
                    if !from_glob {
                        self.arena.delete_field_node(map, field);
                    }
                }
                None => {
                    if let Some(child) = self.arena.map(field) {
                        self.delete_inherited_annotations(child);
                    }
                }
                _ => {}
            }
        }
        let Node::Map(board) = self.arena.node(map) else {
            unreachable!()
        };
        let edge_count = board.edges.as_ref().map_or(0, Vec::len);
        for index in 0..edge_count {
            let Node::Map(board) = self.arena.node(map) else {
                unreachable!()
            };
            let edge = board.edges.as_ref().unwrap()[index];
            if let Some(child) = self.arena.map(edge) {
                self.delete_inherited_annotations(child);
            }
        }
    }

    fn inherit_glob_applications(&self, base: NodeId, field: NodeId) {
        if self.glob_context_stack.iter().all(Vec::is_empty) {
            return;
        }
        let from = format_applied_path(ir::ida(&self.arena, base), true);
        let to = format_applied_path(ir::ida(&self.arena, field), true);
        let mut seen = HashSet::new();
        for id in self.glob_context_stack.iter().flatten().copied() {
            let glob = self.arena.glob(id);
            let root = glob.root.unwrap();
            if !seen.insert(root) {
                continue;
            }
            let (applied, from, to) = if self.glob_is_triple(id) {
                (glob, &from[1..], &to[1..])
            } else {
                (self.arena.glob(root), from.as_slice(), to.as_slice())
            };
            for set in [&applied.applied_fields, &applied.applied_edges]
                .into_iter()
                .flatten()
            {
                let mut keys = set.write();
                let inherited: Vec<_> = keys
                    .iter()
                    .filter_map(|key| {
                        let suffix = key.strip_prefix(from)?;
                        if !suffix.is_empty() {
                            let relative = suffix.strip_prefix(b".")?;
                            let first = relative.split(|&byte| byte == b'.').next();
                            // The base copy leaves its board groups behind.
                            if matches!(first, Some(b"layers" | b"scenarios" | b"steps")) {
                                return None;
                            }
                        }
                        Some([to, suffix].concat())
                    })
                    .collect();
                keys.extend(inherited);
            }
        }
    }

    pub(super) fn inherit_board(&mut self, field: NodeId) {
        match self.arena.board_kind(field) {
            "scenario" => {
                let base = self
                    .arena
                    .parent_board(field)
                    .and_then(|b| self.arena.map(b));
                self.overlay_board(base, field)
            }
            "step" => {
                let map = self.arena.parent_map(field).unwrap();
                let Node::Map(m) = self.arena.node(map) else {
                    unreachable!()
                };
                let fields = m.fields.as_ref().unwrap();
                if let Some(index) = fields.iter().position(|f| *f == field) {
                    // Go stepBase: the closest preceding step with a map, or
                    // else the containing board. A mapless step is no board.
                    let base = fields[..index]
                        .iter()
                        .rev()
                        .find_map(|&id| self.arena.map(id))
                        .or_else(|| {
                            self.arena
                                .parent_board(field)
                                .and_then(|b| self.arena.map(b))
                        });
                    self.overlay_board(base, field);
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_field_map(&mut self, field: NodeId) -> NodeId {
        if let Some(map) = self.arena.map(field) {
            return map;
        }
        let map = self.ensure_map(field);
        if let Some(base) = self.board_base(field) {
            self.overlay_board(Some(base), field);
        }
        self.arena.map(field).unwrap_or(map)
    }

    pub(super) fn enter_glob_step(&mut self, field: NodeId) {
        if self.arena.board_kind(field) == "step" {
            self.glob_steps.get_or_insert_default().insert(field);
        }
    }

    // An earlier step's values and connections are still being compiled.
    // Copy from it after this glob finishes applying.
    pub(super) fn awaits_glob_step_base(&mut self, field: NodeId) -> bool {
        let Some(entered) = &mut self.glob_steps else {
            return false;
        };
        if self.arena.map(field).is_some() || self.arena.board_kind(field) != "step" {
            return false;
        }
        let group = self.arena.parent_map(field).unwrap();
        let Node::Map(group) = self.arena.node(group) else {
            unreachable!();
        };
        let fields = group.fields.as_ref().unwrap();
        let index = fields.iter().position(|&id| id == field).unwrap();
        for &previous in fields[..index].iter().rev() {
            if entered.contains(&previous) {
                entered.insert(field);
                self.pending_step_copies.push(field);
                return true;
            }
            if self.arena.map(previous).is_some() {
                break;
            }
        }
        false
    }

    pub(super) fn board_base(&self, field: NodeId) -> Option<NodeId> {
        let group = self.arena.parent_map(field)?;
        if !self.is_board_group(group) {
            return None;
        }
        let parent_board = self.arena.parent_map(group)?;
        // A quoted wrapper can make a literal object look like a board to the
        // arena's structural classifier. Check the groups back to the root.
        let mut ancestor = parent_board;
        while !self.arena.root(ancestor) {
            let parent_group = self.arena.parent_map(ancestor)?;
            if !self.is_board_group(parent_group) {
                return None;
            }
            ancestor = self.arena.parent_map(parent_group)?;
        }
        match self.arena.board_kind(field) {
            "scenario" => {}
            "step" => {
                let Node::Map(group) = self.arena.node(group) else {
                    unreachable!()
                };
                let fields = group.fields.as_ref()?;
                let index = fields.iter().position(|&id| id == field)?;
                // Mapless steps contribute no base. Use the closest preceding
                // step with a map, or fall back to the containing board.
                if let Some(previous) = fields[..index]
                    .iter()
                    .rev()
                    .find_map(|&id| self.arena.map(id))
                {
                    return Some(previous);
                }
            }
            _ => return None,
        }
        Some(parent_board)
    }

    pub(super) fn overlay_classes(&mut self, map: NodeId) {
        let Some(classes) = self
            .arena
            .get_field_indexed(map, &[ast::raw_string_box("classes", true)])
        else {
            return;
        };
        if self.arena.map(classes).is_none() {
            return;
        }
        let Some(layers) = self
            .arena
            .get_field_indexed(map, &[ast::raw_string_box("layers", true)])
            .and_then(|f| self.arena.map(f))
        else {
            return;
        };
        let Node::Map(m) = self.arena.node(layers) else {
            unreachable!()
        };
        let fields = m.fields.clone().unwrap_or_default();
        for field in fields {
            if self.stopped() {
                return;
            }
            let Some(layer) = self.arena.map(field) else {
                continue;
            };
            if self.arena.primary(field).is_some() {
                continue;
            }
            if let Some(existing) = self
                .arena
                .get_field_indexed(layer, &[ast::raw_string_box("classes", true)])
            {
                if let Some(existing) = self.arena.map(existing) {
                    let source = self.arena.last_ref(field).unwrap().ast().unwrap();
                    if !self.reserve_variable_copy(&source, classes) {
                        return;
                    }
                    let base = self.arena.copy(classes, Some(layer));
                    self.require_warning_walk();
                    if !self.reserve_variable_copy(&source, existing) {
                        return;
                    }
                    self.arena
                        .overlay_map(self.arena.map(base).unwrap(), existing, true);
                    self.arena.delete_field(layer, &["classes".into()]);
                    self.arena.append_field(layer, base);
                }
            } else {
                let source = self.arena.last_ref(field).unwrap().ast().unwrap();
                if !self.reserve_variable_copy(&source, classes) {
                    return;
                }
                let copy = self.arena.copy(classes, Some(layer));
                self.require_warning_walk();
                self.arena.append_field(layer, copy)
            }
            self.overlay_classes(layer);
        }
    }
}
fn path_starts_with_double_glob(path: &ast::Shared<ast::KeyPath>) -> bool {
    let path = path.read();
    let Some(segments) = &path.path else {
        return false;
    };
    let Some(segment) = segments.get(0) else {
        return false;
    };
    let segment = segment.read();
    let Some(first) = segment.as_ref() else {
        return false;
    };
    let first = first.read();
    let Some(unquoted) = &first.unquoted_string else {
        return false;
    };
    unquoted.read().pattern.as_ref().is_some_and(|parts| {
        parts.len() == 3
            && parts
                .iter()
                .zip([b"*".as_slice(), b"", b"*"])
                .all(|(part, expected)| part.read().as_ref() == expected)
    })
}
/// d2ir recursesIntoBoards: `**` on a path, or on both ends of every edge.
fn recurses_into_boards(key: &ast::Key) -> bool {
    if let Some(path) = &key.key {
        return path_starts_with_double_glob(path);
    }
    let Some(edges) = &key.edges else {
        return false;
    };
    !edges.is_empty()
        && edges.iter().all(|slot| {
            let slot = slot.read();
            let Some(edge) = slot.as_ref() else {
                return false;
            };
            let edge = edge.read();
            edge.src.as_ref().is_some_and(path_starts_with_double_glob)
                && edge.dst.as_ref().is_some_and(path_starts_with_double_glob)
        })
}
/// d2compiler.boardLinkSyntax. Dotted board namespaces, `root`, and `_` are
/// checked; a URI that merely starts with that text is left alone.
pub(super) fn board_link_syntax(value: &[u8]) -> Result<(), String> {
    let text = String::from_utf8_lossy(value);
    let Some((head, _)) = text.split_once('.') else {
        return Ok(());
    };
    let head = head.trim();
    let board = matches!(
        head.to_ascii_lowercase().as_str(),
        "layers" | "scenarios" | "steps"
    );
    if !board && head != "root" && head != "_" {
        return Ok(());
    }
    let parsed = crate::parse_key(value);
    if parsed.is_ok() || text.chars().any(char::is_whitespace) {
        return parsed.map(|_| ()).map_err(|err| err.to_string());
    }
    let unescaped = super::import_urls::html_unescape(value);
    if let Ok(url) = super::import_urls::parse(&unescaped, false)
        && (!url.scheme.is_empty() || value.iter().any(|byte| matches!(byte, b'/' | b'?' | b'#')))
    {
        return Ok(());
    }
    Err(parsed.unwrap_err().to_string())
}
pub(super) enum BoardLinkDecision {
    Keep(String),
    DropSilent,
    DropWarn { source: String },
}
/// d2compiler.resolveBoardLink. `source` is set only for links compileLink rewrote.
pub(super) fn resolve_board_link(
    compiler: &Compiler,
    owner: NodeId,
    board_kind: &str,
    value: &str,
    source: Option<&str>,
    connection: bool,
) -> BoardLinkDecision {
    let Some(source) = source else {
        if connection || board_kind.is_empty() {
            return BoardLinkDecision::Keep(value.to_owned());
        }
        let Ok(key) = crate::parse_key(value.as_bytes()) else {
            return BoardLinkDecision::Keep(value.to_owned());
        };
        let Some(name) = single_unquoted_component(&key) else {
            return BoardLinkDecision::Keep(value.to_owned());
        };
        let Some(parent) = parent_board_map(compiler, owner) else {
            return BoardLinkDecision::Keep(value.to_owned());
        };
        if lookup_link_board(compiler, parent, &[board_kind.to_owned(), name]).is_none() {
            return BoardLinkDecision::Keep(value.to_owned());
        }
        return BoardLinkDecision::DropWarn {
            source: value.to_owned(),
        };
    };
    if let Ok(key) = crate::parse_key(value.as_bytes())
        && key
            .string_ida()
            .as_ref()
            .is_some_and(|parts| parts.first().map(String::as_str) == Some("root"))
    {
        let rest = key.string_ida().unwrap_or_default();
        let rest = rest.get(1..).unwrap_or(&[]);
        if let Some(target) = lookup_link_board(compiler, document_root_map(compiler, owner), rest)
        {
            if target == owner {
                return BoardLinkDecision::DropSilent;
            }
            return BoardLinkDecision::Keep(value.to_owned());
        }
    }
    if !source.starts_with("_.")
        && source
            .bytes()
            .any(|byte| matches!(byte, b'/' | b'?' | b'#'))
        && !source.bytes().any(|byte| matches!(byte, b'"' | b'\''))
    {
        let unescaped = super::import_urls::html_unescape(source.as_bytes());
        if let Ok(url) = super::import_urls::parse(&unescaped, false)
            && url.scheme.is_empty()
            && url.host.is_empty()
            && !d2_rs_text::markdown::link_safety::is_dangerous_link(source.as_bytes())
        {
            return BoardLinkDecision::Keep(source.to_owned());
        }
    }
    BoardLinkDecision::DropWarn {
        source: source.to_owned(),
    }
}
pub(super) fn unresolved_board_link_message(
    source: &str,
    board_kind: &str,
    from: Option<&str>,
) -> String {
    let mut message = format!(
        "board link {} has no matching board",
        crate::parser::quote_input(source.as_bytes())
    );
    if let Some(expression) = from
        && expression.contains("${")
        && expression != source
    {
        message.push_str(" (from ");
        message.push_str(expression);
        message.push(')');
    }
    if !board_kind.is_empty() {
        let name = source.strip_prefix("_.").unwrap_or(source);
        if !name.contains('.') && name != "_" {
            message.push_str(&format!("; use _.{board_kind}.{name} for a sibling board"));
        }
    }
    message.push_str(&format!("; use ./{source} for a relative file"));
    message
}
pub(super) fn board_collection_kind(arena: &Arena, board: NodeId) -> &'static str {
    if arena.root(board) {
        return "";
    }
    let Some(field) = arena.parent_field(board) else {
        return "";
    };
    let Some(collection) = arena.parent_map(field) else {
        return "";
    };
    let Some(collection_field) = arena.parent_field(collection) else {
        return "";
    };
    let Node::Field(field) = arena.node(collection_field) else {
        return "";
    };
    if field.name.unquoted_string.is_none() {
        return "";
    }
    match go_lowercase(&field.name.scalar_bytes()).as_slice() {
        b"layers" => "layers",
        b"scenarios" => "scenarios",
        b"steps" => "steps",
        _ => "",
    }
}
fn single_unquoted_component(key: &ast::KeyPath) -> Option<String> {
    let path = key.path.as_ref()?;
    if path.len() != 1 {
        return None;
    }
    let slot = path.get(0)?;
    let slot = slot.read();
    let boxed = slot.as_ref()?;
    let string = boxed.read();
    string.unquoted_string.as_ref()?;
    Some(string.scalar_string())
}
fn parent_board_map(compiler: &Compiler, board: NodeId) -> Option<NodeId> {
    if compiler.arena.root(board) {
        return None;
    }
    let field = compiler.arena.parent_field(board)?;
    let collection = compiler.arena.parent_map(field)?;
    let collection_field = compiler.arena.parent_field(collection)?;
    compiler.arena.parent_map(collection_field)
}
fn document_root_map(compiler: &Compiler, mut board: NodeId) -> NodeId {
    while !compiler.arena.root(board) {
        match compiler.arena.parent_map(board) {
            Some(parent) => board = parent,
            None => break,
        }
    }
    board
}
fn lookup_link_board(compiler: &Compiler, mut board: NodeId, path: &[String]) -> Option<NodeId> {
    let mut rest = path;
    while rest.len() >= 2 {
        let keyword = rest[0].to_ascii_lowercase();
        if !matches!(keyword.as_str(), "layers" | "scenarios" | "steps") {
            return None;
        }
        let container = unquoted_named_field(compiler, board, keyword.as_bytes())?;
        let container_map = compiler.arena.map(container)?;
        let Node::Map(map) = compiler.arena.node(container_map) else {
            return None;
        };
        let name = &rest[1];
        let child = map.fields.iter().flatten().copied().find(|&id| {
            matches!(compiler.arena.node(id), Node::Field(field) if field.name.scalar_string() == *name)
        })?;
        board = compiler.arena.map(child).unwrap_or(child);
        rest = &rest[2..];
    }
    rest.is_empty().then_some(board)
}
fn unquoted_named_field(compiler: &Compiler, map: NodeId, name: &[u8]) -> Option<NodeId> {
    let Node::Map(node) = compiler.arena.node(map) else {
        return None;
    };
    node.fields.iter().flatten().copied().find(|&id| {
        let Node::Field(field) = compiler.arena.node(id) else {
            return false;
        };
        field.name.unquoted_string.is_some() && go_lowercase(&field.name.scalar_bytes()) == name
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nil_base_walk_checks_context_even_after_a_budget_halt() {
        for cancelled in [false, true] {
            let parsed = crate::parse("", b"a: { x }", None);
            let (mut compiler, root) =
                crate::compiler::compile_ir(ast::Shared::new(parsed.map)).unwrap();
            let field = compiler
                .arena
                .get_field(root, &[ast::raw_string_box("a", true)])
                .unwrap();
            compiler.halted = true;
            compiler.context = Some(Box::new(move || {
                cancelled.then_some(d2_rs_core::LayoutError::Cancelled)
            }));
            compiler.overlay_board(None, field);
            if cancelled {
                assert!(!compiler.nil_board_base);
                assert!(matches!(
                    compiler.context_error,
                    Some(d2_rs_core::LayoutError::Cancelled)
                ));
            } else {
                assert!(compiler.nil_board_base);
            }
        }
    }
}
