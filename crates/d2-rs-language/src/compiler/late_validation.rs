// SPDX-License-Identifier: MPL-2.0
//! Unmeasured object state for compileBoard's late validation passes.
//! Mirrors compileMap/EnsureChild creation order, not measured layout order.
use super::{Compiler, edge_creation::error, graph, keyword};
use d2_rs_core::{
    ast::{self, Child, Node as _, Shared, StringBox, keywords::*},
    ir::{Node, NodeId, equal_fold, go_lowercase},
};
use std::collections::{HashMap, HashSet};
// d2graph/grid_diagram.go: each dimension and the product bound empty cells too.
pub(super) use d2_rs_core::grid::MAX_GRID_DIMENSION;
#[derive(Default)]
struct Object {
    parent: Option<usize>,
    id: Vec<u8>,
    /// Unquoted path component. AbsID skips formatted quotes; label can be overwritten.
    name: Vec<u8>,
    children: Vec<usize>,
    children_by_id: HashMap<Vec<u8>, usize>,
    alive: bool,
    label: Vec<u8>,
    label_key: Option<Shared<ast::Key>>,
    language: String,
    shape: Vec<u8>,
    shape_key: Option<Shared<ast::Key>>,
    branched: bool,
    glob: bool,
    direction: Option<NodeId>,
    width: Option<NodeId>,
    height: Option<NodeId>,
    link: bool,
    tooltip: Option<Vec<u8>>,
    source_arrowhead: Option<usize>,
    target_arrowhead: Option<usize>,
    near: Option<(Child, ast::KeyPath)>,
    grid_rows: Option<i64>,
    grid_columns: Option<i64>,
    grid_rows_key: Option<Shared<ast::Key>>,
    grid_columns_key: Option<Shared<ast::Key>>,
    top: Option<Shared<ast::Key>>,
    left: Option<Shared<ast::Key>>,
}
struct Connection {
    source: usize,
    target: usize,
    origin: NodeId,
}
pub(super) struct Board<'a> {
    compiler: &'a Compiler,
    classes: Option<NodeId>,
    objects: Vec<Object>,
    edges: Vec<Connection>,
    active: HashSet<NodeId>,
    gap_fields: Option<HashMap<usize, [Option<NodeId>; 3]>>,
}

pub(super) type HierarchyOrder = Vec<(Vec<u8>, Vec<Vec<u8>>)>;
pub(super) const GAP_NAMES: [&str; 3] = ["grid-gap", "horizontal-gap", "vertical-gap"];

pub(super) fn validate(
    compiler: &Compiler,
    root: NodeId,
    retain_hierarchy: bool,
) -> (Vec<ast::Error>, Vec<ast::Error>, Option<HierarchyOrder>) {
    let mut board = Board::new(compiler, root);
    board.compile_map(0, root);
    // compileSequenceDiagrams reads shapes before setDefaultShapes. An empty
    // span must stay empty here; filling rectangle would make it an event.
    let placement = board.sequence_placement();
    for id in 1..board.objects.len() {
        if board.objects[id].alive && board.objects[id].shape.is_empty() {
            board.objects[id].shape = if board.sequence(id).is_some() {
                b"rectangle".to_vec()
            } else {
                match board.objects[id].language.as_str() {
                    "markdown" | "latex" => b"text".to_vec(),
                    "" => b"rectangle".to_vec(),
                    _ => b"code".to_vec(),
                }
            };
        }
    }
    let mut errors = Vec::new();
    board.labels(&mut errors);
    board.near(&mut errors);
    board.edge_boundaries(&mut errors);
    board.positions(&mut errors);
    let hierarchy = retain_hierarchy.then(|| board.hierarchy_order());
    (placement, errors, hierarchy)
}
/// Child arrays retain EnsureChild allocation order. Public Compile sorts the
/// graph's object slice by AST afterward, but never sorts these child arrays.
pub(super) fn hierarchy_order(compiler: &Compiler, root: NodeId) -> HierarchyOrder {
    let mut board = Board::new(compiler, root);
    board.compile_map(0, root);
    board.hierarchy_order()
}

fn edge_label_position(value: &str) -> bool {
    matches!(
        value,
        "outside-top-left"
            | "outside-top-center"
            | "outside-top-right"
            | "center-left"
            | "center-center"
            | "center-right"
            | "outside-bottom-left"
            | "outside-bottom-center"
            | "outside-bottom-right"
    )
}

impl<'a> Board<'a> {
    fn hierarchy_order(&self) -> HierarchyOrder {
        self.objects
            .iter()
            .enumerate()
            .filter(|(id, obj)| *id == 0 || obj.alive)
            .map(|(id, obj)| {
                (
                    self.abs_id(id),
                    obj.children
                        .iter()
                        .map(|child| self.abs_id(*child))
                        .collect(),
                )
            })
            .collect()
    }

    // compileBoard validates capacity after compileMap and before validateKeys.
    // Rejected dimensions never become attributes, so they cannot produce a
    // second, less specific capacity error. Report at the later attribute key.
    pub(super) fn grid_dimensions(&self) -> Vec<ast::Error> {
        let mut errors = Vec::new();
        for (id, obj) in self.objects.iter().enumerate() {
            if id != 0 && !obj.alive {
                continue;
            }
            let (Some(rows), Some(columns)) = (obj.grid_rows, obj.grid_columns) else {
                continue;
            };
            let Err(message) = d2_rs_core::grid::grid_capacity(rows, columns) else {
                continue;
            };
            let (Some(rows_key), Some(columns_key)) = (&obj.grid_rows_key, &obj.grid_columns_key)
            else {
                continue;
            };
            let key = if columns_key.read().range.before(&rows_key.read().range) {
                rows_key
            } else {
                columns_key
            };
            errors.push(error(&Child::Key(key.clone()), message));
        }
        errors
    }
    // compileSequenceDiagrams placement and message checks. Numbering and
    // label.near stay on the export path; this pass only emits the sentences.
    fn sequence_placement(&self) -> Vec<ast::Error> {
        let mut errors = Vec::new();
        let has_v2 = self
            .objects
            .iter()
            .any(|object| object.shape.as_slice() == b"sequence-diagram");
        for id in 0..self.objects.len() {
            if id != 0 && !self.objects[id].alive {
                continue;
            }
            match self.objects[id].shape.as_slice() {
                b"sequence-diagram" => self.sequence_direction(id, &mut errors),
                b"edge-group" => self.edge_group_checks(id, &mut errors),
                b"sequence-diagram-checkpoint" => self.checkpoint_checks(id, &mut errors),
                b"actor-group" => {
                    if !self.actor_group_inside(id) {
                        self.push_shape(
                            id,
                            "actor-group must be inside a sequence-diagram or another actor-group",
                            &mut errors,
                        );
                    }
                }
                b"actor" if !self.is_repeat(id) => {
                    self.push_shape(
                        id,
                        "shape actor must be a descendant of a sequence-diagram actor",
                        &mut errors,
                    );
                }
                _ => {}
            }
            if has_v2 && self.sequence_child_forbidden(id) {
                self.push_shape(
                    id,
                    "sequence diagram notes, events, and repeated actors cannot have children",
                    &mut errors,
                );
            }
        }
        if has_v2 {
            self.sequence_messages(&mut errors);
        }
        errors
    }
    fn sequence_direction(&self, id: usize, errors: &mut Vec<ast::Error>) {
        let Some(field) = self.objects[id].direction else {
            return;
        };
        if self.scalar_lower(field) != "down" {
            self.push_field_key(
                field,
                "sequence-diagram lays out messages from top to bottom; direction must be down",
                errors,
            );
        }
    }
    fn edge_group_checks(&self, id: usize, errors: &mut Vec<ast::Error>) {
        if let Some(field) = self.objects[id].width {
            self.push_field_key(
                field,
                "edge-group width is determined by its participants",
                errors,
            );
        }
        if !self.edge_group_inside(id) {
            self.push_shape(
                id,
                "edge-group must be inside a sequence-diagram or another edge-group",
                errors,
            );
        }
    }
    fn checkpoint_checks(&self, id: usize, errors: &mut Vec<ast::Error>) {
        if !self.checkpoint_inside(id) {
            self.push_shape(
                id,
                "sequence-diagram-checkpoint must be inside a sequence-diagram, frame, or branch",
                errors,
            );
        }
        if self.has_alive_child(id) {
            self.push_shape(
                id,
                "sequence-diagram-checkpoint cannot have children",
                errors,
            );
        }
        if let Some((source, _)) = &self.objects[id].near {
            errors.push(error(
                source,
                "sequence-diagram-checkpoint is positioned by its declaration on the timeline",
            ));
        }
    }
    fn sequence_messages(&self, errors: &mut Vec<ast::Error>) {
        for edge in &self.edges {
            let src_diagram = self.outer_diagram(edge.source);
            let dst_diagram = self.outer_diagram(edge.target);
            let src_v2 = src_diagram.is_some_and(|diagram| self.is_v2(diagram));
            let dst_v2 = dst_diagram.is_some_and(|diagram| self.is_v2(diagram));
            if !src_v2 && !dst_v2 {
                continue;
            }
            if src_diagram != dst_diagram {
                for endpoint in [edge.source, edge.target] {
                    if self.outer_is_v2(endpoint) && !self.is_actor(endpoint) {
                        let id = self.participant_id(endpoint);
                        self.push_edge(
                            edge.origin,
                            format!(
                                "external sequence connections must attach to a participant header; {id} is not a participant"
                            ),
                            errors,
                        );
                        break;
                    }
                }
                continue;
            }
            if (!self.is_actor(edge.source) && !self.is_span(edge.source))
                || (!self.is_actor(edge.target) && !self.is_span(edge.target))
            {
                self.push_edge(
                    edge.origin,
                    "sequence diagram messages can only connect actors or spans",
                    errors,
                );
                continue;
            }
            self.sequence_label_near(edge.origin, errors);
        }
    }
    fn sequence_label_near(&self, edge: NodeId, errors: &mut Vec<ast::Error>) {
        let Some(field) = self.edge_label_near(edge) else {
            return;
        };
        let Some(value) = self.near_scalar(field) else {
            return;
        };
        // compileNear already rejected values outside LabelPositions. Only a
        // position that is not an edge position gets the sequence sentence.
        if ast::keywords::label_position(&value).is_none() || edge_label_position(&value) {
            return;
        }
        self.push_field_key(
            field,
            "sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
            errors,
        );
    }
    fn edge_label_near(&self, edge: NodeId) -> Option<NodeId> {
        let Node::Edge(node) = self.compiler.arena.node(edge) else {
            return None;
        };
        let map = node.map?;
        let root = self.compiler.arena.root_map(map);
        let mut found = None;
        for event in
            graph::class_applications_at_root(self.compiler, edge, root, true, &mut |_| true)
        {
            if let graph::ClassApplication::Map { map, .. } = event
                && let Some(near) = self.label_near_field(map)
            {
                found = Some(near);
            }
        }
        if let Some(near) = self.label_near_field(map) {
            found = Some(near);
        }
        found
    }
    fn label_near_field(&self, map: NodeId) -> Option<NodeId> {
        let field = self.compiler.graph_field(map, &["label", "near"])?;
        self.near_scalar(field).map(|_| field)
    }
    fn near_scalar(&self, field: NodeId) -> Option<String> {
        let primary = self.compiler.arena.primary(field)?;
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return None;
        };
        if matches!(scalar.value.unbox(), Some(ast::Child::Null(_))) {
            return None;
        }
        Some(String::from_utf8(scalar.value.scalar_bytes()).unwrap_or_default())
    }
    fn push_shape(&self, id: usize, message: &str, errors: &mut Vec<ast::Error>) {
        self.push_key(&self.objects[id].shape_key, message, errors);
    }
    fn push_field_key(&self, field: NodeId, message: &str, errors: &mut Vec<ast::Error>) {
        self.push_key(
            &self.compiler.arena.last_primary_key(field),
            message,
            errors,
        );
    }
    fn push_key(
        &self,
        key: &Option<Shared<ast::Key>>,
        message: &str,
        errors: &mut Vec<ast::Error>,
    ) {
        if let Some(key) = key {
            errors.push(error(&Child::Key(key.clone()), message));
        }
    }
    fn push_edge(&self, edge: NodeId, message: impl Into<String>, errors: &mut Vec<ast::Error>) {
        if let Some(node) = self
            .compiler
            .arena
            .last_ref(edge)
            .and_then(|reference| reference.ast())
        {
            errors.push(error(&node, message));
        }
    }
    fn scalar_lower(&self, field: NodeId) -> String {
        let Some(primary) = self.compiler.arena.primary(field) else {
            return String::new();
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return String::new();
        };
        String::from_utf8(go_lowercase(&scalar.value.scalar_bytes())).unwrap_or_default()
    }
    fn has_alive_child(&self, id: usize) -> bool {
        self.objects[id]
            .children
            .iter()
            .any(|child| self.objects[*child].alive)
    }
    fn is_v2(&self, id: usize) -> bool {
        self.objects[id].shape.as_slice() == b"sequence-diagram"
    }
    fn is_any_sequence(&self, id: usize) -> bool {
        matches!(
            self.objects[id].shape.as_slice(),
            b"sequence-diagram" | b"sequence_diagram"
        )
    }
    fn is_edge_group(&self, id: usize) -> bool {
        self.objects[id].shape.as_slice() == b"edge-group"
    }
    fn is_checkpoint(&self, id: usize) -> bool {
        self.objects[id].shape.as_slice() == b"sequence-diagram-checkpoint"
    }
    fn is_branch(&self, id: usize) -> bool {
        self.objects[id]
            .parent
            .is_some_and(|parent| self.is_edge_group(parent) && self.objects[parent].branched)
    }
    fn outer_diagram(&self, id: usize) -> Option<usize> {
        let mut current = self.objects.get(id)?.parent?;
        loop {
            if self.is_any_sequence(current) {
                return Some(current);
            }
            current = self.objects.get(current)?.parent?;
        }
    }
    fn outer_is_v2(&self, id: usize) -> bool {
        self.outer_diagram(id)
            .is_some_and(|diagram| self.is_v2(diagram))
    }
    fn hoist_target(&self, id: usize) -> Option<usize> {
        self.outer_diagram(id)
            .filter(|diagram| self.is_v2(*diagram))
    }
    // preprocessSequenceDiagram hoists non-group, non-checkpoint children of a
    // v2 edge-group or branch onto the diagram. Placement sees that parent.
    fn hoisted(&self, id: usize) -> bool {
        if self.is_edge_group(id) || self.is_checkpoint(id) || self.is_branch(id) {
            return false;
        }
        let Some(parent) = self.objects[id].parent else {
            return false;
        };
        (self.is_edge_group(parent) || self.is_branch(parent)) && self.hoist_target(id).is_some()
    }
    fn graph_parent(&self, id: usize) -> Option<usize> {
        let parent = self.objects.get(id)?.parent?;
        if self.hoisted(id) {
            return self.hoist_target(id);
        }
        Some(parent)
    }
    fn is_group(&self, id: usize) -> bool {
        self.is_edge_group(id) && self.outer_is_v2(id)
    }
    fn is_actor_group(&self, id: usize) -> bool {
        self.objects[id].shape.as_slice() == b"actor-group" && self.outer_is_v2(id)
    }
    fn is_actor(&self, id: usize) -> bool {
        let Some(parent) = self.graph_parent(id) else {
            return false;
        };
        (self.is_v2(parent) || self.is_actor_group(parent))
            && !self.is_edge_group(id)
            && self.objects[id].shape.as_slice() != b"actor-group"
            && !self.is_checkpoint(id)
    }
    fn actor_ancestor(&self, mut id: usize) -> Option<usize> {
        loop {
            if self.is_any_sequence(id) {
                return None;
            }
            if self.is_actor(id) {
                return Some(id);
            }
            id = self.graph_parent(id)?;
        }
    }
    fn is_span(&self, id: usize) -> bool {
        self.outer_is_v2(id)
            && !self.is_actor(id)
            && self.actor_ancestor(id).is_some()
            && self.objects[id].shape.is_empty()
    }
    fn is_note(&self, id: usize) -> bool {
        self.outer_is_v2(id)
            && !self.is_actor(id)
            && self.actor_ancestor(id).is_some()
            && self.shape(id, b"page")
    }
    fn is_repeat(&self, id: usize) -> bool {
        self.outer_is_v2(id)
            && !self.is_actor(id)
            && self.actor_ancestor(id).is_some()
            && self.shape(id, b"actor")
    }
    fn is_event(&self, id: usize) -> bool {
        if !self.outer_is_v2(id) || self.is_actor(id) || self.actor_ancestor(id).is_none() {
            return false;
        }
        let shape = self.objects[id].shape.as_slice();
        !shape.is_empty()
            && shape != b"page"
            && shape != b"actor"
            && shape != b"edge-group"
            && shape != b"actor-group"
            && shape != b"sequence-diagram-checkpoint"
    }
    fn sequence_child_forbidden(&self, id: usize) -> bool {
        self.has_alive_child(id) && (self.is_note(id) || self.is_event(id) || self.is_repeat(id))
    }
    fn edge_group_inside(&self, id: usize) -> bool {
        if !self.outer_is_v2(id) {
            return false;
        }
        let Some(parent) = self.graph_parent(id) else {
            return false;
        };
        self.is_v2(parent) || self.is_group(parent) || self.is_branch(parent)
    }
    fn checkpoint_inside(&self, id: usize) -> bool {
        let Some(parent) = self.graph_parent(id) else {
            return false;
        };
        self.is_v2(parent) || self.is_group(parent) || self.is_branch(parent)
    }
    fn actor_group_inside(&self, id: usize) -> bool {
        let Some(parent) = self.graph_parent(id) else {
            return false;
        };
        self.is_v2(parent) || self.is_actor_group(parent)
    }
    fn participant_id(&self, mut obj: usize) -> String {
        let mut parts = Vec::new();
        loop {
            if self.objects[obj].parent.is_none() {
                break;
            }
            parts.push(String::from_utf8_lossy(&self.objects[obj].name).into_owned());
            match self.graph_parent(obj) {
                Some(parent) if parent != obj => obj = parent,
                _ => break,
            }
        }
        parts.reverse();
        parts.join(".")
    }

    pub(super) fn new(compiler: &'a Compiler, root: NodeId) -> Self {
        let classes = compiler
            .graph_field(root, &["classes"])
            .and_then(|id| compiler.arena.map(id));
        Self {
            compiler,
            classes,
            objects: vec![Object::default()],
            edges: Vec::new(),
            active: HashSet::new(),
            gap_fields: None,
        }
    }

    /// Collect the final graph settings after class and object fields have
    /// been applied in compileMap order.
    pub(super) fn gap_settings(
        mut self,
        root: NodeId,
        mut visit: impl FnMut(&'static str, Shared<ast::Key>, bool),
    ) {
        self.gap_fields = Some(HashMap::new());
        self.compile_map(0, root);
        for (id, fields) in self.gap_fields.take().unwrap_or_default() {
            let obj = &self.objects[id];
            if id != 0 && !obj.alive {
                continue;
            }
            let container = obj.grid_rows.is_some() || obj.grid_columns.is_some() || self.is_v2(id);
            for (index, field) in fields.into_iter().enumerate() {
                let Some(key) = field.and_then(|field| self.compiler.arena.last_primary_key(field))
                else {
                    continue;
                };
                let used = container || (index == 2 && self.uses_sequence_vertical_gap(id));
                visit(GAP_NAMES[index], key, used);
            }
        }
    }

    fn uses_sequence_vertical_gap(&self, id: usize) -> bool {
        let mut child = id;
        while let Some(parent) = self.graph_parent(child) {
            if self.is_any_sequence(parent) {
                return self.is_v2(parent)
                    && !self.constant_near(child)
                    && (self.is_note(id)
                        || self.is_event(id)
                        || self.is_repeat(id)
                        || self.is_checkpoint(id)
                        || self.is_group(id)
                        || self.is_branch(id));
            }
            child = parent;
        }
        false
    }
    /// compileField/compileEdge materialize reference ScopeObj through
    /// Root.EnsureChild(BoardIDA), even before that scope's own field visit.
    pub(super) fn reference_scopes(&mut self, origin: NodeId) {
        let scopes = match self.compiler.arena.node(origin) {
            Node::Field(node) => node
                .references
                .iter()
                .flatten()
                .filter_map(|r| r.read().context.as_ref().and_then(|c| c.read().scope_map))
                .collect::<Vec<_>>(),
            Node::Edge(node) => node
                .references
                .iter()
                .flatten()
                .filter_map(|r| r.read().context.as_ref().and_then(|c| c.read().scope_map))
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        for scope in scopes {
            if self.compiler.arena.is_var(scope) {
                continue;
            }
            if let Some(parts) = crate::ir::board_ida(&self.compiler.arena, scope) {
                let mut obj = 0;
                for part in parts {
                    obj = self.ensure(obj, &ast::ValueBox::from_child(part).string_box());
                }
            }
        }
    }
    pub(super) fn child(&mut self, parent: usize, field: NodeId) -> usize {
        let Node::Field(field) = self.compiler.arena.node(field) else {
            unreachable!()
        };
        self.ensure(parent, &field.name.clone())
    }
    /// validateKey uses HasChild with ScalarString, whereas EnsureChild stores
    /// formatted key IDs. Escaped and quoted names do not always resolve here.
    pub(super) fn validation_child(&self, parent: usize, field: NodeId) -> Option<usize> {
        let Node::Field(field) = self.compiler.arena.node(field) else {
            return None;
        };
        let name = field.name.scalar_string();
        if name != "style" && is_reserved_keyword(&name) {
            return Some(parent);
        }
        self.objects[parent]
            .children_by_id
            .get(&go_lowercase(name.as_bytes()))
            .copied()
    }
    pub(super) fn validation_attributes(
        &self,
        object: usize,
    ) -> (String, Option<NodeId>, Option<NodeId>) {
        let obj = &self.objects[object];
        let shape = if obj.shape.is_empty() && object != 0 {
            if self.sequence(object).is_some() {
                "rectangle".into()
            } else {
                match obj.language.as_str() {
                    "markdown" | "latex" => "text".into(),
                    "" => "rectangle".into(),
                    _ => "code".into(),
                }
            }
        } else {
            String::from_utf8_lossy(&obj.shape).into_owned()
        };
        (shape, obj.width, obj.height)
    }
    pub(super) fn set_label(&mut self, obj: usize, field: NodeId) {
        self.label(obj, field);
    }
    pub(super) fn set_shape(&mut self, obj: usize, field: NodeId) {
        self.reserved(obj, field, "shape");
    }
    pub(super) fn finish_fields(&mut self, obj: usize) {
        if matches!(self.objects[obj].shape.as_slice(), b"class" | b"sql_table") {
            let children = std::mem::take(&mut self.objects[obj].children);
            self.objects[obj].children_by_id.clear();
            for child in children {
                self.objects[child].alive = false;
            }
        }
    }
    pub(super) fn edge_attributes(&mut self, field: NodeId) -> usize {
        let obj = self.objects.len();
        self.objects.push(Object::default());
        self.label(obj, field);
        obj
    }
    pub(super) fn arrowhead_attributes(
        &mut self,
        edge: usize,
        field: NodeId,
        source: bool,
    ) -> usize {
        let prior = if source {
            self.objects[edge].source_arrowhead
        } else {
            self.objects[edge].target_arrowhead
        };
        let obj = prior.unwrap_or_else(|| {
            let obj = self.objects.len();
            self.objects.push(Object::default());
            if source {
                self.objects[edge].source_arrowhead = Some(obj)
            } else {
                self.objects[edge].target_arrowhead = Some(obj)
            }
            obj
        });
        self.label(obj, field);
        obj
    }
    /// Called only after compileReserved's successful scalar path and nested
    /// position/icon-style work. The reported AST is the current scalar.
    pub(super) fn security(&mut self, obj: usize, field: NodeId, name: &str) -> Vec<ast::Error> {
        let Some(primary) = self.compiler.arena.primary(field) else {
            return Vec::new();
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return Vec::new();
        };
        let bytes = scalar.value.scalar_bytes();
        let node = scalar.value.unbox().expect("reserved scalar AST");
        self.reserved(obj, field, name);
        match name {
            "link" => self.objects[obj].link = true,
            "tooltip" => self.objects[obj].tooltip = Some(bytes),
            _ => {}
        }
        let attrs = &self.objects[obj];
        let mut errors = Vec::new();
        if attrs.link {
            if super::import_urls::parse(&attrs.label, true).is_ok_and(|url| url.has_host) {
                errors.push(error(
                    &node,
                    "Label cannot be set to URL when link is also set (for security)",
                ));
            }
            if attrs.tooltip.as_ref().is_some_and(|text| {
                super::import_urls::parse(text, true).is_ok_and(|url| url.has_host)
            }) {
                errors.push(error(
                    &node,
                    "Tooltip cannot be set to URL when link is also set (for security)",
                ));
            }
        }
        errors
    }

    fn fields(&self, map: NodeId) -> Vec<NodeId> {
        match self.compiler.arena.node(map) {
            Node::Map(m) => m.fields.clone().unwrap_or_default(),
            _ => Vec::new(),
        }
    }
    fn shape(&self, id: usize, name: &[u8]) -> bool {
        equal_fold(&self.objects[id].shape, name)
    }
    fn sequence(&self, mut id: usize) -> Option<usize> {
        while let Some(parent) = self.objects[id].parent {
            if self.objects[parent].shape == b"sequence_diagram" {
                return Some(parent);
            }
            id = parent;
        }
        None
    }
    pub(super) fn connection_in_sequence_v2(&self, source: usize) -> bool {
        // edge.Src.IsSequenceDiagramV2, else the nearest outer sequence
        // diagram. A v1 sequence_diagram stops the walk.
        if self
            .objects
            .get(source)
            .is_some_and(|object| object.shape.as_slice() == b"sequence-diagram")
        {
            return true;
        }
        let mut id = source;
        while let Some(parent) = self.objects.get(id).and_then(|object| object.parent) {
            id = parent;
            let Some(object) = self.objects.get(id) else {
                return false;
            };
            if object.shape.as_slice() == b"sequence-diagram" {
                return true;
            }
            if object.shape.as_slice() == b"sequence_diagram" {
                return false;
            }
        }
        false
    }
    fn descendant(&self, mut id: usize, ancestor: usize) -> bool {
        loop {
            if id == ancestor {
                return true;
            }
            let Some(parent) = self.objects[id].parent else {
                return false;
            };
            id = parent;
        }
    }
    fn grid(&self, id: usize) -> bool {
        self.objects[id].grid_rows.is_some() || self.objects[id].grid_columns.is_some()
    }
    fn in_grid(&self, id: usize) -> bool {
        // ClosestGridCell reports the object whose parent is a grid, not the grid itself.
        let mut parent = self.objects[id].parent;
        while let Some(current) = parent {
            if self.grid(current) {
                return true;
            }
            parent = self.objects[current].parent;
        }
        false
    }
    fn ensure(&mut self, mut parent: usize, name: &StringBox) -> usize {
        let bytes = name.scalar_bytes();
        if let Some(seq) = self.sequence(parent) {
            for &child in &self.objects[seq].children {
                if self.objects[child].id == bytes {
                    if self.objects[parent].id != bytes {
                        parent = seq;
                    }
                    break;
                }
            }
        }
        if name.unquoted_string.is_some() {
            if bytes == b"_" {
                return self.objects[parent]
                    .parent
                    .expect("IR resolved root underscore");
            }
            if bytes != b"style" && is_reserved_keyword(&name.scalar_string()) {
                return parent;
            }
        }
        let id = graph::object_id(name);
        let lower = go_lowercase(&id);
        if let Some(child) = self.objects[parent].children_by_id.get(&lower) {
            return *child;
        }
        let child = self.objects.len();
        self.objects.push(Object {
            parent: Some(parent),
            id,
            name: bytes.clone(),
            label: bytes,
            alive: true,
            ..Default::default()
        });
        self.objects[parent].children.push(child);
        self.objects[parent].children_by_id.insert(lower, child);
        child
    }
    fn label(&mut self, obj: usize, field: NodeId) {
        let Some(primary) = self.compiler.arena.primary(field) else {
            return;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return;
        };
        self.objects[obj].label = scalar.value.scalar_bytes();
        self.objects[obj].label_key = self.compiler.arena.last_primary_key(field);
        if let Some(block) = &scalar.value.block_string {
            self.objects[obj].language = graph::normalize_language(&block.read().tag);
        }
    }
    fn reserved(&mut self, obj: usize, field: NodeId, name: &str) {
        let Some(primary) = self.compiler.arena.primary(field) else {
            return;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return;
        };
        let bytes = scalar.value.scalar_bytes();
        match name {
            "label" => self.label(obj, field),
            "width" => self.objects[obj].width = Some(field),
            "height" => self.objects[obj].height = Some(field),
            "shape" => {
                let lower = super::graph::canonical_internal_shape(&bytes);
                if super::arrowhead_validation::valid_shape(&lower) {
                    self.objects[obj].shape = lower;
                    self.objects[obj].shape_key = self.compiler.arena.last_primary_key(field);
                    self.objects[obj].branched =
                        super::graph::shape_field_branched(self.compiler, field);
                    if self.shape(obj, b"code") {
                        self.objects[obj].language = "text".into();
                    }
                }
            }
            "direction" => {
                let value = String::from_utf8(go_lowercase(&bytes)).unwrap_or_default();
                if matches!(value.as_str(), "up" | "down" | "right" | "left") {
                    self.objects[obj].direction = Some(field);
                }
            }
            "near" => {
                if let Ok(mut key) = crate::parse_key(&bytes) {
                    let source = scalar.value.unbox().expect("near scalar AST");
                    key.range = source.range();
                    self.objects[obj].near = Some((source, key));
                }
            }
            "grid-rows" | "grid-columns" => {
                if let Ok(value) = scalar.value.scalar_string().parse::<i64>()
                    && (1..=MAX_GRID_DIMENSION).contains(&value)
                {
                    if name == "grid-rows" {
                        self.objects[obj].grid_rows = Some(value);
                        self.objects[obj].grid_rows_key =
                            self.compiler.arena.last_primary_key(field);
                    } else {
                        self.objects[obj].grid_columns = Some(value);
                        self.objects[obj].grid_columns_key =
                            self.compiler.arena.last_primary_key(field);
                    }
                }
            }
            "grid-gap" | "horizontal-gap" | "vertical-gap" => {
                if let Some(fields) = &mut self.gap_fields
                    && let Some(index) = GAP_NAMES.iter().position(|gap| *gap == name)
                {
                    fields.entry(obj).or_default()[index] = Some(field);
                }
            }
            "top" | "left" if scalar.value.scalar_string().parse::<i64>().is_ok() => {
                if name == "top" {
                    self.objects[obj].top = self.compiler.arena.last_primary_key(field)
                } else {
                    self.objects[obj].left = self.compiler.arena.last_primary_key(field)
                }
            }
            _ => {}
        }
    }
    fn compile_map(&mut self, obj: usize, map: NodeId) {
        // Preserve compileMap's class -> shape -> fields -> edges order,
        // including active-class unwinding and post-child reference updates.
        enum Frame {
            Enter(usize, NodeId),
            Classes(usize, NodeId, std::vec::IntoIter<Vec<u8>>),
            EndClass(NodeId),
            BeginFields(usize, NodeId),
            Fields(usize, NodeId, std::vec::IntoIter<NodeId>),
            AfterField(usize, NodeId),
            EndMap(usize, NodeId),
        }
        let mut frames = vec![Frame::Enter(obj, map)];
        while let Some(frame) = frames.pop() {
            match frame {
                Frame::Enter(obj, map) => {
                    if let Some((_, names, _)) = graph::class_names(self.compiler, map) {
                        frames.push(Frame::Classes(obj, map, names.into_iter()));
                    } else {
                        frames.push(Frame::BeginFields(obj, map));
                    }
                }
                Frame::Classes(obj, map, mut names) => {
                    let Some(name) = names.next() else {
                        frames.push(Frame::BeginFields(obj, map));
                        continue;
                    };
                    frames.push(Frame::Classes(obj, map, names));
                    let class = self
                        .classes
                        .and_then(|catalog| {
                            // The immutable lowering session has already resolved
                            // these class names. Reuse its ordered field lookup;
                            // retain the byte-aware path for non-UTF8 names.
                            match std::str::from_utf8(&name) {
                                Ok(name) => self.compiler.graph_field(catalog, &[name]),
                                Err(_) => self
                                    .compiler
                                    .arena
                                    .get_field(catalog, &[ast::raw_string_box(name, true)]),
                            }
                        })
                        .and_then(|field| self.compiler.arena.map(field));
                    if let Some(class) = class
                        && self.active.insert(class)
                    {
                        frames.push(Frame::EndClass(class));
                        frames.push(Frame::Enter(obj, class));
                    }
                }
                Frame::EndClass(class) => {
                    self.active.remove(&class);
                }
                Frame::BeginFields(obj, map) => {
                    if let Some(shape) = self.compiler.graph_field(map, &["shape"]) {
                        self.reserved(obj, shape, "shape");
                    }
                    frames.push(Frame::Fields(obj, map, self.fields(map).into_iter()));
                }
                Frame::Fields(obj, map, mut fields) => {
                    let Some(field) = fields.next() else {
                        frames.push(Frame::EndMap(obj, map));
                        continue;
                    };
                    frames.push(Frame::Fields(obj, map, fields));
                    let Node::Field(node) = self.compiler.arena.node(field) else {
                        continue;
                    };
                    if let Some(name) = keyword(&node.name) {
                        if !matches!(name, "shape" | "vars")
                            && SIMPLE_RESERVED_KEYWORDS.contains(&name)
                        {
                            self.reserved(obj, field, name);
                        }
                        continue;
                    }
                    if self.objects[obj].parent.is_some_and(|parent| {
                        self.shape(parent, b"class") || self.shape(parent, b"sql_table")
                    }) {
                        continue;
                    }
                    let name = node.name.clone();
                    let child = self.ensure(obj, &name);
                    if self
                        .compiler
                        .arena
                        .last_primary_key(field)
                        .is_some_and(|key| key.read().has_glob())
                    {
                        self.objects[child].glob = true;
                    }
                    self.label(child, field);
                    frames.push(Frame::AfterField(child, field));
                    if let Some(map) = self.compiler.arena.map(field) {
                        frames.push(Frame::Enter(child, map));
                    }
                }
                Frame::AfterField(child, field) => {
                    if self.objects[child].label_key.is_none() {
                        self.objects[child].label_key = self.compiler.arena.last_primary_key(field);
                    }
                    self.reference_scopes(field);
                }
                Frame::EndMap(obj, map) => {
                    let is_class = self.classes.is_some_and(|catalog| {
                        self.fields(catalog)
                            .into_iter()
                            .any(|field| self.compiler.arena.map(field) == Some(map))
                    });
                    if is_class {
                        continue;
                    }
                    // compileClass/compileSQLTable remove immediate row objects,not their
                    // allocation or their parent pointers. Later lookups see no children.
                    self.finish_fields(obj);
                    let edges = match self.compiler.arena.node(map) {
                        Node::Map(map) => map.edges.clone().unwrap_or_default(),
                        _ => Vec::new(),
                    };
                    for edge in edges {
                        if let Some((source, target)) = self.connect_nodes(obj, edge) {
                            self.edges.push(Connection {
                                source,
                                target,
                                origin: edge,
                            });
                            self.reference_scopes(edge);
                        }
                    }
                }
            }
        }
    }
    pub(super) fn connect_nodes(&mut self, obj: usize, edge: NodeId) -> Option<(usize, usize)> {
        let Node::Edge(node) = self.compiler.arena.node(edge) else {
            return None;
        };
        let Some(id) = &node.id else { return None };
        let id = id.read();
        let (Some(src), Some(dst)) = (&id.src_path, &id.dst_path) else {
            return None;
        };
        let strings = |path: &[Option<Child>]| -> Option<Vec<StringBox>> {
            path.iter()
                .map(|node| match node.as_ref()? {
                    Child::Unquoted(n) => Some(StringBox {
                        unquoted_string: Some(n.clone()),
                        ..Default::default()
                    }),
                    Child::DoubleQuoted(n) => Some(StringBox {
                        double_quoted_string: Some(n.clone()),
                        ..Default::default()
                    }),
                    Child::SingleQuoted(n) => Some(StringBox {
                        single_quoted_string: Some(n.clone()),
                        ..Default::default()
                    }),
                    _ => None,
                })
                .collect()
        };
        let (Some(src), Some(dst)) = (strings(src), strings(dst)) else {
            return None;
        };
        if src.iter().chain(&dst).any(|name| {
            name.unquoted_string.is_some() && is_reserved_keyword(&name.scalar_string())
        }) {
            return None;
        }
        Some((self.endpoint(obj, &src), self.endpoint(obj, &dst)))
    }
    fn endpoint(&mut self, mut obj: usize, path: &[StringBox]) -> usize {
        for name in path {
            if matches!(self.objects[obj].shape.as_slice(), b"class" | b"sql_table") {
                return obj;
            }
            obj = self.ensure(obj, name);
        }
        obj
    }
    fn parts(key: &ast::KeyPath) -> Vec<Vec<u8>> {
        crate::format::key_path(key).expect("parsed near components")
    }
    fn lookup(&self, parts: &[Vec<u8>]) -> Option<usize> {
        let mut obj = 0;
        for (i, part) in parts.iter().enumerate() {
            if i + 1 == parts.len()
                && part != b"style"
                && std::str::from_utf8(part)
                    .ok()
                    .is_some_and(is_reserved_keyword)
            {
                return Some(obj);
            }
            let lower = go_lowercase(part);
            obj = *self.objects[obj].children_by_id.get(&lower)?;
        }
        Some(obj)
    }
    fn constant(parts: &[Vec<u8>]) -> bool {
        parts
            .first()
            .is_some_and(|part| NEAR_CONSTANTS.iter().any(|value| part == value.as_bytes()))
    }
    fn constant_near(&self, obj: usize) -> bool {
        self.objects[obj].near.as_ref().is_some_and(|(_, key)| {
            let parts = Self::parts(key);
            self.lookup(&parts).is_none() && Self::constant(&parts)
        })
    }
    fn abs_id(&self, mut obj: usize) -> Vec<u8> {
        // d2graph.Object.AbsID joins ancestor IDs in root-to-child order.
        // Fill one buffer backwards rather than cloning each component on
        // every hierarchy comparison (especially costly for dotted paths).
        let mut length = 0;
        let mut current = obj;
        while let Some(parent) = self.objects[current].parent {
            length += self.objects[current].id.len();
            if self.objects[parent].parent.is_some() {
                length += 1;
            }
            current = parent;
        }
        let mut bytes = vec![0; length];
        let mut end = length;
        while let Some(parent) = self.objects[obj].parent {
            let id = &self.objects[obj].id;
            end -= id.len();
            bytes[end..end + id.len()].copy_from_slice(id);
            if self.objects[parent].parent.is_some() {
                end -= 1;
                bytes[end] = b'.';
            }
            obj = parent;
        }
        bytes
    }
    fn labels(&self, errors: &mut Vec<ast::Error>) {
        for object in self.objects.iter().skip(1).filter(|object| object.alive) {
            let message = if equal_fold(&object.shape, b"text")
                && object.language.is_empty()
                && String::from_utf8_lossy(&object.label).trim().is_empty()
            {
                Some("shape text must have a non-empty label")
            } else if equal_fold(&object.shape, b"sql_table") && object.label.contains(&b'\n') {
                Some("shape sql-table cannot have newlines in label")
            } else {
                None
            };
            if let Some(message) = message {
                let key = object
                    .label_key
                    .clone()
                    .expect("compiled object label map key");
                errors.push(error(&Child::Key(key), message));
            }
        }
    }
    fn near(&self, errors: &mut Vec<ast::Error>) {
        for (obj, object) in self
            .objects
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, object)| object.alive)
        {
            let Some((source, key)) = &object.near else {
                continue;
            };
            let parts = Self::parts(key);
            let message = if let Some(target) = self.lookup(&parts) {
                if self.descendant(obj, target) {
                    Some("near keys cannot be set to an ancestor")
                } else if self.descendant(target, obj) {
                    Some("near keys cannot be set to an descendant")
                } else if self.sequence(target).is_some() {
                    Some("near keys cannot be set to an object within sequence diagrams")
                } else if self.objects[target]
                    .near
                    .as_ref()
                    .is_some_and(|(_, key)| Self::constant(&Self::parts(key)))
                {
                    Some("near keys cannot be set to an object with a constant near key")
                } else if self.in_grid(target) {
                    Some(
                        "near keys cannot be set to descendants of special objects, like grid cells",
                    )
                } else {
                    None
                }
            } else if Self::constant(&parts) {
                (object.parent != Some(0))
                    .then_some("constant near keys can only be set on root level shapes")
            } else {
                let bytes = crate::format::format(&Child::KeyPath(Shared::new(key.clone())));
                errors.push(error(source,format!("near key {} must be the absolute path to a shape or one of the following constants: {}",crate::parser::quote_input(&bytes),NEAR_CONSTANTS.join(", "))));
                None
            };
            if let Some(message) = message {
                errors.push(error(source, message));
            }
        }
        self.edge_checks(errors, true);
    }
    fn edge_boundaries(&self, errors: &mut Vec<ast::Error>) {
        self.edge_checks(errors, false);
    }
    fn edge_checks(&self, errors: &mut Vec<ast::Error>, near: bool) {
        for edge in &self.edges {
            // validateEdges lets a non-sequence loop stay on its owner's boundary.
            if !near
                && edge.source == edge.target
                && self.objects[edge.source].shape != b"sequence_diagram"
            {
                continue;
            }
            let mut violation = None;
            for kind in if near {
                &["constant near"][..]
            } else {
                &["grid diagram", "grid cell", "sequence diagram"][..]
            } {
                for (owner, other) in [(edge.source, edge.target), (edge.target, edge.source)] {
                    let special = match *kind {
                        "constant near" => self.constant_near(owner),
                        "grid diagram" => self.grid(owner),
                        "grid cell" => self.objects[owner]
                            .parent
                            .is_some_and(|parent| self.grid(parent)),
                        "sequence diagram" => self.objects[owner].shape == b"sequence_diagram",
                        _ => unreachable!(),
                    };
                    if special && self.descendant(other, owner) {
                        violation = Some((*kind, owner));
                        break;
                    }
                }
                if violation.is_some() {
                    break;
                }
            }
            if let Some((kind, owner)) = violation {
                let Node::Edge(origin) = self.compiler.arena.node(edge.origin) else {
                    unreachable!()
                };
                let source = origin
                    .references
                    .as_ref()
                    .and_then(|refs| refs.first())
                    .and_then(|r| r.read().context.clone())
                    .and_then(|c| c.read().edge.clone())
                    .expect("compiled edge AST");
                errors.push(error(
                    &Child::Edge(source),
                    format!(
                        "edge from {kind} {} cannot enter itself",
                        crate::parser::quote_input(&self.abs_id(owner))
                    ),
                ));
            }
        }
    }
    fn positions(&self, errors: &mut Vec<ast::Error>) {
        for (id, object) in self
            .objects
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, object)| object.alive)
        {
            let Some(parent) = object.parent else {
                continue;
            };
            for key in [&object.top, &object.left].into_iter().flatten() {
                if self.shape(parent, b"hierarchy") {
                    errors.push(error(
                        &Child::Key(key.clone()),
                        "position keywords cannot be used with shape \"hierarchy\"",
                    ));
                }
                if self.sequence(id).is_some() {
                    errors.push(error(
                        &Child::Key(key.clone()),
                        "position keywords cannot be used inside shape \"sequence_diagram\"",
                    ));
                }
                if self.grid(parent) {
                    errors.push(error(
                        &Child::Key(key.clone()),
                        "position keywords cannot be used with grids",
                    ));
                }
            }
        }
    }
}
