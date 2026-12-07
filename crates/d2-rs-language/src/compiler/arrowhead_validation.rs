// SPDX-License-Identifier: MPL-2.0
//! Graph-stage arrowhead, style and position validation from pinned d2compiler/compile.go.
use super::{
    Compiler,
    edge_creation::error,
    graph::{
        ClassApplication, class_applications_at_root, class_maps_at_root, image_shape_plan,
        sequence_shape_plan,
    },
    keyword,
};
use d2_rs_core::{
    ast::{
        self,
        keywords::{SIMPLE_RESERVED_KEYWORDS, STYLE_KEYWORDS, is_reserved_keyword},
    },
    ir::{Node, NodeId, equal_fold, go_lowercase},
};
use std::collections::{HashMap, HashSet};

pub(super) fn validate_arrowhead_attributes(
    compiler: &Compiler,
    root: NodeId,
    retain_hierarchy: bool,
) -> (
    Vec<ast::Error>,
    Option<super::late_validation::HierarchyOrder>,
) {
    let (errors, hierarchy, _) = validate_with_copies(compiler, root, retain_hierarchy);
    (errors, hierarchy)
}

/// Reserve the complete graph compilation once, before CLI planning and
/// rendering create immutable views of its boards.
pub(super) fn validate_graph_materialization(
    compiler: &Compiler,
    root: NodeId,
) -> Result<(), super::GraphCompileError> {
    let result = validate_with_copies(compiler, root, true);
    compiler.graph_copy_check()?;
    compiler.graph_check()?;
    if !result.0.is_empty() {
        return Err(super::GraphCompileError::InvalidAttributes(result.0));
    }
    compiler.share_graph_validation();
    compiler
        .arrowhead_validation_memo
        .borrow_mut()
        .as_mut()
        .unwrap()
        .insert(root, result);
    Ok(())
}

type ValidationResult = (
    Vec<ast::Error>,
    Option<super::late_validation::HierarchyOrder>,
    Vec<NodeId>,
);

fn validate_with_copies(
    compiler: &Compiler,
    root: NodeId,
    retain_hierarchy: bool,
) -> ValidationResult {
    // Pinned Compile returns IR errors before entering its graph compiler.
    // The caller retains those diagnostics in compiler.errors.
    if !compiler.errors.is_empty() {
        return (Vec::new(), None, Vec::new());
    }
    let mut validation = ArrowheadValidation {
        compiler,
        errors: Vec::new(),
        states: Vec::new(),
        object: 0,
        style_errors: HashMap::new(),
        connection_icon_style: false,
        active_class_maps: HashSet::new(),
        pending_shape_options: Vec::new(),
        charge_copies: !compiler.graph_copies_accounted.get(),
        copies: Vec::new(),
        on_connection: false,
        edge_source: None,
    };
    if validation.charge_copies
        && let Err(error) = compiler.reserve_graph_aliases(root)
    {
        compiler.fail_graph_copy(error);
        compiler.graph_copies_accounted.set(true);
        return (Vec::new(), None, Vec::new());
    }
    let hierarchy = validation.board(root, retain_hierarchy);
    compiler.graph_copies_accounted.set(true);
    let mut errors = Vec::new();
    for error in validation.errors {
        // Go compiler.errorf deduplicates diagnostics by complete AST
        // range and message, including reused class/import definitions.
        if !errors.contains(&error) {
            errors.push(error);
        }
    }
    (errors, hierarchy, validation.copies)
}

/// Validation results of one compilation's board roots, keyed by root. None
/// until the compilation's owner shares validation (`share_graph_validation`).
pub(super) type ValidationMemo = std::cell::RefCell<Option<HashMap<NodeId, ValidationResult>>>;

/// `validate_arrowhead_attributes` for a board root of an unprepared graph
/// view. Each view of one compilation forks the same IR, errors and class
/// root, and validation only reads them, so every lowering of that root sees
/// the same result. The memo always retains the hierarchy (which does not
/// change the diagnostics) so that planning and rendering share one pass.
pub(super) fn validate_arrowhead_attributes_memoized(
    compiler: &Compiler,
    root: NodeId,
    retain_hierarchy: bool,
    memo: &ValidationMemo,
) -> (
    Vec<ast::Error>,
    Option<super::late_validation::HierarchyOrder>,
) {
    let retained = |result: &ValidationResult| {
        (
            result.0.clone(),
            result.1.as_ref().filter(|_| retain_hierarchy).cloned(),
        )
    };
    let cached = memo
        .borrow()
        .as_ref()
        .map(|results| results.get(&root).cloned());
    match cached {
        None => validate_arrowhead_attributes(compiler, root, retain_hierarchy),
        Some(Some(result)) => {
            // A complete preflight already reserved every board's copies.
            // Otherwise replay the ordered work in this fresh lowering session.
            if !compiler.graph_copies_accounted.replace(true) {
                if let Err(error) = compiler.reserve_graph_aliases(root) {
                    compiler.fail_graph_copy(error);
                    return retained(&result);
                }
                for copy in &result.2 {
                    if let Err(error) = compiler.reserve_graph_copy(*copy) {
                        compiler.fail_graph_copy(error);
                        break;
                    }
                }
            }
            retained(&result)
        }
        Some(None) => {
            let result = validate_with_copies(compiler, root, true);
            let returned = retained(&result);
            if compiler.graph_copy_check().is_ok()
                && compiler.graph_check().is_ok()
                && let Some(results) = memo.borrow_mut().as_mut()
            {
                results.insert(root, result);
            }
            returned
        }
    }
}

/// compileLegend runs key validation after a successful construction, without
/// the board's other late validation passes or child board traversal.
pub(super) fn validate_legend_attributes(
    compiler: &Compiler,
    legend: NodeId,
    board_root: NodeId,
) -> Vec<ast::Error> {
    if !compiler.errors.is_empty() {
        return Vec::new();
    }
    let mut validation = ArrowheadValidation {
        compiler,
        errors: Vec::new(),
        states: vec![super::late_validation::Board::new(compiler, board_root)],
        object: 0,
        style_errors: HashMap::new(),
        connection_icon_style: false,
        active_class_maps: HashSet::new(),
        pending_shape_options: Vec::new(),
        charge_copies: !compiler.graph_copies_accounted.get(),
        copies: Vec::new(),
        on_connection: false,
        edge_source: None,
    };
    validation.scope(legend, board_root);
    if validation.errors.is_empty() {
        validation.validate_keys(legend, board_root);
    }
    let mut errors = Vec::new();
    for error in validation.errors {
        if !errors.contains(&error) {
            errors.push(error);
        }
    }
    errors
}

struct ArrowheadValidation<'a> {
    compiler: &'a Compiler,
    errors: Vec<ast::Error>,
    states: Vec<super::late_validation::Board<'a>>,
    object: usize,
    charge_copies: bool,
    copies: Vec<NodeId>,
    // A style map's admission and scalar checks depend only on its immutable
    // IR fields, not the object or board applying it. Replay diagnostics at
    // each visit so their order and final range/message deduplication stay exact.
    style_errors: HashMap<NodeId, Vec<ast::Error>>,
    // Go's beginClass keeps a class active until its complete compileMap
    // traversal returns, including invalid child maps inside that class.
    active_class_maps: HashSet<NodeId>,
    // compileMapFields only collects shape options, from applied classes and
    // then the object. compileMap checks them after every field. A class
    // body leaves its options here for the object applying it.
    pending_shape_options: Vec<ShapeOptions>,
    // compileReserved applies only to connections and arrowheads. Object
    // shapes share this function and must not take the composite rejection.
    on_connection: bool,
    edge_source: Option<usize>,
    connection_icon_style: bool,
}

#[derive(Clone, Copy)]
enum ShapeOptions {
    /// The table map and its shape field.
    Sql(NodeId, NodeId),
    Image(NodeId),
    Sequence(NodeId),
}

// Suspended compileMap visits retain their field cursor and the post-child
// reference update. The Go compiler uses its growable stack for these frames.
struct ScopeFrame {
    map: NodeId,
    fields: std::vec::IntoIter<NodeId>,
    shape: Option<String>,
    parent_shape: Option<String>,
    after_child: Option<(usize, NodeId)>,
    compile_edges: bool,
    unsupported_shape_options: Option<NodeId>,
    shape_options: Vec<ShapeOptions>,
}

struct KeyFrame {
    map: NodeId,
    object: usize,
    fields: std::vec::IntoIter<NodeId>,
    shape: String,
    in_sequence: bool,
    width: Option<String>,
    height: Option<String>,
}

impl ArrowheadValidation<'_> {
    fn copy(&mut self, map: NodeId) -> bool {
        if !self.charge_copies {
            return true;
        }
        self.copies.push(map);
        match self.compiler.reserve_graph_copy(map) {
            Ok(()) => true,
            Err(error) => {
                self.compiler.fail_graph_copy(error);
                false
            }
        }
    }
    fn fields(&self, map: NodeId) -> Vec<NodeId> {
        match self.compiler.arena.node(map) {
            Node::Map(map) => map.fields.clone().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn field_keyword(&self, field: NodeId) -> Option<&'static str> {
        let Node::Field(field) = self.compiler.arena.node(field) else {
            return None;
        };
        keyword(&field.name)
    }

    fn board(
        &mut self,
        map: NodeId,
        retain_hierarchy: bool,
    ) -> Option<super::late_validation::HierarchyOrder> {
        if self.compiler.graph_copy_failed.get() {
            return None;
        }
        // compileBoard returns before compileMap when preprocess recorded an
        // actor, branch-shape, or branched-group message error. Child boards
        // of this map are not compiled.
        let preprocess = super::sequence_diagrams::preprocess_errors(self.compiler, map);
        if !preprocess.is_empty() {
            self.errors.extend(preprocess);
            return None;
        }
        // v0.10.1 compileBoard no longer copies the board IR: class lookup
        // follows boardRoot, and aliases are charged once in compileIR
        // (ReserveVariableExpansionAliases).
        self.states
            .push(super::late_validation::Board::new(self.compiler, map));
        let outer_object = std::mem::replace(&mut self.object, 0);
        self.scope(map, map);
        if self.compiler.graph_copy_failed.get() {
            self.states.pop();
            self.object = outer_object;
            return None;
        }
        // Placement precedes grid capacity and validateKeys. Label, near, and
        // edge checks still run after a placement failure.
        let (placement, late, hierarchy) =
            super::late_validation::validate(self.compiler, map, retain_hierarchy);
        self.errors.extend(placement);
        self.errors
            .extend(self.states.last().unwrap().grid_dimensions());
        // Source compileBoard skips validateKeys if any preceding graph
        // compilation failed, including failures in an earlier board.
        if self.errors.is_empty() {
            self.validate_keys(map, map);
        }
        self.errors.extend(late);
        if let Some(legend) = self.field_map(map, &["vars", "d2-legend"]) {
            self.states
                .push(super::late_validation::Board::new(self.compiler, map));
            self.object = 0;
            self.scope(legend, map);
            self.states.pop();
            self.object = 0;
        }
        // compileBoard delays boards until after this board's graph and
        // legend, in wrapper order rather than declaration-position order.
        let mut board_names = HashSet::new();
        for wrapper in ["layers", "scenarios", "steps"] {
            let Some(boards) = self.field_map(map, &[wrapper]) else {
                continue;
            };
            for field in self.fields(boards) {
                if let Some(error) =
                    super::boards::validate_board_name(self.compiler, field, &mut board_names)
                {
                    self.errors.push(error);
                    continue;
                }
                // Scalar boards compile as empty graphs too.
                if let Some(board) = self.compiler.arena.map(field) {
                    self.board(board, false);
                }
                self.markdown_label(field, false);
            }
        }
        self.states.pop();
        self.object = outer_object;
        hierarchy
    }

    fn field_map(&self, map: NodeId, path: &[&str]) -> Option<NodeId> {
        self.compiler
            .graph_field(map, path)
            .and_then(|field| self.compiler.arena.map(field))
    }

    fn effective_field(&self, map: NodeId, board_root: NodeId, path: &[&str]) -> Option<NodeId> {
        // compileMap applies classes in order, then direct fields. These reads
        // have no diagnostics: stop at the last assignment with a primary.
        let primary_field = |scope| {
            self.compiler
                .graph_field(scope, path)
                .filter(|field| self.compiler.arena.primary(*field).is_some())
        };
        primary_field(map).or_else(|| {
            class_maps_at_root(self.compiler, map, board_root)
                .iter()
                .copied()
                .rev()
                .find_map(primary_field)
        })
    }

    fn field_text(&self, field: NodeId) -> Option<String> {
        self.compiler.arena.primary(field).and_then(|primary| {
            match self.compiler.arena.node(primary) {
                Node::Scalar(scalar) => Some(scalar.value.scalar_string()),
                _ => None,
            }
        })
    }

    fn key_error(&mut self, field: NodeId, message: impl Into<String>) {
        if let Some(key) = self.compiler.arena.last_primary_key(field) {
            self.errors.push(error(&ast::Child::Key(key), message));
        }
    }

    // Go fieldErrorNode: the last key that set the field, or else (as for
    // constraint in constraint.x) its last reference.
    fn field_error_node(&self, field: NodeId) -> Option<ast::Child> {
        self.compiler
            .arena
            .last_primary_key(field)
            .map(ast::Child::Key)
            .or_else(|| self.compiler.arena.last_ref(field).and_then(|r| r.ast()))
    }

    // Go c.errorf(f.LastRef().AST(), ...): the key-path string of the field's
    // last reference, not the start of the key that set it.
    fn last_ref_error(&mut self, field: NodeId, message: impl Into<String>) {
        if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
            self.errors.push(error(&node, message));
        }
    }

    fn field_error(&mut self, field: NodeId, message: impl Into<String>) {
        if let Some(node) = self.field_error_node(field) {
            self.errors.push(error(&node, message));
        }
    }

    fn validate_keys(&mut self, map: NodeId, board_root: NodeId) {
        let mut frames = vec![self.key_frame(map, 0, false)];
        let mut objects = vec![map];
        while let Some(frame) = frames.last_mut() {
            let Some(field) = frame.fields.next() else {
                frames.pop();
                continue;
            };
            let KeyFrame {
                map,
                object,
                shape,
                in_sequence,
                width,
                height,
                ..
            } = frame;
            let in_sequence = *in_sequence;
            if let Some(name) = self.field_keyword(field) {
                self.validate_reserved_key(field, *map, board_root, shape, (width, height), name);
                continue;
            }
            if shape == "image" && !in_sequence {
                if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                    self.errors
                        .push(error(&node, "image shapes cannot have children."));
                }
            } else if !matches!(shape.as_str(), "sql_table" | "class")
                && let Some(child) = self.compiler.arena.map(field)
                && let Some(child_object) =
                    self.states.last().unwrap().validation_child(*object, field)
            {
                objects.push(child);
                frames.push(self.key_frame(child, child_object, in_sequence));
            }
        }
        for object in objects {
            self.missing_image_source(object, board_root);
        }
    }

    fn key_frame(&self, map: NodeId, object: usize, in_sequence: bool) -> KeyFrame {
        // validateKey reads the compiled object's attributes, including class
        // precedence and setDefaultShapes, after resolving HasChild.
        let (shape, width, height) = self.states.last().unwrap().validation_attributes(object);
        let in_sequence = in_sequence || shape == "sequence_diagram";
        let (width, height) = if matches!(shape.as_str(), "circle" | "square") {
            (
                width.and_then(|field| self.field_text(field)),
                height.and_then(|field| self.field_text(field)),
            )
        } else {
            (None, None)
        };
        KeyFrame {
            map,
            object,
            fields: self.fields(map).into_iter(),
            shape,
            in_sequence,
            width,
            height,
        }
    }

    fn validate_reserved_key(
        &mut self,
        field: NodeId,
        map: NodeId,
        board_root: NodeId,
        shape: &str,
        dimensions: (&Option<String>, &Option<String>),
        keyword: &str,
    ) {
        let (width, height) = dimensions;
        if matches!(shape, "circle" | "square")
            && matches!(keyword, "width" | "height")
            && width.is_some()
            && height.is_some()
            && width != height
        {
            self.key_error(
                field,
                format!("width and height must be equal for {shape} shapes"),
            );
        }
        match keyword {
            "shape" => {
                if matches!(
                    shape,
                    "none"
                        | "arrow"
                        | "triangle"
                        | "box"
                        | "cross"
                        | "cf-one"
                        | "cf-many"
                        | "cf-one-required"
                        | "cf-many-required"
                ) {
                    self.key_error(
                        field,
                        format!("invalid shape, can only set \"{shape}\" for arrowheads"),
                    );
                }
            }
            "constraint" if !matches!(shape, "sql_table" | "sql-table") => self.field_error(
                field,
                "\"constraint\" keyword can only be used in \"sql-table\" shapes",
            ),
            "style" => {
                if !matches!(shape, "square" | "rectangle" | "hexagon")
                    && let Some(style) = self.effective_field(map, board_root, &["style", "3d"])
                {
                    self.key_error(
                        style,
                        "key \"3d\" can only be applied to squares, rectangles, and hexagons",
                    );
                }
                if !matches!(shape, "" | "square" | "rectangle" | "circle" | "oval")
                    && let Some(style) =
                        self.effective_field(map, board_root, &["style", "double-border"])
                {
                    self.key_error(style, "key \"double-border\" can only be applied to squares, rectangles, circles, ovals");
                }
            }
            _ => {}
        }
    }

    fn class_applications(
        &mut self,
        node: NodeId,
        root: NodeId,
        edge: bool,
    ) -> Vec<ClassApplication> {
        let compiler = self.compiler;
        let events =
            class_applications_at_root(compiler, node, root, edge, &mut |map| self.copy(map));
        // compileMap/compileEdgeMap resolve the same ordered class maps that
        // later inherited-property reads need. Keep diagnostics in the event
        // stream; cache only its map projection in this immutable session.
        self.compiler.remember_class_maps(node, root, || {
            events
                .iter()
                .filter_map(|event| match event {
                    ClassApplication::Map { map, .. } => Some(*map),
                    ClassApplication::Error(_) => None,
                })
                .collect()
        });
        events
    }

    fn scope(&mut self, map: NodeId, board_root: NodeId) {
        self.scope_with_parent_mode(map, board_root, None, true, true);
    }

    fn scope_with_parent_mode(
        &mut self,
        map: NodeId,
        board_root: NodeId,
        parent_shape: Option<&str>,
        compile_edges: bool,
        apply_classes: bool,
    ) {
        let Some(frame) = self.scope_frame(
            map,
            board_root,
            parent_shape.map(str::to_owned),
            compile_edges,
            apply_classes,
        ) else {
            return;
        };
        let mut frames = vec![frame];
        while let Some(frame) = frames.last_mut() {
            if let Some((parent, field)) = frame.after_child.take() {
                self.object = parent;
                self.states.last_mut().unwrap().reference_scopes(field);
            }
            let Some(field) = frame.fields.next() else {
                let map = frame.map;
                let compile_edges = frame.compile_edges;
                let unsupported_shape_options = frame.unsupported_shape_options;
                let shape_options = std::mem::take(&mut frame.shape_options);
                frames.pop();
                for options in shape_options {
                    match options {
                        ShapeOptions::Sql(table, field) => {
                            self.validate_sql_shape_options(table, field)
                        }
                        ShapeOptions::Image(map) => {
                            self.validate_image_shape_options(map, board_root)
                        }
                        ShapeOptions::Sequence(map) => {
                            self.validate_sequence_shape_options(map, board_root)
                        }
                    }
                }
                if let Some(field) = unsupported_shape_options {
                    if let Some(node) = self.dotted_shape_key(field) {
                        self.errors
                            .push(error(&node, "\"shape\" must be the last part of the key"));
                    } else {
                        self.reject_shape_composite(field);
                    }
                }
                if !self.active_class_maps.contains(&map) {
                    self.validate_applied_annotation(map, board_root, false);
                }
                if compile_edges {
                    self.scope_edges(map, board_root);
                }
                continue;
            };
            if self.compiler.graph_copy_failed.get() {
                frames.pop();
                continue;
            }
            let name = self.field_keyword(field);
            if matches!(name, Some("shape" | "layers" | "scenarios" | "steps")) {
                continue;
            }
            // compileField handles reserved attributes before rejecting child
            // objects inside class fields or SQL columns.
            if name.is_none()
                && let Some(kind @ ("class" | "sql_table")) = frame.parent_shape.as_deref()
            {
                if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                    let message = if kind == "class" {
                        "class fields cannot have children"
                    } else {
                        "sql-table columns cannot have children"
                    };
                    self.errors.push(error(&node, message));
                }
                continue;
            }
            if let Some(name) = name {
                self.object_style_field(field, name);
                continue;
            }
            self.markdown_label(field, false);
            let parent = self.object;
            let child = self.states.last_mut().unwrap().child(parent, field);
            self.states.last_mut().unwrap().set_label(child, field);
            self.object = child;
            frame.after_child = Some((parent, field));
            if let Some(map) = self.compiler.arena.map(field) {
                let parent_shape = frame.shape.clone();
                if let Some(child) = self.scope_frame(map, board_root, parent_shape, true, true) {
                    frames.push(child);
                }
            }
        }
    }

    fn scope_frame(
        &mut self,
        map: NodeId,
        board_root: NodeId,
        parent_shape: Option<String>,
        compile_edges: bool,
        apply_classes: bool,
    ) -> Option<ScopeFrame> {
        if self.compiler.graph_copy_failed.get() {
            return None;
        }
        // Source compileMap applies classes before direct fields, even if
        // a later direct style overrides an invalid class value. Unused
        // definition maps are not live objects and are never validated here.
        let mut shape_options = Vec::new();
        if apply_classes {
            let outer = std::mem::take(&mut self.pending_shape_options);
            for event in self.class_applications(map, board_root, false) {
                match event {
                    ClassApplication::Map {
                        map: class,
                        field,
                        name,
                    } => {
                        self.object_class(class, field, &name, board_root, parent_shape.as_deref())
                    }
                    ClassApplication::Error(error) => self.errors.push(error),
                }
            }
            shape_options = std::mem::replace(&mut self.pending_shape_options, outer);
        }
        let inherited = self.pending_shape_options.len();
        let unsupported_shape_options = self.object_shape(map, board_root);
        if !self.active_class_maps.contains(&map) {
            shape_options.extend(self.pending_shape_options.drain(inherited..));
            self.retire_cleared_sql_options(map, board_root, &mut shape_options);
        }
        let shape = self.object_shape_value(map, board_root);
        Some(ScopeFrame {
            map,
            fields: self.fields(map).into_iter(),
            shape,
            parent_shape,
            after_child: None,
            compile_edges,
            unsupported_shape_options,
            shape_options,
        })
    }

    fn scope_edges(&mut self, map: NodeId, board_root: NodeId) {
        // compileMap visits object fields recursively before the scope's
        // edge slice. Definition/configuration maps are not live objects.
        self.states.last_mut().unwrap().finish_fields(self.object);
        let edges = match self.compiler.arena.node(map) {
            Node::Map(map) => map.edges.clone().unwrap_or_default(),
            _ => Vec::new(),
        };
        for edge in edges {
            // d2graph.Object.Connect rejects reserved endpoint components
            // even when compileField has already reported another error.
            let invalid_endpoint = match self.compiler.arena.node(edge) {
                Node::Edge(node) => node.id.as_ref().is_some_and(|id| {
                    let id = id.read();
                    id.src_path
                        .iter()
                        .chain(id.dst_path.iter())
                        .flatten()
                        .any(|part| {
                            if let Some(ast::Child::Unquoted(value)) = part {
                                let name = ast::StringBox {
                                    unquoted_string: Some(value.clone()),
                                    ..Default::default()
                                };
                                is_reserved_keyword(&name.scalar_string())
                            } else {
                                false
                            }
                        })
                }),
                _ => false,
            };
            if invalid_endpoint {
                if let Node::Edge(node) = self.compiler.arena.node(edge)
                    && let Some(reference) = node.references.as_ref().and_then(|refs| refs.first())
                    && let Some(at) = reference.read().ast()
                {
                    self.errors
                        .push(error(&at, "cannot connect to reserved keyword"));
                }
                continue;
            }
            let parent = self.object;
            let endpoints = self.states.last_mut().unwrap().connect_nodes(parent, edge);
            self.edge_source = endpoints.map(|(source, _)| source);
            self.object = self.states.last_mut().unwrap().edge_attributes(edge);
            self.markdown_label(edge, false);
            // Go compileBoard copies each board into an independent root
            // before its classes are looked up. Keep that lookup boundary
            // while validating the shared IR without mutating it.
            for event in self.class_applications(edge, board_root, true) {
                match event {
                    ClassApplication::Map { map: class, .. } => {
                        self.edge_map(class);
                    }
                    ClassApplication::Error(error) => self.errors.push(error),
                }
            }
            if let Some(map) = self.compiler.arena.map(edge) {
                self.edge_map(map);
            }
            if !self.active_class_maps.contains(&edge) {
                self.validate_applied_annotation(edge, board_root, true);
            }
            self.connection_icon_near_position(edge, board_root);
            self.states.last_mut().unwrap().reference_scopes(edge);
            self.edge_source = None;
            self.object = parent;
        }
    }

    fn edge_map(&mut self, map: NodeId) {
        let prior = self.on_connection;
        self.on_connection = true;
        self.compile_edge_map(map);
        self.on_connection = prior;
    }

    fn compile_edge_map(&mut self, map: NodeId) {
        for field in self.fields(map) {
            let Some(name) = self.field_keyword(field) else {
                if let Node::Field(node) = self.compiler.arena.node(field)
                    && let Some(reference) = node.references.as_ref().and_then(|refs| refs.first())
                    && let Some(node) = reference.read().ast()
                {
                    self.errors
                        .push(error(&node, "edge map keys must be reserved keywords"));
                }
                continue;
            };
            if STYLE_KEYWORDS.contains(&name) {
                self.style_requires_holder(field);
                continue;
            }
            if name == "icon" {
                self.icon(field, true);
                continue;
            }
            if SIMPLE_RESERVED_KEYWORDS.contains(&name) {
                self.compile_reserved(field, name);
                continue;
            }
            if name == "style" {
                if let Some(style) = self.compiler.arena.map(field) {
                    self.style(style);
                }
            } else if matches!(name, "source-arrowhead" | "target-arrowhead") {
                let edge = self.object;
                self.object = self.states.last_mut().unwrap().arrowhead_attributes(
                    edge,
                    field,
                    name == "source-arrowhead",
                );
                self.markdown_label(field, false);
                if let Some(map) = self.compiler.arena.map(field) {
                    self.arrowhead_map(map);
                }
                self.object = edge;
            }
        }
    }

    fn icon(&mut self, field: NodeId, connection: bool) {
        let Node::Field(icon) = self.compiler.arena.node(field) else {
            unreachable!()
        };
        let has_primary = icon.primary.is_some();
        let has_composite = icon.composite.is_some();
        let has_url = icon.primary.is_some_and(|primary| {
            matches!(self.compiler.arena.node(primary), Node::Scalar(scalar) if scalar.value.null.is_none())
        });
        if has_primary && !self.reserved_scalar(field, "icon") {
            return;
        }
        let Some(map) = self.compiler.arena.map(field) else {
            if !has_primary || has_composite {
                self.field_error(
                    field,
                    "icon requires an image URL or a map of icon properties",
                );
            }
            return;
        };
        if matches!(
            self.compiler.arena.node(map),
            Node::Map(map) if map.edges.as_ref().is_some_and(|edges| !edges.is_empty())
        ) {
            self.field_error(field, "unexpected edges in icon map");
        }
        for child in self.fields(map) {
            match self.field_keyword(child) {
                Some("near") => self.icon_near_syntax(child),
                Some("shape") if connection => self.connection_icon_shape(child, has_url),
                Some("shape") => {
                    self.field_error(child, "icon.shape is only supported on connections");
                }
                Some("style") => self.icon_style_map(child, connection),
                _ => {
                    let spelling = match self.compiler.arena.node(child) {
                        Node::Field(node) => node.name.scalar_string(),
                        _ => String::new(),
                    };
                    self.field_error(child, format!("unexpected field {spelling} in icon"));
                }
            }
        }
    }

    fn icon_near_syntax(&mut self, child: NodeId) {
        let valid = self.compiler.arena.primary(child).is_some_and(|primary| {
            let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
                return false;
            };
            if scalar.value.null.is_some() {
                return true;
            }
            ast::keywords::label_position(&scalar.value.scalar_string()).is_some()
        });
        if !valid {
            self.field_error(child, "invalid \"near\" field");
        }
    }

    fn connection_icon_shape(&mut self, child: NodeId, has_primary: bool) {
        let composite = matches!(
            self.compiler.arena.node(child),
            Node::Field(field) if field.composite.is_some()
        );
        let is_null = self.compiler.arena.primary(child).is_some_and(|primary| {
            matches!(self.compiler.arena.node(primary), Node::Scalar(scalar) if scalar.value.null.is_some())
        });
        if is_null && !composite {
            return;
        }
        if has_primary {
            self.field_error(
                child,
                "connection icon cannot specify both an image URL and a shape",
            );
            return;
        }
        let shape = (!composite)
            .then(|| self.compiler.arena.primary(child))
            .flatten()
            .and_then(|primary| match self.compiler.arena.node(primary) {
                Node::Scalar(scalar) => Some(scalar.value.scalar_string().to_ascii_lowercase()),
                _ => None,
            });
        if !matches!(
            shape.as_deref(),
            Some("circle" | "square" | "triangle" | "diamond")
        ) {
            self.field_error(
                child,
                "connection icon.shape must be one of circle, square, triangle, diamond",
            );
        }
    }

    fn icon_style_map(&mut self, child: NodeId, connection: bool) {
        let Some(style) = self
            .compiler
            .arena
            .map(child)
            .filter(|map| !self.fields(*map).is_empty())
        else {
            self.field_error(child, "icon.style requires a map of styles");
            return;
        };
        self.connection_icon_style = connection;
        self.style(style);
        self.connection_icon_style = false;
    }

    fn connection_icon_near_position(&mut self, edge: NodeId, board_root: NodeId) {
        let Some(message) =
            super::graph::connection_icon_near_message(self.compiler, edge, board_root)
        else {
            return;
        };
        let icon_map = self.compiler.arena.map(edge);
        let node = icon_map
            .and_then(|map| self.compiler.graph_field(map, &["icon", "near"]))
            .and_then(|field| self.field_error_node(field))
            .or_else(|| {
                icon_map
                    .and_then(|map| self.compiler.graph_field(map, &["icon"]))
                    .and_then(|field| self.field_error_node(field))
            })
            .or_else(|| {
                self.compiler
                    .arena
                    .last_ref(edge)
                    .and_then(|reference| reference.ast())
            });
        if let Some(node) = node {
            self.errors.push(error(&node, message));
        }
    }

    fn arrowhead_map(&mut self, map: NodeId) {
        for field in self.fields(map) {
            let name = self.field_keyword(field);
            if let Some(name) = name.filter(|name| SIMPLE_RESERVED_KEYWORDS.contains(name)) {
                // compileArrowhead rejects the annotation keyword before the
                // reserved-keyword arm. An arrowhead is a mark on the connection.
                if name == "annotation" {
                    self.last_ref_error(
                        field,
                        "an arrowhead cannot be annotated; annotate its connection",
                    );
                    continue;
                }
                self.compile_reserved(field, name);
            } else if name == Some("style") {
                if let Some(style) = self.compiler.arena.map(field) {
                    self.style(style);
                }
            } else {
                if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                    self.errors.push(error(
                        &node,
                        "source-arrowhead/target-arrowhead map keys must be reserved keywords",
                    ));
                }
            }
        }
    }

    fn compile_reserved(&mut self, field: NodeId, name: &str) {
        if name == "icon" {
            self.icon(field, false);
            return;
        }
        if name == "annotation" {
            self.validate_annotation(field);
            return;
        }
        if name == "elk-layer-constraint" {
            self.last_ref_error(field, "elk-layer-constraint can only be set on shapes");
            return;
        }
        if self.reserved_value_boundary(field, name) {
            return;
        }
        if !self.reserved_scalar(field, name) {
            if self.compiler.arena.primary(field).is_none() && matches!(name, "label" | "tooltip") {
                self.position(field, name);
            }
            return;
        }
        if matches!(name, "label" | "tooltip") {
            self.position(field, name);
        }
        self.errors.extend(
            self.states
                .last_mut()
                .unwrap()
                .security(self.object, field, name),
        );
    }

    fn reserved_scalar(&mut self, field: NodeId, name: &str) -> bool {
        if name == "label" || name == "tooltip" {
            self.markdown_label(field, name == "tooltip");
        }
        if name == "shape" {
            return self.shape(field);
        }
        let Some(primary) = self.compiler.arena.primary(field) else {
            return false;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return false;
        };
        let value = scalar.value.scalar_string();
        if name == "constraint"
            && (scalar.value.null.is_some()
                || scalar.value.suspension.is_some()
                || scalar.value.boolean.is_some()
                || scalar.value.number.is_some())
        {
            self.key_error(field, "constraint value must be a string");
            return false;
        }
        if name == "near" {
            if let Err(cause) = crate::parse_key(&scalar.value.scalar_bytes())
                && let Some(node) = scalar.value.unbox()
            {
                self.errors.push(error(
                    &node,
                    format!(
                        "bad near key {}: {cause}",
                        crate::parser::quote_input(&scalar.value.scalar_bytes())
                    ),
                ));
            }
            return crate::parse_key(&scalar.value.scalar_bytes()).is_ok();
        }
        let quoted = crate::parser::quote_input(&scalar.value.scalar_bytes());
        let message = if name == "icon" {
            super::import_urls::parse(&scalar.value.scalar_bytes(), false)
                .err()
                .map(|cause| format!("bad icon url {quoted}: {cause}"))
        } else if name == "link"
            && d2_rs_text::markdown::link_safety::is_dangerous_link(&scalar.value.scalar_bytes())
        {
            Some("link uses an unsafe URL scheme".to_owned())
        } else if name == "link" {
            super::boards::board_link_syntax(&scalar.value.scalar_bytes())
                .err()
                .map(|cause| format!("invalid board link: {cause}"))
        } else if matches!(
            name,
            "width"
                | "height"
                | "top"
                | "left"
                | "grid-rows"
                | "grid-columns"
                | "grid-gap"
                | "vertical-gap"
                | "horizontal-gap"
        ) {
            match value.parse::<i64>() {
                Err(err) => {
                    let cause = match err.kind() {
                        std::num::IntErrorKind::PosOverflow
                        | std::num::IntErrorKind::NegOverflow => "value out of range",
                        _ => "invalid syntax",
                    };
                    Some(format!(
                        "non-integer {name} {quoted}: strconv.Atoi: parsing {quoted}: {cause}"
                    ))
                }
                Ok(number) if matches!(name, "grid-rows" | "grid-columns") && number <= 0 => {
                    Some(format!("{name} must be a positive integer: {quoted}"))
                }
                Ok(number)
                    if matches!(name, "grid-rows" | "grid-columns")
                        && number > super::late_validation::MAX_GRID_DIMENSION =>
                {
                    Some(format!(
                        "{name} {number} exceeds the maximum of {}",
                        super::late_validation::MAX_GRID_DIMENSION
                    ))
                }
                Ok(number) if !matches!(name, "width" | "height") && number < 0 => {
                    Some(format!("{name} must be a non-negative integer: {quoted}"))
                }
                _ => None,
            }
        } else if name == "direction"
            && ![b"up".as_slice(), b"down", b"right", b"left"]
                .contains(&go_lowercase(value.as_bytes()).as_slice())
        {
            Some(format!(
                "direction must be one of up, down, right, left, got {quoted}"
            ))
        } else {
            None
        };
        let succeeds = message.is_none();
        if let Some(message) = message
            && let Some(node) = scalar.value.unbox()
        {
            self.errors.push(error(&node, message));
        }
        succeeds
    }

    // compileReserved's no-primary boundary precedes its scalar switch.
    // Class/constraint composites are accepted; position holders have their
    // own map validation. Object vars bypass compileReserved altogether.
    fn reserved_value_boundary(&mut self, field: NodeId, name: &str) -> bool {
        let Node::Field(holder) = self.compiler.arena.node(field) else {
            return false;
        };
        if holder.primary.is_some() {
            return false;
        }
        if matches!(name, "label" | "icon" | "tooltip") {
            return false;
        }
        // compileReserved (d2compiler/compile.go:1171-1183) routes a
        // primary-less shape composite through invalidShapeOptions.
        if self.on_connection && name == "shape" && self.reject_connection_shape_composite(field) {
            return true;
        }
        let spelling = holder.name.scalar_string();
        if holder.composite.is_some() {
            if !matches!(name, "class" | "constraint")
                && let Some(node) = self.field_error_node(field)
            {
                self.errors.push(error(
                    &node,
                    format!("reserved field {spelling} does not accept composite"),
                ));
            }
        } else if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
            self.errors.push(error(
                &node,
                format!("reserved field \"{spelling}\" must have a value"),
            ));
        }
        true
    }

    fn class_definitions(&mut self, field: NodeId) {
        let Some(map) = self.compiler.arena.map(field) else {
            return;
        };
        if let Node::Map(node) = self.compiler.arena.node(map)
            && let Some(edge) = node.edges.as_ref().and_then(|edges| edges.first())
            && let Some(node) = self.compiler.arena.last_ref(*edge).and_then(|r| r.ast())
        {
            self.errors
                .push(error(&node, "classes cannot contain an edge"));
        }
        for class in self.fields(map) {
            if let Some(map) = self.compiler.arena.map(class) {
                for field in self.fields(map) {
                    let Node::Field(holder) = self.compiler.arena.node(field) else {
                        continue;
                    };
                    let name = keyword(&holder.name);
                    if name.is_none()
                        && let Some(node) =
                            self.compiler.arena.last_ref(field).and_then(|r| r.ast())
                    {
                        let spelling = holder.name.scalar_string();
                        self.errors.push(error(
                            &node,
                            format!(
                                "{spelling} is an invalid class field, must be reserved keyword"
                            ),
                        ));
                    }
                    if name == Some("class")
                        && let Some(node) =
                            self.compiler.arena.last_ref(field).and_then(|r| r.ast())
                    {
                        self.errors
                            .push(error(&node, "\"class\" cannot appear within \"classes\""));
                    }
                }
            }
        }
    }

    fn shape(&mut self, field: NodeId) -> bool {
        // compile.go compileReserved rejects a composite `shape` on a
        // connection or arrowhead before the scalar is applied. Object shapes
        // use compileMapFields and keep the scalar even when a composite is
        // attached.
        if self.on_connection && self.reject_connection_shape_composite(field) {
            return false;
        }
        if let Some(primary) = self.compiler.arena.primary(field)
            && let Node::Scalar(scalar) = self.compiler.arena.node(primary)
        {
            let value = super::graph::canonical_internal_shape(&scalar.value.scalar_bytes());
            if !valid_shape(&value)
                && let Some(node) = scalar.value.unbox()
            {
                let quoted = crate::parser::quote_input(&scalar.value.scalar_bytes());
                self.errors
                    .push(error(&node, format!("unknown shape {quoted}")));
            }
            // compileReserved still runs its link and tooltip checks after
            // compileShape reports an unknown scalar.
            return true;
        }
        let Node::Field(field_node) = self.compiler.arena.node(field) else {
            return false;
        };
        let (node, message) = if field_node.composite.is_some() {
            (
                self.compiler
                    .arena
                    .last_primary_key(field)
                    .map(ast::Child::Key),
                "reserved field shape does not accept composite",
            )
        } else {
            (
                self.compiler
                    .arena
                    .last_ref(field)
                    .and_then(|reference| reference.ast()),
                "reserved field \"shape\" must have a value",
            )
        };
        if let Some(node) = node {
            self.errors.push(error(&node, message));
        }
        false
    }

    fn reject_connection_shape_composite(&mut self, field: NodeId) -> bool {
        let Node::Field(holder) = self.compiler.arena.node(field) else {
            return false;
        };
        // Keyword folding accepts SHAPE. Go compares the exact spelling.
        if holder.composite.is_none() || holder.name.scalar_string() != "shape" {
            return false;
        }
        if self.primary_declares_shape_options(field) || self.edge_in_sequence_v2() {
            if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                self.errors.push(error(
                    &node,
                    "connections and arrowheads cannot declare object shape options",
                ));
            }
        } else if self.compiler.arena.primary(field).is_none() {
            // invalidShapeOptions (d2compiler/shape_options.go:12-21).
            if let Some(node) = self.dotted_shape_key(field) {
                self.errors
                    .push(error(&node, "\"shape\" must be the last part of the key"));
            } else {
                self.reject_shape_composite(field);
            }
        } else {
            self.field_error(field, "reserved field shape does not accept composite");
        }
        true
    }

    fn primary_declares_shape_options(&self, field: NodeId) -> bool {
        // ShapeOptions reads d2format.Format of the primary AST. Quoted and
        // interpolated values include that syntax, so only one unquoted
        // literal can name sequence-diagram or edge-group. CanonicalShape
        // remaps only sql_table and stored_data, which have no options.
        let Some(primary) = self.compiler.arena.primary(field) else {
            return false;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return false;
        };
        let Some(unquoted) = scalar.value.unquoted_string.as_ref() else {
            return false;
        };
        let first = {
            let node = unquoted.read();
            let Some(parts) = node.value.as_ref() else {
                return false;
            };
            if parts.get(1).is_some() {
                return false;
            }
            parts.get(0)
        };
        let Some(slot) = first else {
            return false;
        };
        let part = slot.read();
        if part.substitution.is_some() {
            return false;
        }
        let Some(text) = part.string.as_ref() else {
            return false;
        };
        let lower = go_lowercase(text.read().as_bytes());
        matches!(lower.as_slice(), b"sequence-diagram" | b"edge-group")
    }

    fn edge_in_sequence_v2(&self) -> bool {
        self.edge_source.is_some_and(|source| {
            self.states
                .last()
                .is_some_and(|board| board.connection_in_sequence_v2(source))
        })
    }

    fn object_class(
        &mut self,
        map: NodeId,
        field: NodeId,
        name: &[u8],
        board_root: NodeId,
        parent_shape: Option<&str>,
    ) {
        if !self.active_class_maps.insert(map) {
            if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                self.errors.push(error(
                    &node,
                    format!(
                        "class {} forms a reference cycle",
                        crate::parser::quote_input(name)
                    ),
                ));
            }
            return;
        }
        // A class map itself contributes no edges, but compileMap still
        // descends through invalid object children and compiles their maps.
        // `class_applications` already flattened the class map's own class
        // chain (and emitted its cycle diagnostic). Compile this root without
        // resolving that chain a second time; child object maps remain live
        // scopes and resolve their own classes while this class stays active.
        self.scope_with_parent_mode(map, board_root, parent_shape, false, false);
        self.active_class_maps.remove(&map);
    }

    fn object_shape_value(&self, map: NodeId, board_root: NodeId) -> Option<String> {
        class_maps_at_root(self.compiler, map, board_root)
            .iter()
            .copied()
            .chain([map])
            .filter_map(|scope| {
                self.fields(scope)
                    .into_iter()
                    .find(|field| self.field_keyword(*field) == Some("shape"))
                    .and_then(|field| self.compiler.arena.primary(field))
                    .and_then(|primary| match self.compiler.arena.node(primary) {
                        Node::Scalar(scalar) => Some(
                            String::from_utf8(super::graph::canonical_internal_shape(
                                &scalar.value.scalar_bytes(),
                            ))
                            .unwrap_or_default(),
                        ),
                        _ => None,
                    })
            })
            .next_back()
    }

    fn object_shape(&mut self, map: NodeId, board_root: NodeId) -> Option<NodeId> {
        // compileMap validates shape before the other fields. Class bodies
        // accumulate options; the applying object validates them.
        let in_class = self.active_class_maps.contains(&map);
        if let Some(field) = self.compiler.graph_field(map, &["shape"]) {
            if self.shape_composite_kind(field) == Some("array") {
                self.reject_shape_composite(field);
                return None;
            }
            if self.sql_table_shape_field(field) {
                // The scalar is still the shape. Options are a composite on
                // that field; skipping the scalar leaves columns as rectangles.
                self.object_style_field(field, "shape");
                self.pending_shape_options
                    .push(ShapeOptions::Sql(map, field));
                return None;
            }
            if self.shape_composite_kind(field) == Some("map") {
                if self.image_shape_composite(map, field, board_root) {
                    // A primary-less map only adds options to the shape an
                    // applied class declared (compileMapFields appends it).
                    if self.compiler.arena.primary(field).is_some() {
                        self.object_style_field(field, "shape");
                    }
                    if !in_class {
                        self.pending_shape_options.push(ShapeOptions::Image(map));
                    }
                    return None;
                }
                if self.sequence_shape_composite(map, field, board_root) {
                    // compileShape accepts the scalar and keeps the composite.
                    // A primary-less map is inherited sequence options;
                    // object_style_field would reject that composite.
                    if self.compiler.arena.primary(field).is_some() {
                        self.object_style_field(field, "shape");
                    }
                    if !in_class {
                        self.pending_shape_options.push(ShapeOptions::Sequence(map));
                    }
                    return None;
                }
                if let Some(value) = self.field_text(field) {
                    if !valid_shape(&super::graph::canonical_internal_shape(value.as_bytes())) {
                        self.shape(field);
                        return None;
                    }
                    self.states
                        .last_mut()
                        .unwrap()
                        .set_shape(self.object, field);
                }
                return Some(field);
            }
            self.object_style_field(field, "shape");
        }
        if !in_class {
            self.pending_shape_options.push(ShapeOptions::Image(map));
            self.pending_shape_options.push(ShapeOptions::Sequence(map));
        }
        None
    }

    /// compileMapFields (d2compiler/compile.go:747-760) drops the shape
    /// options gathered so far when a later class or the object itself
    /// changes the shape.
    fn retire_cleared_sql_options(
        &self,
        map: NodeId,
        board_root: NodeId,
        options: &mut Vec<ShapeOptions>,
    ) {
        if !options
            .iter()
            .any(|option| matches!(option, ShapeOptions::Sql(..)))
        {
            return;
        }
        let classes = class_maps_at_root(self.compiler, map, board_root);
        let mut shape = Vec::new();
        let mut live = Vec::new();
        let mut cleared = Vec::new();
        for scope in classes.iter().copied().chain([map]) {
            let Some(field) = self.compiler.graph_field(scope, &["shape"]) else {
                continue;
            };
            if let Some(primary) = self.compiler.arena.primary(field)
                && let Node::Scalar(scalar) = self.compiler.arena.node(primary)
            {
                let next = super::graph::canonical_internal_shape(&scalar.value.scalar_bytes());
                if valid_shape(&next) {
                    if !shape.is_empty() && next != shape {
                        cleared.append(&mut live);
                    }
                    shape = next;
                }
            }
            live.push(field);
        }
        options.retain(
            |option| !matches!(option, ShapeOptions::Sql(_, field) if cleared.contains(field)),
        );
    }

    fn shape_composite_kind(&self, field: NodeId) -> Option<&'static str> {
        let Node::Field(holder) = self.compiler.arena.node(field) else {
            return None;
        };
        let composite = holder.composite?;
        Some(match self.compiler.arena.node(composite) {
            Node::Map(_) => "map",
            Node::Array(_) => "array",
            _ => "other",
        })
    }

    fn reject_shape_composite(&mut self, field: NodeId) {
        if let Some(key) = self.compiler.arena.last_primary_key(field) {
            self.errors.push(error(
                &ast::Child::Key(key),
                "reserved field shape does not accept composite",
            ));
        }
    }

    fn image_shape_composite(&self, map: NodeId, field: NodeId, board_root: NodeId) -> bool {
        if self.shape_primary_is(field, b"image") {
            return true;
        }
        self.compiler.arena.primary(field).is_none()
            && self.object_shape_value(map, board_root).as_deref() == Some("image")
    }

    fn shape_primary_is(&self, field: NodeId, expected: &[u8]) -> bool {
        self.compiler.arena.primary(field).is_some_and(|primary| {
            matches!(self.compiler.arena.node(primary), Node::Scalar(scalar)
                if scalar.value.null.is_none()
                    && super::graph::canonical_internal_shape(&scalar.value.scalar_bytes()) == expected)
        })
    }

    fn validate_image_shape_options(&mut self, map: NodeId, board_root: NodeId) {
        let classes = class_maps_at_root(self.compiler, map, board_root);
        let plan = image_shape_plan(self.compiler, map, &classes);
        if !plan.image {
            return;
        }
        for field in &plan.fields {
            self.validate_image_shape_field(field);
        }
    }

    fn sequence_shape_composite(&self, map: NodeId, field: NodeId, board_root: NodeId) -> bool {
        if self.shape_primary_is(field, b"sequence-diagram")
            || self.shape_primary_is(field, b"edge-group")
        {
            return true;
        }
        self.compiler.arena.primary(field).is_none()
            && matches!(
                self.object_shape_value(map, board_root).as_deref(),
                Some("sequence-diagram" | "edge-group")
            )
    }

    /// d2compiler/shape_options.go invalidShapeOptions. The reference string
    /// is an earlier path component, so the error stays on that token.
    fn dotted_shape_key(&self, field: NodeId) -> Option<ast::Child> {
        let Node::Field(holder) = self.compiler.arena.node(field) else {
            return None;
        };
        let refs = holder.references.as_ref()?;
        for reference in refs {
            let reference = reference.read();
            if reference.string.is_none() {
                continue;
            }
            let Some(path) = reference.key_path.as_ref() else {
                continue;
            };
            let path_len = path
                .read()
                .path
                .as_ref()
                .map(|slots| slots.len())
                .unwrap_or(0);
            if path_len == 0 {
                continue;
            }
            if reference.key_path_index() + 1 != path_len {
                return reference.ast();
            }
        }
        None
    }

    fn validate_sequence_shape_options(&mut self, map: NodeId, board_root: NodeId) {
        const SEQUENCE_DIAGRAM_OPTIONS: &[(&str, &[&str])] = &[
            ("numbered", &["true", "false"]),
            ("mirrored", &["true", "false"]),
        ];
        const EDGE_GROUP_OPTIONS: &[(&str, &[&str])] = &[("branched", &["true", "false"])];
        let classes = class_maps_at_root(self.compiler, map, board_root);
        let plan = sequence_shape_plan(self.compiler, map, &classes);
        let Some(kind) = plan.kind else {
            return;
        };
        let (owner, schema) = if kind == "edge-group" {
            ("edge-group", EDGE_GROUP_OPTIONS)
        } else {
            ("sequence diagram", SEQUENCE_DIAGRAM_OPTIONS)
        };
        let available = schema
            .iter()
            .map(|(name, _)| *name)
            .collect::<Vec<_>>()
            .join(", ");
        for field in &plan.fields {
            if let Some(edge) = field.edges.first().copied()
                && let Some(node) = self
                    .compiler
                    .arena
                    .last_ref(edge)
                    .and_then(|reference| reference.ast())
            {
                self.errors.push(error(
                    &node,
                    format!("{owner} shape options cannot contain connections"),
                ));
                continue;
            }
            for option in &field.options {
                self.validate_sequence_option(*option, owner, schema, &available);
            }
        }
    }

    fn validate_sequence_option(
        &mut self,
        option: NodeId,
        owner: &str,
        schema: &[(&str, &[&str])],
        available: &str,
    ) {
        let name = self.scalar_field_name(option);
        let Some((spec_name, allowed)) = schema
            .iter()
            .copied()
            .find(|(spec, _)| equal_fold(spec.as_bytes(), name.as_bytes()))
        else {
            if let Some(node) = self.compiler.arena.last_ref(option).and_then(|r| r.ast()) {
                self.errors.push(error(
                    &node,
                    format!(
                        "unknown {owner} shape option {} (available: {available})",
                        crate::parser::quote_input(name.as_bytes())
                    ),
                ));
            }
            return;
        };
        if self.sequence_option_cleared(option) {
            return;
        }
        if self.sequence_option_invalid(option, allowed) {
            if let Some(node) = self.compiler.arena.last_ref(option).and_then(|r| r.ast()) {
                self.errors.push(error(
                    &node,
                    format!("{owner} shape.{spec_name} must be {}", allowed.join(" or ")),
                ));
            }
        }
    }

    fn sequence_option_cleared(&self, option: NodeId) -> bool {
        let Node::Field(holder) = self.compiler.arena.node(option) else {
            return false;
        };
        if holder.composite.is_some() {
            return false;
        }
        holder.primary.is_some_and(|primary| {
            matches!(
                self.compiler.arena.node(primary),
                Node::Scalar(scalar) if scalar.value.null.is_some()
            )
        })
    }

    fn sequence_option_invalid(&self, option: NodeId, allowed: &[&str]) -> bool {
        let Node::Field(holder) = self.compiler.arena.node(option) else {
            return false;
        };
        if holder.composite.is_some() || holder.primary.is_none() {
            return true;
        }
        let Some(primary) = holder.primary else {
            return true;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return true;
        };
        let value = scalar.value.scalar_string();
        !allowed.iter().any(|ok| value == *ok)
    }

    fn validate_image_shape_field(&mut self, field: &super::graph::ImageShapeField) {
        if let Some(edge) = field.edges.first().copied()
            && let Some(node) = self
                .compiler
                .arena
                .last_ref(edge)
                .and_then(|reference| reference.ast())
        {
            self.errors.push(error(
                &node,
                "image shape options cannot contain connections",
            ));
            return;
        }
        for option in &field.options {
            self.validate_image_shape_option(*option);
        }
    }

    fn validate_image_shape_option(&mut self, option: NodeId) {
        let name = self.scalar_field_name(option);
        let unquoted = matches!(
            self.compiler.arena.node(option),
            Node::Field(node) if node.name.unquoted_string.is_some()
        );
        let lower = name.to_ascii_lowercase();
        if !unquoted || !matches!(lower.as_str(), "src" | "fit" | "position") {
            self.field_error(
                option,
                format!(
                    "unknown image shape option {}",
                    crate::parser::quote_input(name.as_bytes())
                ),
            );
            return;
        }
        let needs_single = match self.compiler.arena.node(option) {
            Node::Field(holder) => holder.primary.is_none() || holder.composite.is_some(),
            _ => return,
        };
        if needs_single {
            self.field_error(
                option,
                format!("image shape.{lower} requires a single value"),
            );
            return;
        }
        let Some(primary) = self.compiler.arena.primary(option) else {
            return;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return;
        };
        if scalar.value.null.is_some() {
            return;
        }
        let value = scalar.value.scalar_string();
        let Some(node) = scalar.value.unbox() else {
            return;
        };
        match lower.as_str() {
            "src" => {
                if let Err(err) = super::import_urls::parse(value.as_bytes(), false) {
                    self.errors.push(error(
                        &node,
                        format!(
                            "bad image shape.src URL {}: {err}",
                            crate::parser::quote_input(value.as_bytes())
                        ),
                    ));
                } else if value.trim().is_empty() {
                    self.errors.push(error(
                        &node,
                        "image shape.src requires an image URL or file path",
                    ));
                }
            }
            "fit"
                if !matches!(
                    value.to_ascii_lowercase().as_str(),
                    "contain" | "cover" | "fill" | "none" | "scale-down"
                ) =>
            {
                self.errors.push(error(
                    &node,
                    "image shape.fit must be contain, cover, fill, none, or scale-down",
                ));
            }
            "position"
                if !matches!(
                    value.to_ascii_lowercase().as_str(),
                    "top-left"
                        | "top-center"
                        | "top-right"
                        | "center-left"
                        | "center"
                        | "center-center"
                        | "center-right"
                        | "bottom-left"
                        | "bottom-center"
                        | "bottom-right"
                ) =>
            {
                self.errors.push(error(
                    &node,
                    "image shape.position must be center or a top, center, or bottom anchor such as top-left",
                ));
            }
            _ => {}
        }
    }

    fn missing_image_source(&mut self, map: NodeId, board_root: NodeId) {
        if self.object_shape_value(map, board_root).as_deref() != Some("image") {
            return;
        }
        if self.has_image_icon(map, board_root) {
            return;
        }
        let classes = class_maps_at_root(self.compiler, map, board_root);
        if image_shape_plan(self.compiler, map, &classes).src.is_some() {
            return;
        }
        let location = if let Some(icon) = self.compiler.graph_field(map, &["icon"])
            && self.compiler.arena.primary(icon).is_some()
        {
            Some(icon)
        } else if let Some(shape) = self.compiler.graph_field(map, &["shape"]) {
            Some(shape)
        } else {
            self.compiler.graph_field(map, &["class"])
        };
        if let Some(field) = location {
            self.field_error(field, "image shape requires \"shape.src\" or \"icon\"");
        }
    }

    fn has_image_icon(&self, map: NodeId, board_root: NodeId) -> bool {
        let Some(field) = self.effective_field(map, board_root, &["icon"]) else {
            return false;
        };
        let Some(primary) = self.compiler.arena.primary(field) else {
            return false;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return false;
        };
        if scalar.value.null.is_some() {
            return false;
        }
        super::graph::image_src_accepted(&scalar.value.scalar_string())
    }

    fn object_style_field(&mut self, field: NodeId, name: &str) {
        if name == "elk-layer-constraint" {
            let parent = self.compiler.arena.parent_map(field).unwrap();
            if !self.compiler.arena.board_kind(parent).is_empty() {
                self.last_ref_error(field, "elk-layer-constraint can only be set on shapes");
            } else if self.compiler.arena.primary(field).is_none()
                || matches!(self.compiler.arena.node(field), Node::Field(f) if f.composite.is_some())
            {
                self.last_ref_error(field, "elk-layer-constraint expects first, last or none");
            } else if let Some(primary) = self.compiler.arena.primary(field) {
                let Node::Scalar(s) = self.compiler.arena.node(primary) else {
                    unreachable!()
                };
                let value = s.value.scalar_string();
                if !matches!(
                    d2_rs_core::ir::go_uppercase_text(&value).as_str(),
                    "FIRST" | "LAST" | "NONE"
                ) {
                    if let Some(node) = s.value.unbox() {
                        self.errors.push(error(
                            &node,
                            format!(
                                "elk-layer-constraint expects first, last or none, got {}",
                                crate::parser::quote_input(value.as_bytes())
                            ),
                        ));
                    }
                }
            }
            return;
        }
        if STYLE_KEYWORDS.contains(&name) {
            self.style_requires_holder(field);
            return;
        }
        if name != "vars" && SIMPLE_RESERVED_KEYWORDS.contains(&name) {
            self.compile_reserved(field, name);
            return;
        }
        match name {
            "classes" => self.class_definitions(field),
            "source-arrowhead" | "target-arrowhead" => {
                if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                    let Node::Field(holder) = self.compiler.arena.node(field) else {
                        unreachable!()
                    };
                    let quoted = crate::parser::quote_input(&holder.name.scalar_bytes());
                    self.errors.push(error(
                        &node,
                        format!("{quoted} can only be used on connections"),
                    ));
                }
            }
            "style" => {
                if let Some(style) = self
                    .compiler
                    .arena
                    .map(field)
                    .filter(|map| !self.fields(*map).is_empty())
                {
                    self.style(style);
                } else if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast())
                {
                    self.errors.push(error(&node, "\"style\" expected to be set to a map of key-values, or contain an additional keyword like \"style.opacity: 0.4\""));
                }
            }
            _ => {}
        }
    }

    fn style_requires_holder(&mut self, field: NodeId) {
        if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
            let Node::Field(holder) = self.compiler.arena.node(field) else {
                unreachable!()
            };
            let spelling = holder.name.scalar_string();
            self.errors
                .push(error(&node, format!("{spelling} must be style.{spelling}")));
        }
    }

    // compileLabel validates the raw block before caps-lock/text-transform;
    // compileReserved's tooltip always interprets its scalar as Markdown.
    fn markdown_label(&mut self, field: NodeId, tooltip: bool) {
        let Some(primary) = self.compiler.arena.primary(field) else {
            return;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return;
        };
        let raw = scalar.value.scalar_bytes();
        let block = scalar.value.block_string.as_ref();
        if !tooltip {
            let Some(block) = block else {
                return;
            };
            if String::from_utf8_lossy(&raw).trim().is_empty() {
                if let Some(key) = self.compiler.arena.last_primary_key(field) {
                    self.errors
                        .push(error(&ast::Child::Key(key), "block string cannot be empty"));
                }
            }
            if !matches!(block.read().tag.as_str(), "md" | "markdown") {
                return;
            }
        }
        let html = d2_rs_text::markdown::html::render_markdown_html_bytes(&raw);
        if let Err(message) = d2_rs_text::xml::validate_markdown_html_bytes(&html)
            && let Some(key) = self.compiler.arena.last_primary_key(field)
        {
            self.errors.push(error(
                &ast::Child::Key(key),
                format!("malformed Markdown: {message}"),
            ));
        }
    }

    // Pinned compileReserved/compilePosition: only an unquoted near child is
    // positional; implicit holder fields with no primary key do not invent
    // errors. Keep source map order and the final primary-key provenance.
    fn position(&mut self, field: NodeId, name: &str) {
        let Node::Field(holder) = self.compiler.arena.node(field) else {
            return;
        };
        if holder.primary.is_none() && holder.composite.is_none() {
            if let Some(node) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                let spelling = holder.name.scalar_string();
                self.errors.push(error(
                    &node,
                    format!("reserved field \"{spelling}\" must have a value"),
                ));
            }
            return;
        }
        let Some(map) = self.compiler.arena.map(field) else {
            return;
        };
        for child in self.fields(map) {
            if self.field_keyword(child) == Some("near") {
                let valid = self.compiler.arena.primary(child).is_some_and(|primary| {
                    let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
                        return false;
                    };
                    if matches!(scalar.value.unbox(), Some(ast::Child::Null(_))) {
                        return true;
                    }
                    let value = scalar.value.scalar_string();
                    if name == "tooltip" {
                        matches!(
                            value.as_str(),
                            "top-left"
                                | "top-center"
                                | "top-right"
                                | "center-left"
                                | "center-right"
                                | "bottom-left"
                                | "bottom-center"
                                | "bottom-right"
                        )
                    } else {
                        ast::keywords::label_position(&value).is_some()
                    }
                });
                if !valid {
                    if let Some(node) = self
                        .compiler
                        .arena
                        .last_primary_key(child)
                        .map(ast::Child::Key)
                    {
                        self.errors.push(error(&node, "invalid \"near\" field"));
                    }
                }
            } else if let Some(node) = self
                .compiler
                .arena
                .last_primary_key(child)
                .map(ast::Child::Key)
            {
                let Node::Field(child) = self.compiler.arena.node(child) else {
                    continue;
                };
                self.errors.push(error(
                    &node,
                    format!("unexpected field {}", child.name.scalar_string()),
                ));
            }
        }
        if matches!(self.compiler.arena.node(map),Node::Map(map) if !map.edges.as_ref().is_none_or(Vec::is_empty))
        {
            if let Some(node) = self.field_error_node(field) {
                self.errors.push(error(&node, "unexpected edges in map"));
            }
        }
    }

    fn style(&mut self, map: NodeId) {
        if self.connection_icon_style {
            self.style_uncached(map);
            return;
        }
        if let Some(errors) = self.style_errors.get(&map) {
            self.errors.extend_from_slice(errors);
            return;
        }
        let start = self.errors.len();
        self.style_uncached(map);
        self.style_errors.insert(map, self.errors[start..].to_vec());
    }

    fn style_uncached(&mut self, map: NodeId) {
        for field in self.fields(map) {
            let Node::Field(node) = self.compiler.arena.node(field) else {
                continue;
            };
            // Source compileStyleField checks the keyword before primary
            // presence. Quoted names remain invalid even when recognized.
            let Some(name) = keyword(&node.name).filter(|name| STYLE_KEYWORDS.contains(name))
            else {
                if let Some(ast) = self.compiler.arena.last_ref(field).and_then(|r| r.ast()) {
                    let spelling = node.name.scalar_string();
                    self.errors.push(error(
                        &ast,
                        // Go compileStyleField uses a raw %s between literal quotes.
                        format!("invalid style keyword: \"{spelling}\""),
                    ));
                }
                continue;
            };
            if self.connection_icon_style && name == "animated" {
                let composite = matches!(
                    self.compiler.arena.node(field),
                    Node::Field(field) if field.composite.is_some()
                );
                let Some(primary) = self.compiler.arena.primary(field) else {
                    self.field_error(
                        field,
                        "connection icon.style.animated requires a single value",
                    );
                    continue;
                };
                if composite {
                    self.field_error(
                        field,
                        "connection icon.style.animated requires a single value",
                    );
                    continue;
                }
                let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
                    continue;
                };
                if let Err(err) = d2_rs_core::connection_icon::parse_connection_icon_animation(
                    &scalar.value.scalar_string(),
                ) {
                    if let Some(ast) = scalar.value.unbox() {
                        self.errors.push(error(&ast, err.to_string()));
                    }
                }
                continue;
            }
            let Some(primary) = self.compiler.arena.primary(field) else {
                continue;
            };
            let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
                continue;
            };
            let value = scalar.value.scalar_string();
            let message = match name {
                "opacity" => d2_rs_core::parse_d2_float(&value)
                    .is_none_or(|number| !number.is_finite() || !(0.0..=1.0).contains(&number))
                    .then_some("expected \"opacity\" to be a number between 0.0 and 1.0"),
                "stroke-width" => invalid_integer(&value, 0, 15)
                    .then_some("expected \"stroke-width\" to be a number between 0 and 15"),
                "stroke-dash" => invalid_integer(&value, 0, 10)
                    .then_some("expected \"stroke-dash\" to be a number between 0 and 10"),
                "border-radius" => invalid_integer(&value, 0, i64::MAX)
                    .then_some("expected \"border-radius\" to be a number greater or equal to 0"),
                "font-size" => invalid_integer(&value, 8, 100)
                    .then_some("expected \"font-size\" to be a number between 8 and 100"),
                "fill-pattern" => {
                    let lower = go_lowercase(value.as_bytes());
                    (!["none", "dots", "lines", "grain", "paper"]
                        .iter()
                        .any(|allowed| lower == allowed.as_bytes()))
                    .then_some(
                        "expected \"fill-pattern\" to be one of: none, dots, lines, grain, paper",
                    )
                }
                "text-transform" => {
                    let lower = go_lowercase(value.as_bytes());
                    (!["none", "uppercase", "lowercase", "capitalize"]
                        .iter()
                        .any(|allowed| lower == allowed.as_bytes()))
                    .then_some("expected \"text-transform\" to be one of (none, uppercase, lowercase, capitalize)")
                }
                _ => None,
            };
            if matches!(name, "stroke" | "fill" | "font-color")
                && !super::style_colors::valid_color(&value)
            {
                if let Some(ast) = scalar.value.unbox() {
                    self.errors.push(error(&ast, format!(
                        "expected \"{name}\" to be a valid named color (\"orange\"), a hex code (\"#f0ff3a\"), or a gradient (\"linear-gradient(red, blue)\")"
                    )));
                }
            } else if name == "font" {
                let lower = go_lowercase(value.as_bytes());
                if lower != b"default"
                    && lower != b"mono"
                    && let Some(ast) = scalar.value.unbox()
                {
                    self.errors.push(error(
                        &ast,
                        format!("\"{value}\" is not a valid font in our system"),
                    ));
                }
            } else if let Some(message) = message {
                if let Some(ast) = scalar.value.unbox() {
                    self.errors.push(error(&ast, message));
                }
            } else if matches!(
                name,
                "shadow"
                    | "3d"
                    | "multiple"
                    | "animated"
                    | "bold"
                    | "italic"
                    | "underline"
                    | "filled"
                    | "double-border"
            ) && d2_rs_core::parse_d2_bool(&value).is_none()
                && let Some(ast) = scalar.value.unbox()
            {
                self.errors.push(error(
                    &ast,
                    format!("expected \"{name}\" to be true or false"),
                ));
            }
        }
    }
    fn annotation_holder(&self, field: NodeId) -> AnnotationHolder {
        let Some(map) = self.compiler.arena.parent(field) else {
            return AnnotationHolder::Board;
        };
        let Some(holder) = self.compiler.arena.parent(map) else {
            return AnnotationHolder::Board;
        };
        match self.compiler.arena.node(holder) {
            Node::Edge(_) => AnnotationHolder::Edge(holder),
            Node::Field(_) if self.compiler.arena.root(holder) => AnnotationHolder::Board,
            _ => AnnotationHolder::Shape,
        }
    }

    fn scalar_field_name(&self, field: NodeId) -> String {
        match self.compiler.arena.node(field) {
            Node::Field(node) => node.name.scalar_string(),
            _ => String::new(),
        }
    }

    fn validate_annotation(&mut self, field: NodeId) {
        const HINT: &str = ". If \"annotation\" is the name of a shape here, quote it";
        if let Node::Field(node) = self.compiler.arena.node(field)
            && let Some(composite) = node.composite
            && matches!(self.compiler.arena.node(composite), Node::Array(_))
        {
            self.field_error(
                field,
                "annotation takes text, a map of shape, near and style, or both; not a list",
            );
            return;
        }
        if self.compiler.arena.primary(field).is_none() && self.compiler.arena.map(field).is_none()
        {
            self.field_error(field, "reserved field \"annotation\" must have a value");
            return;
        }
        let Some(map) = self.compiler.arena.map(field) else {
            if let Some(primary) = self.compiler.arena.primary(field) {
                self.validate_annotation_markdown(field, primary);
            }
            return;
        };
        if let Some(primary) = self.compiler.arena.primary(field)
            && !self.validate_annotation_markdown(field, primary)
        {
            return;
        }
        let holder = self.annotation_holder(field);
        for child in self.fields(map) {
            match self.field_keyword(child) {
                Some("shape" | "near") => {
                    self.validate_annotation_value(child, holder, HINT);
                }
                Some("style") => self.validate_annotation_style(child),
                _ => {
                    let name = self.scalar_field_name(child);
                    self.field_error(
                        child,
                        format!(
                            "unexpected field {name} in annotation, expected shape, near or style{HINT}"
                        ),
                    );
                }
            }
        }
        if matches!(
            self.compiler.arena.node(map),
            Node::Map(body) if !body.edges.as_ref().is_none_or(Vec::is_empty)
        ) && let Some(node) = self.field_error_node(field)
        {
            self.errors.push(error(&node, "unexpected edges in map"));
        }
    }

    fn validate_annotation_value(&mut self, field: NodeId, _holder: AnnotationHolder, hint: &str) {
        let keyword = self.field_keyword(field).unwrap_or("shape");
        let Node::Field(node) = self.compiler.arena.node(field) else {
            return;
        };
        if node.primary.is_none() || node.composite.is_some() {
            self.field_error(
                field,
                format!("annotation {keyword} must be a single value"),
            );
            return;
        }
        let Some(primary) = self.compiler.arena.primary(field) else {
            return;
        };
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return;
        };
        if scalar.value.null.is_some() {
            return;
        }
        let original = scalar.value.scalar_string();
        let value =
            String::from_utf8(go_lowercase(original.as_bytes())).unwrap_or(original.clone());
        let shapes = d2_rs_core::ast::keywords::ANNOTATION_SHAPES;
        let positions = d2_rs_core::ast::keywords::ANNOTATION_POSITIONS;
        if keyword == "shape" {
            if !shapes.contains(&value.as_str()) {
                let shape_hint = if valid_shape(value.as_bytes()) {
                    hint
                } else {
                    ""
                };
                if let Some(node) = scalar.value.unbox() {
                    self.errors.push(error(
                        &node,
                        format!(
                            "unknown annotation shape \"{original}\", expected one of: {}{shape_hint}",
                            shapes.join(", ")
                        ),
                    ));
                }
            }
        } else if !positions.contains(&value.as_str()) {
            if let Some(node) = scalar.value.unbox() {
                self.errors.push(error(
                    &node,
                    format!(
                        "invalid annotation near \"{original}\", expected one of: {}{hint}",
                        positions.join(", ")
                    ),
                ));
            }
        }
    }

    fn validate_applied_annotation(&mut self, node: NodeId, board_root: NodeId, edge: bool) {
        let Some(compiled) = super::annotation::compile_annotation(self.compiler, node, edge)
        else {
            return;
        };
        let holder = if edge {
            AnnotationHolder::Edge(node)
        } else if node == board_root || self.is_board_map(node) {
            AnnotationHolder::Board
        } else {
            AnnotationHolder::Shape
        };
        if let Some(shape) = compiled.annotation.shape.clone()
            && let Some(field) = compiled.shape_field
        {
            self.applied_shape_holder(field, holder, &shape, board_root);
        }
        if compiled.annotation.position.is_some()
            && let Some(field) = compiled.position_field
            && matches!(holder, AnnotationHolder::Board)
        {
            self.key_error(
                field,
                "a board's annotation is its caption and is always placed below the diagram",
            );
        }
    }

    fn applied_shape_holder(
        &mut self,
        field: NodeId,
        holder: AnnotationHolder,
        value: &str,
        board_root: NodeId,
    ) {
        match holder {
            AnnotationHolder::Board => {
                self.key_error(
                    field,
                    "a board's annotation is its caption and has no shape",
                );
            }
            AnnotationHolder::Shape if value == "trace" => {
                self.key_error(
                    field,
                    "annotation shape \"trace\" follows a connection; on a shape use circle, box, underline, brace, cross, highlight, arrow or lasso",
                );
            }
            AnnotationHolder::Edge(edge) => {
                if !matches!(value, "trace" | "cross" | "arrow" | "highlight") {
                    self.key_error(
                        field,
                        format!(
                            "annotation shape \"{value}\" marks a shape; on a connection use trace, cross, highlight or arrow"
                        ),
                    );
                } else if value == "highlight" && !self.edge_can_highlight(edge, board_root) {
                    self.key_error(
                        field,
                        "annotation shape \"highlight\" runs over a label, and this connection has none; use trace to mark its route",
                    );
                }
            }
            AnnotationHolder::Shape => {}
        }
    }

    fn is_board_map(&self, map: NodeId) -> bool {
        self.compiler
            .arena
            .parent(map)
            .and_then(|field| self.field_keyword(field))
            .is_some_and(|name| matches!(name, "layers" | "scenarios" | "steps"))
    }

    fn edge_can_highlight(&self, edge: NodeId, board_root: NodeId) -> bool {
        if self.edge_has_label(edge) {
            return true;
        }
        let map = self.compiler.arena.map(edge).unwrap_or(edge);
        if let Some(label) = self.effective_field(map, board_root, &["label"]) {
            return self.field_text(label).is_some_and(|text| !text.is_empty());
        }
        // Go hasPendingLinkLabel: an explicit label, even empty, keeps the link
        // from becoming the label; the link counts only after board-link
        // resolution (missing and self board links resolve to none).
        if self.compiler.arena.primary(edge).is_some() {
            return false;
        }
        let _session = self.compiler.graph_field_session();
        super::graph::resolved_link(self.compiler, board_root, edge, true)
            .is_some_and(|text| !text.is_empty())
    }

    fn validate_annotation_markdown(&mut self, field: NodeId, primary: NodeId) -> bool {
        let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
            return true;
        };
        let Some(key) = self.compiler.arena.last_primary_key(field) else {
            return true;
        };
        let text = scalar.value.scalar_string();
        if let Some(block) = scalar.value.block_string.as_ref() {
            let raw_tag = block.read().tag.clone();
            let tag = match raw_tag.as_str() {
                "md" => "markdown",
                other => other,
            };
            if tag != "markdown" {
                self.errors.push(error(
                    &ast::Child::Key(key),
                    format!("annotation text is Markdown, not \"{raw_tag}\""),
                ));
                return false;
            }
            if text.trim().is_empty() {
                self.errors
                    .push(error(&ast::Child::Key(key), "block string cannot be empty"));
                return false;
            }
        }
        let html = d2_rs_text::markdown::html::render_markdown_html_bytes(text.as_bytes());
        let html_text = String::from_utf8_lossy(&html);
        let (dom, body) = d2_rs_text::markdown::html_tree::parse_document(&html_text);
        let root = dom.node(body).parent.unwrap_or(body);
        if let Err(message) =
            d2_rs_text::markdown::html_tree::validate_markdown_svg_nodes(&dom, root)
        {
            self.errors.push(error(&ast::Child::Key(key), message));
            return false;
        }
        if let Err(message) = d2_rs_text::xml::validate_markdown_html_bytes(&html) {
            self.errors.push(error(
                &ast::Child::Key(key),
                format!("malformed Markdown: {message}"),
            ));
            return false;
        }
        true
    }

    fn validate_annotation_style(&mut self, field: NodeId) {
        let Some(map) = self.compiler.arena.map(field) else {
            self.last_ref_error(
                field,
                "\"style\" expected to be set to a map of key-values, or contain an additional keyword like \"style.stroke: red\"",
            );
            return;
        };
        let fields = self.fields(map);
        if fields.is_empty() {
            self.last_ref_error(
                field,
                "\"style\" expected to be set to a map of key-values, or contain an additional keyword like \"style.stroke: red\"",
            );
            return;
        }
        for style in fields {
            let Some(name) = self.field_keyword(style) else {
                self.last_ref_error(
                    style,
                    "an annotation can only style its \"stroke\", the color of the pen, and its \"font-color\", the color of the text alone",
                );
                continue;
            };
            if name != "stroke" && name != "font-color" {
                self.last_ref_error(
                    style,
                    "an annotation can only style its \"stroke\", the color of the pen, and its \"font-color\", the color of the text alone",
                );
                continue;
            }
            let Some(primary) = self.compiler.arena.primary(style) else {
                continue;
            };
            let Node::Scalar(scalar) = self.compiler.arena.node(primary) else {
                continue;
            };
            if scalar.value.null.is_some() {
                continue;
            }
            let value = scalar.value.scalar_string();
            if super::style_colors::gradient_parts(&value).is_some()
                || !super::style_colors::valid_color(&value)
            {
                if let Some(node) = scalar.value.unbox() {
                    self.errors.push(error(
                        &node,
                        format!(
                            "expected \"{name}\" to be a valid named color (\"orange\") or a hex code (\"#f0ff3a\")"
                        ),
                    ));
                }
            }
        }
    }

    fn edge_has_label(&self, edge: NodeId) -> bool {
        self.compiler.arena.primary(edge).is_some_and(|primary| {
            matches!(self.compiler.arena.node(primary), Node::Scalar(scalar) if !scalar.value.scalar_string().is_empty())
        })
    }

    fn sql_table_shape_field(&self, field: NodeId) -> bool {
        self.compiler.arena.primary(field).is_some_and(|primary| {
            matches!(self.compiler.arena.node(primary), Node::Scalar(scalar)
                if super::graph::canonical_internal_shape(&scalar.value.scalar_bytes()) == b"sql_table")
        })
    }

    fn validate_sql_shape_options(&mut self, table_map: NodeId, shape_field: NodeId) {
        let Some(composite) = (match self.compiler.arena.node(shape_field) {
            Node::Field(holder) => holder.composite,
            _ => None,
        }) else {
            return;
        };
        let Node::Map(options) = self.compiler.arena.node(composite) else {
            self.field_error(
                shape_field,
                "reserved field shape does not accept composite",
            );
            return;
        };
        if let Some(edge) = options
            .edges
            .as_ref()
            .and_then(|edges| edges.first())
            .copied()
            && let Some(node) = self
                .compiler
                .arena
                .last_ref(edge)
                .and_then(|reference| reference.ast())
        {
            self.errors.push(error(
                &node,
                "sql-table shape options cannot contain connections",
            ));
            return;
        }
        let mut key = None;
        for option in options.fields.clone().unwrap_or_default() {
            let name = self.scalar_field_name(option);
            let unquoted = matches!(
                self.compiler.arena.node(option),
                Node::Field(node) if node.name.unquoted_string.is_some()
            );
            if unquoted && equal_fold(name.as_bytes(), b"primary-key") {
                key = Some(option);
            } else {
                self.field_error(option, format!("unknown sql-table shape option \"{name}\""));
            }
        }
        if let Some(key) = key {
            self.validate_primary_key(table_map, key);
        }
    }

    fn validate_primary_key(&mut self, table_map: NodeId, key: NodeId) {
        let Node::Field(holder) = self.compiler.arena.node(key) else {
            return;
        };
        let has_primary = holder.primary.is_some();
        let values = match holder.composite.and_then(|composite| {
            match self.compiler.arena.node(composite) {
                Node::Array(array) => Some(array.values.clone().unwrap_or_default()),
                _ => None,
            }
        }) {
            Some(values) if !has_primary && values.len() != 1 => values,
            _ => {
                self.field_error(
                    key,
                    "shape.primary-key must be an empty array or an array of at least two column names",
                );
                return;
            }
        };
        if values.is_empty() {
            return;
        }
        let columns = self.table_column_names(table_map);
        for (name, column) in &columns {
            if self.column_has_primary_key(*column) {
                self.field_error(
                    key,
                    format!(
                        "shape.primary-key cannot be used with a primary-key constraint on column \"{name}\""
                    ),
                );
                return;
            }
        }
        let mut seen = HashSet::new();
        for value in values {
            let Node::Scalar(scalar) = self.compiler.arena.node(value) else {
                self.field_error(key, "shape.primary-key entries must be column names");
                return;
            };
            if scalar.value.null.is_some() {
                if let Some(node) = scalar.value.unbox() {
                    self.errors.push(error(
                        &node,
                        "shape.primary-key entries must be column names",
                    ));
                }
                return;
            }
            let name = scalar.value.scalar_string();
            let folded = go_lowercase(name.as_bytes());
            let Some(index) = columns
                .iter()
                .position(|(column, _)| go_lowercase(column.as_bytes()) == folded)
            else {
                if let Some(node) = scalar.value.unbox() {
                    self.errors.push(error(
                        &node,
                        format!("column \"{name}\" in shape.primary-key does not exist"),
                    ));
                }
                return;
            };
            if !seen.insert(index) {
                if let Some(node) = scalar.value.unbox() {
                    self.errors.push(error(
                        &node,
                        format!("column \"{name}\" appears more than once in shape.primary-key"),
                    ));
                }
                return;
            }
        }
    }

    fn table_column_names(&self, table_map: NodeId) -> Vec<(String, NodeId)> {
        self.fields(table_map)
            .into_iter()
            .filter(|field| self.field_keyword(*field).is_none())
            .map(|field| (self.scalar_field_name(field), field))
            .collect()
    }

    fn column_has_primary_key(&self, column: NodeId) -> bool {
        let Some(map) = self.compiler.arena.map(column) else {
            return false;
        };
        self.fields(map).into_iter().any(|field| {
            self.field_keyword(field) == Some("constraint")
                && self
                    .constraint_values(field)
                    .iter()
                    .any(|value| matches!(value.as_str(), "primary_key" | "primary-key"))
        })
    }

    fn constraint_values(&self, field: NodeId) -> Vec<String> {
        let mut values = Vec::new();
        if let Some(primary) = self.compiler.arena.primary(field)
            && let Node::Scalar(scalar) = self.compiler.arena.node(primary)
        {
            values.push(scalar.value.scalar_string());
        }
        if let Node::Field(holder) = self.compiler.arena.node(field)
            && let Some(composite) = holder.composite
            && let Node::Array(array) = self.compiler.arena.node(composite)
        {
            for value in array.values.as_deref().unwrap_or_default() {
                if let Node::Scalar(scalar) = self.compiler.arena.node(*value) {
                    values.push(scalar.value.scalar_string());
                }
            }
        }
        values
    }
}

#[derive(Clone, Copy)]
enum AnnotationHolder {
    Board,
    Shape,
    Edge(NodeId),
}

fn invalid_integer(value: &str, minimum: i64, maximum: i64) -> bool {
    // Go strconv.Atoi on the pinned 64-bit host uses signed decimal,
    // including an optional sign, with no whitespace/base prefixes/underscores.
    value
        .parse::<i64>()
        .map_or(true, |number| number < minimum || number > maximum)
}

pub(super) fn valid_shape(shape: &[u8]) -> bool {
    // compileReserved accepts the union of d2target.Shapes and Arrowheads.
    // In particular, empty/default and ordinary object shapes are valid
    // here; TALA's narrower adapter validation is a separate boundary.
    const SHAPES: &[&str] = &[
        "rectangle",
        "square",
        "page",
        "parallelogram",
        "document",
        "cylinder",
        "queue",
        "package",
        "step",
        "callout",
        "stored_data",
        "stored-data",
        "person",
        "c4-person",
        "diamond",
        "oval",
        "circle",
        "hexagon",
        "cloud",
        "text",
        "code",
        "class",
        "sql_table",
        "sql-table",
        "image",
        "sequence_diagram",
        "sequence-diagram",
        "sequence-diagram-checkpoint",
        "actor",
        "actor-group",
        "edge-group",
        "hierarchy",
    ];
    const ARROWHEADS: &[&str] = &[
        "none",
        "arrow",
        "triangle",
        "diamond",
        "circle",
        "box",
        "cross",
        "cf-one",
        "cf-many",
        "cf-one-required",
        "cf-many-required",
    ];
    // d2target.IsShape and the Arrowheads map use exact comparisons after
    // canonicalization (d2target.go:1830).
    shape.is_empty()
        || SHAPES.iter().any(|known| shape == known.as_bytes())
        || ARROWHEADS.iter().any(|known| shape == known.as_bytes())
}

#[cfg(test)]
mod tests {
    use crate::{
        compiler::{GraphCompileError, compile_ir, lower_graph},
        parse,
    };
    use d2_rs_core::ast::{Error, Shared};

    fn diagnostics(source: &str) -> Vec<Error> {
        let parsed = parse("validation.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compile_ir(Shared::new(parsed.map)).expect("translated IR");
        assert!(
            compiler.errors.is_empty(),
            "graph attributes must remain valid IR: {:?}",
            compiler.errors
        );
        match lower_graph(&compiler, root) {
            Ok(_) => Vec::new(),
            Err(GraphCompileError::InvalidAttributes(errors)) => errors,
            Err(error) => panic!("unexpected graph error: {error}"),
        }
    }

    #[test]
    fn dimension_validation_preserves_class_precedence_and_error_order() {
        // Pinned compile.go:1516 only compares circle/square dimensions.
        // Complete diagnostics verified against the pinned Go CLI.
        let cases: &[(&str, &[&str])] = &[
            ("a: {shape: rectangle; width: 80; height: 90}\n", &[]),
            (
                "a: {shape: circle; width: 80; height: 90}\n",
                &[
                    "validation.d2:1:20: width and height must be equal for circle shapes",
                    "validation.d2:1:31: width and height must be equal for circle shapes",
                ],
            ),
            (
                "classes: {size: {width: 80; height: 90}}\na: {class: size; shape: square; width: 90}\n",
                &[],
            ),
            (
                "classes: {first: {width: 80; height: 90}; last: {width: 90}}\na: {class: [first; last]; shape: square; height: 90}\n",
                &[],
            ),
            (
                "classes: {size: {width: 80; height: 90}}\na: {class: size; shape: circle; width}\n",
                &["validation.d2:2:33: reserved field \"width\" must have a value"],
            ),
            (
                "a: {shape: rectangle; width: x; height: 90}\nb -> c: {target-arrowhead.shape: bad}\n",
                &[
                    "validation.d2:1:30: non-integer width \"x\": strconv.Atoi: parsing \"x\": invalid syntax",
                    "validation.d2:2:34: unknown shape \"bad\"",
                ],
            ),
            ("a: {shape: circle; \"width\": 80; height: 90}\n", &[]),
            // compile.go:1559 passes ScalarString to HasChild; d2graph's
            // EnsureChild stores FormatKeyPath IDs instead. These names
            // therefore skip recursive validateKeys, as the pinned CLI does.
            (r"a\nb: {shape: circle; width: 80; height: 90}", &[]),
            (r#""a.b": {shape: circle; width: 80; height: 90}"#, &[]),
            (r"a: {b\nc: {shape: circle; width: 80; height: 90}}", &[]),
            (r#""width": {shape: circle; width: 80; height: 90}"#, &[]),
            ("a\\nb.width: 80\na\\nb.height: 90\n*.shape: circle\n", &[]),
            (
                "classes: {size: {width: 80; height: 90}}\nlayers: {child: {classes: {size: {width: 90; height: 90}}; a: {class: size; shape: circle; width: 90}}}\n",
                &[],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }
    #[test]
    fn sequence_placement_matches_v0101_sentences_and_order() {
        // compile.go compileBoard: preprocess aborts before compileMap;
        // placement precedes grid capacity and validateKeys. Sentences and
        // columns checked against d2-v0.10.1-release.
        let cases: &[(&str, &[&str])] = &[
            (
                "shape: edge-group\n",
                &[
                    "validation.d2:1:1: edge-group must be inside a sequence-diagram or another edge-group",
                ],
            ),
            (
                "shape: actor\n",
                &[
                    "validation.d2:1:1: shape actor must be a descendant of a sequence-diagram actor",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: actor}\n",
                &[
                    "validation.d2:2:5: shape actor must be a descendant of a sequence-diagram actor",
                ],
            ),
            (
                "shape: sequence-diagram\na: actor\na.n: {shape: page\n  x: y}\n",
                &[
                    "validation.d2:3:7: sequence diagram notes, events, and repeated actors cannot have children",
                ],
            ),
            (
                "shape: sequence-diagram\na: actor\na.e: {shape: rectangle\n  x: y}\n",
                &[
                    "validation.d2:3:7: sequence diagram notes, events, and repeated actors cannot have children",
                ],
            ),
            (
                "shape: sequence-diagram\na: actor\na.n: {shape: page}\na.n -> b\n",
                &["validation.d2:4:1: sequence diagram messages can only connect actors or spans"],
            ),
            (
                "s1: {shape: sequence-diagram\n  a: {n: {shape: page}}}\ns1.a.n -> outside\n",
                &[
                    "validation.d2:3:1: external sequence connections must attach to a participant header; s1.a.n is not a participant",
                ],
            ),
            (
                "s1: {shape: sequence-diagram\n  a: {\"b c\": {shape: page}}}\ns1.a.\"b c\" -> out\n",
                &[
                    "validation.d2:3:1: external sequence connections must attach to a participant header; s1.a.b c is not a participant",
                ],
            ),
            (
                "box: {\n  s1: {shape: sequence-diagram\n    a: {n: {shape: page}}}\n}\nbox.s1.a.n -> out\n",
                &[
                    "validation.d2:5:1: external sequence connections must attach to a participant header; box.s1.a.n is not a participant",
                ],
            ),
            (
                "shape: sequence-diagram\ndirection: right\n",
                &[
                    "validation.d2:2:1: sequence-diagram lays out messages from top to bottom; direction must be down",
                ],
            ),
            (
                "shape: sequence-diagram\ndirection: up\ng: {shape: edge-group; width: 10}\n",
                &[
                    "validation.d2:2:1: sequence-diagram lays out messages from top to bottom; direction must be down",
                    "validation.d2:3:24: edge-group width is determined by its participants",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group; width: 10}\n",
                &["validation.d2:2:24: edge-group width is determined by its participants"],
            ),
            (
                "classes: {g: {width: 10}}\nshape: sequence-diagram\nn: {class: g; shape: edge-group}\n",
                &["validation.d2:1:15: edge-group width is determined by its participants"],
            ),
            (
                "shape: edge-group\ng: {shape: edge-group}\n",
                &[
                    "validation.d2:1:1: edge-group must be inside a sequence-diagram or another edge-group",
                    "validation.d2:2:5: edge-group must be inside a sequence-diagram or another edge-group",
                ],
            ),
            (
                "shape: edge-group\nwidth: 10\n",
                &[
                    "validation.d2:2:1: edge-group width is determined by its participants",
                    "validation.d2:1:1: edge-group must be inside a sequence-diagram or another edge-group",
                ],
            ),
            (
                "shape: sequence-diagram-checkpoint\n",
                &[
                    "validation.d2:1:1: sequence-diagram-checkpoint must be inside a sequence-diagram, frame, or branch",
                ],
            ),
            (
                "shape: sequence-diagram\nc: {shape: sequence-diagram-checkpoint\n  x: y}\n",
                &["validation.d2:2:5: sequence-diagram-checkpoint cannot have children"],
            ),
            (
                "shape: sequence-diagram\nc: {shape: sequence-diagram-checkpoint; near: top-left}\n",
                &[
                    "validation.d2:2:47: sequence-diagram-checkpoint is positioned by its declaration on the timeline",
                ],
            ),
            (
                "c: {shape: sequence-diagram-checkpoint\n  x: y\n  near: top-left}\n",
                &[
                    "validation.d2:1:5: sequence-diagram-checkpoint must be inside a sequence-diagram, frame, or branch",
                    "validation.d2:1:5: sequence-diagram-checkpoint cannot have children",
                    "validation.d2:3:9: sequence-diagram-checkpoint is positioned by its declaration on the timeline",
                ],
            ),
            (
                "shape: actor-group\n",
                &[
                    "validation.d2:1:1: actor-group must be inside a sequence-diagram or another actor-group",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group\n  ag: {shape: actor-group}}\n",
                &[],
            ),
            ("shape: sequence-diagram\na: {s}\na.s -> b\n", &[]),
            (
                "shape: sequence-diagram\ng: {shape: edge-group\n  a: actor\n  b: actor}\na -> b\n",
                &[],
            ),
            (
                "shape: sequence-diagram\na: {s: {shape: rectangle}}\na.s -> b\n",
                &["validation.d2:3:1: sequence diagram messages can only connect actors or spans"],
            ),
            (
                "shape: sequence-diagram\na -> b: {label.near: top-left}\n",
                &[
                    "validation.d2:2:10: sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
                ],
            ),
            (
                "shape: sequence-diagram\na -> b: {label.near: outside-top-left}\n",
                &[],
            ),
            (
                "classes: {m: {label.near: top-left}}\nshape: sequence-diagram\na -> b: {class: m}\n",
                &[
                    "validation.d2:1:15: sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
                ],
            ),
            (
                "classes: {m: {label.near: outside-top-left}}\nshape: sequence-diagram\na -> b: {class: m; label.near: top-right}\n",
                &[
                    "validation.d2:3:20: sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
                ],
            ),
            (
                "classes: {m: {label.near: top-left}}\nshape: sequence-diagram\na -> b: {class: m; label.near: null}\n",
                &[
                    "validation.d2:1:15: sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
                ],
            ),
            (
                "classes: {a: {label.near: outside-top-left}; b: {label.near: top-left}}\nshape: sequence-diagram\nx -> y: {class: [a; b]}\n",
                &[
                    "validation.d2:1:50: sequence message label.near must use outside-top, center, or outside-bottom with left, center, or right",
                ],
            ),
            (
                "shape: sequence-diagram\na: {n: {shape: page}}\na.n -> b: {label.near: top-left}\n",
                &["validation.d2:3:1: sequence diagram messages can only connect actors or spans"],
            ),
            (
                "shape: sequence-diagram\ngrid-rows: 0\na: {n: {shape: page}}\na.n -> b\n",
                &[
                    "validation.d2:2:12: grid-rows must be a positive integer: \"0\"",
                    "validation.d2:4:1: sequence diagram messages can only connect actors or spans",
                ],
            ),
            (
                "shape: edge-group\ngrid-rows: 0\n",
                &[
                    "validation.d2:2:12: grid-rows must be a positive integer: \"0\"",
                    "validation.d2:1:1: edge-group must be inside a sequence-diagram or another edge-group",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: sequence-diagram}\n",
                &[
                    "validation.d2:2:1: actors in sequence diagrams cannot themselves be sequence diagrams: a",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: sequence-diagram}\ng: {shape: edge-group; width: 1}\n",
                &[
                    "validation.d2:2:1: actors in sequence diagrams cannot themselves be sequence diagrams: a",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: sequence-diagram}\nx.style.opacity: 2\n",
                &[
                    "validation.d2:2:1: actors in sequence diagrams cannot themselves be sequence diagrams: a",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group {branched: true}\n  a -> b}\n",
                &[
                    "validation.d2:3:3: place messages inside a named branch of the branched edge-group",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group {branched: true}\n  alt: {shape: rectangle}}\n",
                &[
                    "validation.d2:3:3: a branch cannot have a shape; place nested shapes inside the branch",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group {branched: true}\n  alt.shape: rectangle\n}\n",
                &[
                    "validation.d2:3:3: a branch cannot have a shape; place nested shapes inside the branch",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: edge-group}\ng: {shape: edge-group\n  a: actor}\n",
                &[
                    "validation.d2:4:3: sequence diagram actor \"a\" conflicts with an edge-group of the same name",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: sequence-diagram-checkpoint}\ng: {shape: edge-group\n  a: actor}\n",
                &[
                    "validation.d2:4:3: sequence diagram actor \"a\" conflicts with a checkpoint of the same name",
                ],
            ),
            (
                "shape: sequence-diagram\nA: {shape: edge-group}\ng: {shape: edge-group\n  a: actor}\n",
                &[
                    "validation.d2:4:3: sequence diagram actor \"a\" conflicts with an edge-group of the same name",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group\n  a: actor}\nh: {shape: edge-group\n  a: other}\n",
                &[],
            ),
            (
                "shape: sequence_diagram\na: {shape: edge-group}\n",
                &[
                    "validation.d2:2:5: edge-group must be inside a sequence-diagram or another edge-group",
                ],
            ),
            (
                "shape: sequence-diagram\na: {n: {shape: page}}\nb: {m: {shape: rectangle}}\na.n -> b\nb.m -> a\n",
                &[
                    "validation.d2:4:1: sequence diagram messages can only connect actors or spans",
                    "validation.d2:5:1: sequence diagram messages can only connect actors or spans",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group\n  a: {n: {shape: page}}\n  a.n -> b}\nc.m -> d\nc: {m: {shape: page}}\n",
                &[
                    "validation.d2:4:3: sequence diagram messages can only connect actors or spans",
                    "validation.d2:5:1: sequence diagram messages can only connect actors or spans",
                ],
            ),
            (
                "layers: {one: {shape: sequence-diagram\nx: {shape: sequence-diagram}}}\n",
                &[
                    "validation.d2:2:1: actors in sequence diagrams cannot themselves be sequence diagrams: x",
                ],
            ),
            (
                "shape: sequence-diagram\na: {shape: sequence-diagram}\nlayers: {one: {x: {shape: sequence-diagram}}}\n",
                &[
                    "validation.d2:2:1: actors in sequence diagrams cannot themselves be sequence diagrams: a",
                ],
            ),
            (
                "shape: sequence-diagram\nx: {shape: actor}\na: {n: {shape: page\n  z: 1}}\n",
                &[
                    "validation.d2:2:5: shape actor must be a descendant of a sequence-diagram actor",
                    "validation.d2:3:9: sequence diagram notes, events, and repeated actors cannot have children",
                ],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group {branched: true}\n  alt: {\n    c: {shape: sequence-diagram-checkpoint}\n  }}\n",
                &[],
            ),
            (
                "shape: sequence-diagram\ng: {shape: edge-group {branched: true}\n  alt: {\n    inner: {shape: edge-group}\n  }}\n",
                &[],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }
    // d2ir matchesCanonicalFilterValue (d2ir/compile.go:2409-2437): shape and
    // constraint filters compare canonical names, so case and the deprecated
    // underscore spellings match in either direction.
    #[test]
    fn shape_and_constraint_filters_match_canonical_names() {
        let cases: &[(&str, bool)] = &[
            (
                "a.shape: sql-table\n*: {&shape: SQL_TABLE; style.opacity: 5}\n",
                true,
            ),
            (
                "a.shape: sql_table\n*: {&shape: sql-table; style.opacity: 5}\n",
                true,
            ),
            (
                "a.shape: Stored_Data\n*: {&shape: stored-*; style.opacity: 5}\n",
                true,
            ),
            ("a\n*: {&shape: RECTANGLE; style.opacity: 5}\n", true),
            (
                "a.shape: circle\n*: {&shape: sql_table; style.opacity: 5}\n",
                false,
            ),
            (
                "a.label: SQL_TABLE\n*: {&label: sql-table; style.opacity: 5}\n",
                false,
            ),
            (
                "t: {shape: sql-table; c: int {constraint: primary_key}}\nt.*: {&constraint: primary-key; style.opacity: 5}\n",
                true,
            ),
            (
                "t: {shape: sql-table; c: int {constraint: [unique; foreign-key]}}\nt.*: {&constraint: foreign_key; style.opacity: 5}\n",
                true,
            ),
            (
                "t: {shape: sql-table; c: int {constraint: Primary_Key}}\nt.*: {&constraint: primary-key; style.opacity: 5}\n",
                false,
            ),
        ];
        for (source, matched) in cases {
            let messages: Vec<String> = diagnostics(source)
                .iter()
                .map(|error| error.message.clone())
                .collect();
            assert_eq!(
                messages
                    .iter()
                    .any(|message| message.contains("\"opacity\"")),
                *matched,
                "{source:?}: {messages:?}"
            );
        }
    }
    // c.errorf(f.LastRef().AST(), ...) points at the keyword's own string in
    // a dotted key: d2compiler/compile.go:927-931, 1701 and annotation.go:112.
    #[test]
    fn last_reference_errors_point_at_the_keyword_string() {
        let cases: &[(&str, &str)] = &[
            (
                "c.elk-layer-constraint: {x}\n",
                "validation.d2:1:3: elk-layer-constraint expects first, last or none",
            ),
            (
                "a -> b: {\n  target-arrowhead.annotation: no\n}\n",
                "validation.d2:2:20: an arrowhead cannot be annotated; annotate its connection",
            ),
            (
                "b.annotation.style\n",
                "validation.d2:1:14: \"style\" expected to be set to a map of key-values, or contain an additional keyword like \"style.stroke: red\"",
            ),
            (
                "a -> b: hi {\n  annotation: note\n  annotation.style.fill: red\n}\n",
                "validation.d2:3:20: an annotation can only style its \"stroke\", the color of the pen, and its \"font-color\", the color of the text alone",
            ),
        ];
        for (source, expected) in cases {
            let messages: Vec<String> = diagnostics(source)
                .iter()
                .map(|error| error.message.clone())
                .collect();
            assert!(
                messages.iter().any(|message| message == expected),
                "{source:?}: {messages:?}"
            );
        }
    }
    // compileMap checks shape options after compileMapFields and before the
    // map's edges: d2compiler/compile.go:633-665.
    #[test]
    fn shape_option_errors_follow_the_objects_field_errors() {
        let cases: &[(&str, &[&str])] = &[
            (
                "x: {\n  shape: sql-table {bogus: 1}\n  style.opacity: 5\n}\n",
                &[
                    "OP(3:18)",
                    "validation.d2:2:21: unknown sql-table shape option \"bogus\"",
                ],
            ),
            (
                "x: {\n  shape: image {bogus: 1}\n  icon: https://a.b/c.png\n  style.opacity: 5\n}\n",
                &[
                    "OP(4:18)",
                    "validation.d2:2:17: unknown image shape option \"bogus\"",
                ],
            ),
            (
                "x: {\n  shape: sequence-diagram {bogus: 1}\n  a: {style.opacity: 5}\n  a -> b: {style.opacity: 6}\n}\n",
                &[
                    "OP(3:22)",
                    "validation.d2:2:28: unknown sequence diagram shape option \"bogus\" (available: numbered, mirrored)",
                    "OP(4:27)",
                ],
            ),
            (
                "x: {\n  shape: sql-table {bogus: 1}\n  a: int {b}\n}\n",
                &[
                    "validation.d2:3:11: sql-table columns cannot have children",
                    "validation.d2:2:21: unknown sql-table shape option \"bogus\"",
                ],
            ),
            (
                "classes: {\n  c: {\n    shape: sql-table {bogus: 1}\n    style.opacity: 5\n  }\n}\nx: {\n  class: c\n  style.stroke-width: 99\n}\n",
                &[
                    "OP(4:20)",
                    "validation.d2:9:23: expected \"stroke-width\" to be a number between 0 and 15",
                    "validation.d2:3:23: unknown sql-table shape option \"bogus\"",
                ],
            ),
        ];
        for (source, expected) in cases {
            let expected: Vec<String> = expected
                .iter()
                .map(|message| match message.strip_prefix("OP(") {
                    Some(position) => format!(
                        "validation.d2:{}: expected \"opacity\" to be a number between 0.0 and 1.0",
                        position.trim_end_matches(')')
                    ),
                    None => (*message).to_owned(),
                })
                .collect();
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.clone())
                    .collect::<Vec<_>>(),
                expected,
                "{source}"
            );
        }
    }
    #[test]
    fn sequence_preprocess_failure_skips_that_boards_deprecations() {
        fn warnings(source: &str) -> Vec<String> {
            let parsed = parse("validation.d2", source.as_bytes(), None);
            assert!(parsed.error.is_none(), "{:?}", parsed.error);
            let (compiler, _) = compile_ir(Shared::new(parsed.map)).expect("translated IR");
            compiler
                .warnings
                .iter()
                .map(|warning| warning.message.clone())
                .collect()
        }
        let legacy = "shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".";
        let table = "shape \"sql_table\" is deprecated and will be removed in D2 1.0. Use \"sql-table\" instead.";
        let key = "constraint \"primary_key\" is deprecated and will be removed in D2 1.0. Use \"primary-key\" instead.";
        assert_eq!(warnings("x.shape: sequence_diagram\n"), vec![legacy]);
        assert!(
            warnings(
                "shape: sequence-diagram\na: {shape: sequence-diagram}\nx.shape: sequence_diagram\n"
            )
            .is_empty()
        );
        assert_eq!(
            warnings(
                "x.shape: sequence_diagram\nlayers: {one: {shape: sequence-diagram\n  a: {shape: sequence-diagram}\n  y.shape: sequence_diagram\n  t: {shape: sql_table\n    id: int {constraint: primary_key}}}}\n"
            ),
            vec![legacy.to_owned()]
        );
        assert!(
            warnings("shape: sequence-diagram\na: {shape: sequence-diagram}\nt: {shape: sql_table\n  id: int {constraint: primary_key}}\n")
                .is_empty()
        );
        assert_eq!(
            warnings("t: {shape: sql_table\n  id: int {constraint: primary_key}}\n"),
            vec![table, key]
        );
        assert_eq!(
            warnings("vars: {\n  s: sql_table\n}\nx.shape: ${s}\n"),
            vec![table]
        );
        let links = warnings("x.link: steps.missing\n");
        assert!(
            links.iter().any(|message| message.contains("board link")),
            "{links:?}"
        );
    }

    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn applied_color_scope_classes_icons_legends_and_boards_match_original_go() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/style-color-scope-go-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 36);
        for case in cases {
            let actual = diagnostics(case["source"].as_str().unwrap());
            let expected: Vec<_> = case["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error.as_str().unwrap())
                .collect();
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn applied_color_values_and_diagnostic_order_match_original_go() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/style-color-diagnostics-go-master.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 88);
        for case in cases {
            let actual = diagnostics(case["source"].as_str().unwrap());
            let expected: Vec<_> = case["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error.as_str().unwrap())
                .collect();
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn applied_opacity_syntax_ranges_and_locations_match_original_go() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/style-opacity-go-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 27);
        for case in cases {
            let actual = diagnostics(case["source"].as_str().unwrap());
            let expected: Vec<_> = case["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error.as_str().unwrap())
                .collect();
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn applied_style_enumerations_match_original_go_diagnostics() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/style-enumerations-go-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 30);
        for case in cases {
            let actual = diagnostics(case["source"].as_str().unwrap());
            let expected: Vec<_> = case["errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|error| error.as_str().unwrap())
                .collect();
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{}",
                case["name"]
            );
        }
    }

    #[test]
    fn invalid_arrowhead_scalars_report_original_values_and_token_ranges() {
        let source = "a <-> b: {\n  source-arrowhead.shape: LiNe\n  target-arrowhead: {\n    shape: diamond\n    style.filled: \"tRuE\"\n  }\n}\n";
        let errors = diagnostics(source);
        assert_eq!(errors.len(), 2);
        assert_eq!(
            errors[0].message,
            "validation.d2:2:27: unknown shape \"LiNe\""
        );
        assert_eq!(
            errors[1].message,
            "validation.d2:5:19: expected \"filled\" to be true or false"
        );
        assert_eq!(
            (
                errors[0].range.start.line,
                errors[0].range.start.column,
                errors[0].range.end.line,
                errors[0].range.end.column
            ),
            (1, 26, 1, 30)
        );
        assert_eq!(
            (
                errors[1].range.start.line,
                errors[1].range.start.column,
                errors[1].range.end.line,
                errors[1].range.end.column
            ),
            (4, 18, 4, 24)
        );
        for value in ["2", "yes", "\"\""] {
            let source = format!("a -> b: {{target-arrowhead.style.filled: {value}}}\n");
            let errors = diagnostics(&source);
            assert_eq!(errors.len(), 1);
            assert_eq!(
                errors[0].message,
                "validation.d2:1:41: expected \"filled\" to be true or false"
            );
        }
    }

    #[test]
    fn arrowhead_shape_requires_a_value_and_uses_the_go_error_location() {
        let missing = diagnostics("a -> b: {target-arrowhead.shape}\n");
        assert_eq!(missing.len(), 1);
        assert_eq!(
            missing[0].message,
            "validation.d2:1:27: reserved field \"shape\" must have a value"
        );
        assert_eq!(
            (missing[0].range.start.column, missing[0].range.end.column),
            (26, 31)
        );
        for composite in ["{}", "[]"] {
            let source = format!("a -> b: {{target-arrowhead.shape: {composite}}}\n");
            let errors = diagnostics(&source);
            assert_eq!(errors.len(), 1);
            assert_eq!(
                errors[0].message,
                "validation.d2:1:10: reserved field shape does not accept composite"
            );
            assert_eq!(errors[0].range.start.column, 9);
        }
    }

    #[test]
    fn arrowhead_errors_keep_graph_field_class_and_board_traversal_order() {
        // These orders come from frozen official v0.9.0 stderr captures,
        // not source-position sorting or hardcoded source/target order.
        let cases = [
            (
                "a -> b: {target-arrowhead.shape: line}\nbox: {c -> d: {target-arrowhead.style.filled: yes}}\n",
                vec![
                    "validation.d2:2:47: expected \"filled\" to be true or false",
                    "validation.d2:1:34: unknown shape \"line\"",
                ],
            ),
            (
                "a -> b: {target-arrowhead.style.filled: yes; source-arrowhead.shape: LiNe}\n",
                vec![
                    "validation.d2:1:41: expected \"filled\" to be true or false",
                    "validation.d2:1:70: unknown shape \"LiNe\"",
                ],
            ),
            (
                "layers: {first: {a -> b: {target-arrowhead.shape: line}}}\na -> b: {target-arrowhead.style.filled: yes}\n",
                vec![
                    "validation.d2:2:41: expected \"filled\" to be true or false",
                    "validation.d2:1:51: unknown shape \"line\"",
                ],
            ),
            (
                "classes: {bad: {target-arrowhead.shape: line}}\na -> b: {class: bad; target-arrowhead.shape: triangle}\nc -> d: {class: bad}\n",
                vec!["validation.d2:1:41: unknown shape \"line\""],
            ),
            (
                "classes: {bad: {target-arrowhead.shape: triangle}}\nlayers: {child: {classes: {bad: {target-arrowhead.shape: line}}; a -> b: {class: bad}}}\n",
                vec!["validation.d2:2:58: unknown shape \"line\""],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn applied_classes_compile_invalid_child_maps_and_keep_cycles_bounded() {
        // Pinned d2compiler.compileMap descends into non-reserved class
        // fields when the class is applied, even though the class catalog
        // separately rejects those fields. beginClass remains active across
        // that complete child traversal.
        let cases = [
            (
                "a.class: empty\nclasses: {empty: {st'layersyle: {fill: t}}}\n",
                vec![
                    "validation.d2:2:34: fill must be style.fill",
                    "validation.d2:2:19: st'layersyle is an invalid class field, must be reserved keyword",
                ],
            ),
            (
                "classes: {x: {foo: {fill: red; bar: {stroke: blue}}}}\na.class: x\n",
                vec![
                    "validation.d2:1:15: foo is an invalid class field, must be reserved keyword",
                    "validation.d2:1:21: fill must be style.fill",
                    "validation.d2:1:38: stroke must be style.stroke",
                ],
            ),
            (
                "classes: {x: {foo: {class: x}}}\na.class: x\n",
                vec![
                    "validation.d2:1:15: foo is an invalid class field, must be reserved keyword",
                    "validation.d2:1:21: class \"x\" forms a reference cycle",
                ],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn accepted_empty_shapes_boolean_scalars_and_unused_classes_remain_valid() {
        for source in [
            "a <-> b: {source-arrowhead.shape: \"\"; target-arrowhead.shape: rectangle}\n",
            "a -> b: {target-arrowhead.shape: diamond; target-arrowhead.style.filled: tRuE}\n",
            "a -> b: {target-arrowhead.shape: triangle; target-arrowhead.style.filled: fAlSe}\n",
            "a -> b: {target-arrowhead.shape: diamond; target-arrowhead.style.filled}\n",
            "a -> b: {target-arrowhead.shape: diamond; target-arrowhead.style.filled: {}}\n",
            "a -> b: {target-arrowhead.SHAPE: diamond {mirrored: true}}\n",
            "x: {shape: image {src: ./a.png}}\n",
            "classes: {unused: {target-arrowhead.shape: line}}\na -> b\n",
            "a -> b: {target-arrowhead.shape: line}\n(a -> b)[0].target-arrowhead.shape: triangle\n",
            "a -> b: {target-arrowhead.shape: line}\n(a -> b)[0]: null\n",
        ] {
            assert!(
                diagnostics(source).is_empty(),
                "{source}: {:?}",
                diagnostics(source)
            );
        }
    }

    #[test]
    fn connection_shape_composites_follow_compile_reserved() {
        // Positions and sentences from d2-v0.10.1-release. compileReserved
        // rejects exact `shape` composites on connections and arrowheads.
        let cases = [
            (
                "a -> b: {target-arrowhead.shape: diamond {mirrored: true}}\n",
                vec!["validation.d2:1:10: reserved field shape does not accept composite"],
            ),
            (
                "a -> b: {shape: rectangle {foo: bar}}\n",
                vec!["validation.d2:1:10: reserved field shape does not accept composite"],
            ),
            (
                "a -> b: {target-arrowhead.shape: sequence-diagram {numbered: true}}\n",
                vec![
                    "validation.d2:1:27: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "a -> b: {target-arrowhead.shape: SEQUENCE-DIAGRAM {numbered: true}}\n",
                vec![
                    "validation.d2:1:27: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "a -> b: {target-arrowhead.shape: edge-group {branched: true}}\n",
                vec![
                    "validation.d2:1:27: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "a -> b: {target-arrowhead.shape: \"sequence-diagram\" {numbered: true}}\n",
                vec!["validation.d2:1:10: reserved field shape does not accept composite"],
            ),
            (
                "a -> b: {target-arrowhead.shape: diamond {x: 1}}\nshape: sequence-diagram\n",
                vec![
                    "validation.d2:1:27: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "shape: sequence_diagram\na -> b: {target-arrowhead.shape: diamond {x: 1}}\n",
                vec!["validation.d2:2:10: reserved field shape does not accept composite"],
            ),
            (
                "box: {\n  a -> b: {shape: diamond {x: 1}}\n  shape: sequence-diagram\n}\n",
                vec![
                    "validation.d2:2:12: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "shape: sequence-diagram\nclasses: {bad: {target-arrowhead.shape: diamond {x: 1}}}\na -> b: {class: bad}\n",
                vec![
                    "validation.d2:2:34: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "x: {shape: rectangle {foo: bar}}\n",
                vec!["validation.d2:1:5: reserved field shape does not accept composite"],
            ),
            (
                "a -> b: {shape: rectangle {foo: bar}; target-arrowhead.shape: diamond {x: 1}}\n",
                vec![
                    "validation.d2:1:10: reserved field shape does not accept composite",
                    "validation.d2:1:39: reserved field shape does not accept composite",
                ],
            ),
        ];
        for (source, expected) in cases {
            assert_eq!(
                diagnostics(source)
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                expected,
                "{source}"
            );
        }
    }

    #[test]
    fn unicode_shapes_use_go_lowercase() {
        for source in [
            "a -> b: {target-arrowhead.shape: cİrcle}\n",
            "a -> b: {target-arrowhead.shape: trİangle}\n",
        ] {
            assert!(diagnostics(source).is_empty(), "{source}");
        }
        for shape in ["ſquare", "croſſ"] {
            let errors = diagnostics(&format!("a -> b: {{target-arrowhead.shape: {shape}}}\n"));
            assert_eq!(errors.len(), 1);
            assert_eq!(
                errors[0].message,
                format!("validation.d2:1:34: unknown shape \"{shape}\"")
            );
        }
    }

    #[test]
    fn duplicate_board_names_report_before_visiting_the_duplicate_attributes() {
        let source = "layers: {same: {a -> b}}\nscenarios: {same: {a -> b: {target-arrowhead.shape: line}}}\n";
        let errors = diagnostics(source);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            errors[0].message,
            "validation.d2:2:13: board name same already used by another board"
        );
        assert_eq!(
            (
                errors[0].range.start.line,
                errors[0].range.start.column,
                errors[0].range.end.line,
                errors[0].range.end.column
            ),
            (1, 12, 1, 16)
        );

        let source = "a -> b: {target-arrowhead.shape: line}\nsteps: {same: {c -> d: {target-arrowhead.shape: line}}}\nlayers: {same: {e -> f: {target-arrowhead.style.filled: yes}}}\nscenarios: {same: {g -> h: {target-arrowhead.shape: mystery}}}\n";
        assert_eq!(
            diagnostics(source)
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>(),
            [
                "validation.d2:1:34: unknown shape \"line\"",
                "validation.d2:3:57: expected \"filled\" to be true or false",
                "validation.d2:4:13: board name same already used by another board",
                "validation.d2:2:9: board name same already used by another board",
            ]
        );
    }

    #[test]
    fn triple_glob_spread_into_duplicate_boards_reports_master_board_name_error() {
        // v0.9.0 d2ir panicked on this input; master's triple-glob nil-name
        // guard compiles it, then reports the duplicate board (master CLI:
        // "1:74: board name one already used by another board").
        let errors = diagnostics(
            "***.style.fill: red; vars: {x: {a; b}}; layers.one: {...${x}}; scenarios.one: {...${x}}",
        );
        assert_eq!(
            errors
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>(),
            ["validation.d2:1:74: board name one already used by another board"]
        );
    }

    #[test]
    fn board_names_are_case_sensitive_and_scoped_to_the_parent_board() {
        let source = "layers: {same: {layers: {same: {a -> b}}}}\nscenarios: {Same: {c -> d}}\n";
        assert!(diagnostics(source).is_empty());
    }

    #[test]
    fn dotted_shape_keys_are_rejected_with_later_arrowhead_errors() {
        // Pinned d2compiler/shape_options.go invalidShapeOptions. The dotted
        // key is a graph-stage error now that shape is a composite keyword.
        let errors = diagnostics("a.shape.foo: bar\na -> b: {target-arrowhead.shape: line}\n");
        assert_eq!(
            errors
                .iter()
                .map(|error| error.message.as_str())
                .collect::<Vec<_>>(),
            [
                "validation.d2:1:3: \"shape\" must be the last part of the key",
                "validation.d2:2:34: unknown shape \"line\"",
            ]
        );
    }

    #[test]
    fn sequence_diagram_shape_options_match_v0101() {
        // Pinned d2compiler/shape_options.go compileShapeOptions and
        // compile.go compileMapFields. Messages checked against d2 v0.10.1.
        let cases: &[(&str, &[&str])] = &[
            ("shape: sequence-diagram {numbered: true}\n", &[]),
            ("shape: sequence-diagram {mirrored: true}\n", &[]),
            ("shape: SEQUENCE-DIAGRAM {numbered: TRUE}\n", &[]),
            ("shape: sequence-diagram {\"numbered\": true}\n", &[]),
            ("shape: sequence-diagram {numbered: \"true\"}\n", &[]),
            ("shape: Sequence-Diagram {Mirrored: true}\n", &[]),
            (
                "x: {shape: sequence-diagram {numbered: true}; a -> b}\n",
                &[],
            ),
            ("shape: sequence-diagram {numbered: null}\n", &[]),
            (
                "classes: {seq: {shape: sequence-diagram {branched: true}}}\n",
                &[],
            ),
            (
                "classes: {seq: {shape: sequence-diagram {numbered: true}}}\nx: {class: seq}\n",
                &[],
            ),
            (
                "classes: {seq: {shape: sequence-diagram {numbered: true}}}\nx: {class: seq; shape: circle}\n",
                &[],
            ),
            (
                "classes: {seq: {shape: sequence-diagram}}\nx: {class: seq; shape: {numbered: true}}\n",
                &[],
            ),
            (
                "shape: sequence-diagram {branched: true}\n",
                &[
                    "validation.d2:1:26: unknown sequence diagram shape option \"branched\" (available: numbered, mirrored)",
                ],
            ),
            (
                "shape: sequence-diagram {numbered: yes}\n",
                &["validation.d2:1:26: sequence diagram shape.numbered must be true or false"],
            ),
            (
                "shape: sequence-diagram {a -> b}\n",
                &["validation.d2:1:26: sequence diagram shape options cannot contain connections"],
            ),
            (
                "shape: sequence-diagram {numbered: true; mirrored: true; branched: true}\n",
                &[
                    "validation.d2:1:58: unknown sequence diagram shape option \"branched\" (available: numbered, mirrored)",
                ],
            ),
            (
                "shape: sequence-diagram {numbered: true; a -> b}\n",
                &["validation.d2:1:42: sequence diagram shape options cannot contain connections"],
            ),
            (
                "shape: sequence-diagram {numbered: {yes}}\n",
                &["validation.d2:1:26: sequence diagram shape.numbered must be true or false"],
            ),
            (
                "classes: {seq: {shape: sequence-diagram {branched: true}}}\nx: {class: seq}\n",
                &[
                    "validation.d2:1:42: unknown sequence diagram shape option \"branched\" (available: numbered, mirrored)",
                ],
            ),
            (
                "classes: {seq: {shape: sequence-diagram {branched: true}}}\nx: {class: seq; shape: sequence-diagram}\n",
                &[
                    "validation.d2:1:42: unknown sequence diagram shape option \"branched\" (available: numbered, mirrored)",
                ],
            ),
            (
                "classes: {seq: {shape: sequence-diagram}}\nx: {class: seq; shape: {branched: true}}\n",
                &[
                    "validation.d2:2:25: unknown sequence diagram shape option \"branched\" (available: numbered, mirrored)",
                ],
            ),
            (
                "shape: {numbered: true}\n",
                &["validation.d2:1:1: reserved field shape does not accept composite"],
            ),
            (
                "shape: rectangle {foo: bar}\n",
                &["validation.d2:1:1: reserved field shape does not accept composite"],
            ),
            (
                "a -> b: {shape: sequence-diagram {numbered: true}}\n",
                &[
                    "validation.d2:1:10: connections and arrowheads cannot declare object shape options",
                ],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {numbered: true}}\n",
                &[
                    "validation.d2:2:28: unknown edge-group shape option \"numbered\" (available: branched)",
                ],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {branched: yes}}\n",
                &["validation.d2:2:28: edge-group shape.branched must be true or false"],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {a -> b}}\n",
                &["validation.d2:2:28: edge-group shape options cannot contain connections"],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {branched: true}}\n",
                &[],
            ),
            (
                "classes: {g: {shape: edge-group {numbered: true}}}\nseq: {shape: sequence-diagram}\nseq.x: {class: g}\n",
                &[
                    "validation.d2:1:34: unknown edge-group shape option \"numbered\" (available: branched)",
                ],
            ),
            (
                "classes: {g: {shape: edge-group {branched: true}}}\nseq: {shape: sequence-diagram}\nseq.x: {class: g; shape: rectangle}\n",
                &[],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {branched: null}}\n",
                &[],
            ),
            (
                "seq: {shape: sequence-diagram}\nseq.g: {shape: edge-group {branched: true; numbered: true}}\n",
                &[
                    "validation.d2:2:44: unknown edge-group shape option \"numbered\" (available: branched)",
                ],
            ),
        ];
        for (source, want) in cases {
            let got = diagnostics(source);
            assert_eq!(
                got.iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *want,
                "{source}"
            );
        }
    }

    #[test]
    fn graph_diagnostics_display_the_complete_ordered_error_list() {
        let source = "a -> b: {target-arrowhead.style.filled: yes; source-arrowhead.shape: LiNe}\n";
        let parsed = parse("validation.d2", source.as_bytes(), None);
        let (compiler, root) = compile_ir(Shared::new(parsed.map)).expect("translated IR");
        assert!(compiler.errors.is_empty());
        let error = lower_graph(&compiler, root).expect_err("invalid graph attributes");
        assert_eq!(
            error.to_string(),
            "validation.d2:1:41: expected \"filled\" to be true or false\nvalidation.d2:1:70: unknown shape \"LiNe\""
        );
    }

    #[test]
    fn integer_style_diagnostics_match_source_scalar_ranges() {
        let cases: &[(&str, &[&str])] = &[
            (
                "a: {style.border-radius: 8.25}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: -1}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: 9223372036854775808}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: 1e1}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: \"0x8\"}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: \"8_0\"}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a: {style.border-radius: \" 8\"}\n",
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            ("a: {style.border-radius: \"+8\"}\n", &[]),
            ("a: {style.border-radius: \"08\"}\n", &[]),
            ("a: {style.border-radius: 0}\n", &[]),
            ("a: {style.border-radius: 8}\n", &[]),
            (
                "a: {style.stroke-width: 1.5}\n",
                &["validation.d2:1:25: expected \"stroke-width\" to be a number between 0 and 15"],
            ),
            (
                "a: {style.stroke-width: -1}\n",
                &["validation.d2:1:25: expected \"stroke-width\" to be a number between 0 and 15"],
            ),
            (
                "a: {style.stroke-width: 16}\n",
                &["validation.d2:1:25: expected \"stroke-width\" to be a number between 0 and 15"],
            ),
            ("a: {style.stroke-width: 15}\n", &[]),
            ("a: {style.stroke-width: 0}\n", &[]),
            ("a: {style.stroke-width: \"+2\"}\n", &[]),
            (
                "a: {style.stroke-width: \"2_0\"}\n",
                &["validation.d2:1:25: expected \"stroke-width\" to be a number between 0 and 15"],
            ),
            (
                "a: {style.stroke-dash: 2.5}\n",
                &["validation.d2:1:24: expected \"stroke-dash\" to be a number between 0 and 10"],
            ),
            (
                "a: {style.stroke-dash: -1}\n",
                &["validation.d2:1:24: expected \"stroke-dash\" to be a number between 0 and 10"],
            ),
            (
                "a: {style.stroke-dash: 11}\n",
                &["validation.d2:1:24: expected \"stroke-dash\" to be a number between 0 and 10"],
            ),
            ("a: {style.stroke-dash: 10}\n", &[]),
            ("a: {style.stroke-dash: 0}\n", &[]),
            ("a: {style.stroke-dash: \"+2\"}\n", &[]),
            (
                "a: {style.font-size: 8.5}\n",
                &["validation.d2:1:22: expected \"font-size\" to be a number between 8 and 100"],
            ),
            (
                "a: {style.font-size: 7}\n",
                &["validation.d2:1:22: expected \"font-size\" to be a number between 8 and 100"],
            ),
            (
                "a: {style.font-size: 101}\n",
                &["validation.d2:1:22: expected \"font-size\" to be a number between 8 and 100"],
            ),
            ("a: {style.font-size: 8}\n", &[]),
            ("a: {style.font-size: 100}\n", &[]),
        ];
        for (source, expected) in cases {
            let actual = diagnostics(source);
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }

    #[test]
    fn invalid_style_keyword_preserves_raw_scalar_text() {
        // d2compiler/compile.go compileStyleField formats %s, not %q.
        for (source, name) in [
            ("a: {style: {bad\u{202e}: true}}\n", "bad\u{202e}"),
            ("a: {style: {\"bad\\\"name\": true}}\n", "bad\"name"),
            ("a: {style: {\"bad\\nname\": true}}\n", "bad\nname"),
        ] {
            let actual = diagnostics(source);
            assert_eq!(actual.len(), 1, "{source}");
            assert_eq!(
                actual[0].message,
                format!("validation.d2:1:13: invalid style keyword: \"{name}\"")
            );
        }
    }

    #[test]
    fn applied_style_scope_and_error_order_match_source() {
        let cases: &[(&str, &[&str])] = &[
            (
                "a -> b: {style.border-radius: 8.25}\n",
                &[
                    "validation.d2:1:31: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "a -> b: {target-arrowhead.style.stroke-width: 1.5}\n",
                &["validation.d2:1:47: expected \"stroke-width\" to be a number between 0 and 15"],
            ),
            (
                "style.font-size: 7\na\n",
                &["validation.d2:1:18: expected \"font-size\" to be a number between 8 and 100"],
            ),
            (
                "box: {a: {style.stroke-dash: 11}}\n",
                &["validation.d2:1:30: expected \"stroke-dash\" to be a number between 0 and 10"],
            ),
            (
                "classes: {bad: {style.border-radius: 8.25}}\na: {class: bad; style.border-radius: 8}\n",
                &[
                    "validation.d2:1:38: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "classes: {bad: {style.stroke-dash: 11}}\na -> b: {class: bad; style.stroke-dash: 2}\n",
                &["validation.d2:1:36: expected \"stroke-dash\" to be a number between 0 and 10"],
            ),
            (
                "classes: {bad: {style.font-size: 7}}\na: {class: bad}\nb: {class: bad}\n",
                &["validation.d2:1:34: expected \"font-size\" to be a number between 8 and 100"],
            ),
            (
                "layers: {child: {a: {style.border-radius: 8.25}}}\na\n",
                &[
                    "validation.d2:1:43: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "style.stroke-width: 16\na -> b: {target-arrowhead.shape: line; style.stroke-dash: 11}\nbox: {a: {style.font-size: 7}}\n",
                &[
                    "validation.d2:1:21: expected \"stroke-width\" to be a number between 0 and 15",
                    "validation.d2:3:28: expected \"font-size\" to be a number between 8 and 100",
                    "validation.d2:2:34: unknown shape \"line\"",
                    "validation.d2:2:59: expected \"stroke-dash\" to be a number between 0 and 10",
                ],
            ),
            (
                "a: {style: {\"border-radius\": 8.25}}\n",
                &["validation.d2:1:13: invalid style keyword: \"border-radius\""],
            ),
            (
                "a: {icon: https://example.com/icon.svg {style.border-radius: 8.25}}\n",
                &[
                    "validation.d2:1:62: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
            (
                "vars: {d2-legend: {a: {style.font-size: 7}}}\na\n",
                &["validation.d2:1:41: expected \"font-size\" to be a number between 8 and 100"],
            ),
            (
                "a: {style: {bogus}}\n",
                &["validation.d2:1:13: invalid style keyword: \"bogus\""],
            ),
            (
                "classes: {good: {style.font-size: 8}; bad: {style.font-size: 7}}\na: {class: [good; bad]; style.font-size: 8}\n",
                &["validation.d2:1:62: expected \"font-size\" to be a number between 8 and 100"],
            ),
        ];
        for (source, expected) in cases {
            let actual = diagnostics(source);
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }

    #[test]
    fn inactive_overwritten_and_mixed_case_styles_match_source() {
        let cases: &[(&str, &[&str])] = &[
            ("classes: {bad: {style.border-radius: 8.25}}\na\n", &[]),
            (
                "classes: {bad: {style.font-size: 7}}\nlayers: {child: {classes: {bad: {style.font-size: 8}}; a: {class: bad}}}\n",
                &[],
            ),
            ("a: {style.border-radius}\n", &[]),
            ("a: {style.border-radius: {}}\n", &[]),
            (
                "a: {style.border-radius: 8.25}\na.style.border-radius: 8\n",
                &[],
            ),
            ("a: {style.border-radius: 8.25}\na: null\n", &[]),
            ("vars: {unused: {style.border-radius: 8.25}}\na\n", &[]),
            (
                "a -> b: {style.border-radius: 8.25}\n(a -> b)[0]: null\n",
                &[],
            ),
            (
                "a -> b: {style.border-radius: 8.25}\n(a -> b)[0].style.border-radius: 8\n",
                &[],
            ),
            (
                "a: {style.Border-Radius: 8.25}\n",
                // v0.10.0 compileStyleField passes the canonical keyword to Style.Apply.
                &[
                    "validation.d2:1:26: expected \"border-radius\" to be a number greater or equal to 0",
                ],
            ),
        ];
        for (source, expected) in cases {
            let actual = diagnostics(source);
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }

    #[test]
    fn style_booleans_retain_go_scalar_spelling() {
        let cases: &[(&str, &[&str])] = &[
            (
                "a: {style.shadow: yes}\n",
                &["validation.d2:1:19: expected \"shadow\" to be true or false"],
            ),
            (
                "a: {style.shadow: \"tRuE\"}\n",
                &["validation.d2:1:19: expected \"shadow\" to be true or false"],
            ),
            ("a: {style.shadow: true}\n", &[]),
            ("a: {style.shadow: \"TRUE\"}\n", &[]),
            (
                "a: {style.3d: yes}\n",
                &["validation.d2:1:15: expected \"3d\" to be true or false"],
            ),
            (
                "a: {style.3d: \"tRuE\"}\n",
                &["validation.d2:1:15: expected \"3d\" to be true or false"],
            ),
            ("a: {style.3d: true}\n", &[]),
            ("a: {style.3d: \"TRUE\"}\n", &[]),
            (
                "a: {style.multiple: yes}\n",
                &["validation.d2:1:21: expected \"multiple\" to be true or false"],
            ),
            (
                "a: {style.multiple: \"tRuE\"}\n",
                &["validation.d2:1:21: expected \"multiple\" to be true or false"],
            ),
            ("a: {style.multiple: true}\n", &[]),
            ("a: {style.multiple: \"TRUE\"}\n", &[]),
            (
                "a: {style.animated: yes}\n",
                &["validation.d2:1:21: expected \"animated\" to be true or false"],
            ),
            (
                "a: {style.animated: \"tRuE\"}\n",
                &["validation.d2:1:21: expected \"animated\" to be true or false"],
            ),
            ("a: {style.animated: true}\n", &[]),
            ("a: {style.animated: \"TRUE\"}\n", &[]),
            (
                "a: {style.bold: yes}\n",
                &["validation.d2:1:17: expected \"bold\" to be true or false"],
            ),
            (
                "a: {style.bold: \"tRuE\"}\n",
                &["validation.d2:1:17: expected \"bold\" to be true or false"],
            ),
            ("a: {style.bold: true}\n", &[]),
            ("a: {style.bold: \"TRUE\"}\n", &[]),
            (
                "a: {style.italic: yes}\n",
                &["validation.d2:1:19: expected \"italic\" to be true or false"],
            ),
            (
                "a: {style.italic: \"tRuE\"}\n",
                &["validation.d2:1:19: expected \"italic\" to be true or false"],
            ),
            ("a: {style.italic: true}\n", &[]),
            ("a: {style.italic: \"TRUE\"}\n", &[]),
            (
                "a: {style.underline: yes}\n",
                &["validation.d2:1:22: expected \"underline\" to be true or false"],
            ),
            (
                "a: {style.underline: \"tRuE\"}\n",
                &["validation.d2:1:22: expected \"underline\" to be true or false"],
            ),
            ("a: {style.underline: true}\n", &[]),
            ("a: {style.underline: \"TRUE\"}\n", &[]),
            (
                "a: {style.filled: yes}\n",
                &["validation.d2:1:19: expected \"filled\" to be true or false"],
            ),
            (
                "a: {style.filled: \"tRuE\"}\n",
                &["validation.d2:1:19: expected \"filled\" to be true or false"],
            ),
            ("a: {style.filled: true}\n", &[]),
            ("a: {style.filled: \"TRUE\"}\n", &[]),
            (
                "a: {style.double-border: yes}\n",
                &["validation.d2:1:26: expected \"double-border\" to be true or false"],
            ),
            (
                "a: {style.double-border: \"tRuE\"}\n",
                &["validation.d2:1:26: expected \"double-border\" to be true or false"],
            ),
            ("a: {style.double-border: true}\n", &[]),
            ("a: {style.double-border: \"TRUE\"}\n", &[]),
        ];
        for (source, expected) in cases {
            let actual = diagnostics(source);
            assert_eq!(
                actual
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                *expected,
                "{source}"
            );
        }
    }
}

#[cfg(test)]
#[cfg(feature = "oracle-fixtures")]
mod position_source_contract {
    use crate::{
        compiler::{compile_ir, lower_graph},
        parse,
    };
    use d2_rs_core::ast::Shared;
    #[test]
    fn complete_position_diagnostics_match_pristine_source() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/position-validation-source-v090.json"
        ))
        .unwrap();
        let mut differences = Vec::new();
        for row in rows.as_array().unwrap() {
            let source = row["source"].as_str().unwrap();
            let parsed = parse(
                "validation.d2",
                source.as_bytes(),
                Some(crate::ParseOptions {
                    utf16_positions: row["utf16"].as_bool().unwrap_or(false),
                    ..Default::default()
                }),
            );
            let actual = if let Some(error) = parsed.error {
                error.to_string()
            } else {
                let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
                if !compiler.errors.is_empty() {
                    compiler
                        .errors
                        .iter()
                        .map(|e| e.message.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    lower_graph(&compiler, root)
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default()
                }
            };
            let expected = row["error"].as_str().unwrap();
            if actual != expected {
                differences.push((
                    row["name"].as_str().unwrap().to_owned(),
                    actual,
                    expected.to_owned(),
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "complete Source diagnostic differences: {differences:#?}"
        );
    }
}

#[cfg(test)]
#[cfg(feature = "oracle-fixtures")]
mod edge_key_source_contract {
    use crate::{
        compiler::{compile_ir, lower_graph},
        parse,
    };
    use d2_rs_core::ast::Shared;
    #[test]
    fn complete_edge_key_diagnostics_match_pristine_source() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/edge-key-validation-source-master.json"
        ))
        .unwrap();
        let mut differences = Vec::new();
        for row in rows.as_array().unwrap() {
            let source = row["source"].as_str().unwrap();
            let parsed = parse(
                "validation.d2",
                source.as_bytes(),
                Some(crate::ParseOptions {
                    utf16_positions: row["utf16"].as_bool().unwrap_or(false),
                    ..Default::default()
                }),
            );
            let actual = if let Some(error) = parsed.error {
                error.to_string()
            } else {
                let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
                if !compiler.errors.is_empty() {
                    compiler
                        .errors
                        .iter()
                        .map(|e| e.message.clone())
                        .collect::<Vec<_>>()
                        .join("\n")
                } else {
                    lower_graph(&compiler, root)
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_default()
                }
            };
            let expected = row["error"].as_str().unwrap();
            if actual != expected {
                differences.push((
                    row["name"].as_str().unwrap().to_owned(),
                    actual,
                    expected.to_owned(),
                ));
            }
        }
        assert!(
            differences.is_empty(),
            "complete Source diagnostic differences: {differences:#?}"
        );
    }
}

#[cfg(test)]
#[cfg(feature = "oracle-fixtures")]
mod markdown_compiler_source_contract {
    use crate::{
        compiler::{GraphCompileError, compile_ir, lower_graph},
        parse,
    };
    use d2_rs_core::ast::Shared;
    #[test]
    fn original_go_markdown_compilation_diagnostics_and_order() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/markdown-compiler-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 38);
        for row in rows.as_array().unwrap() {
            let parsed = parse(
                "validation.d2",
                row["source"].as_str().unwrap().as_bytes(),
                None,
            );
            assert!(parsed.error.is_none(), "{} {:?}", row["name"], parsed.error);
            let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
            let errors = if !compiler.errors.is_empty() {
                compiler.errors.clone()
            } else {
                match lower_graph(&compiler, root) {
                    Ok(_) => Vec::new(),
                    Err(GraphCompileError::InvalidAttributes(errors)) => errors,
                    Err(error) => panic!("{} {error}", row["name"]),
                }
            };
            let got = errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            assert_eq!(got, row["error"].as_str().unwrap(), "{}", row["name"]);
        }
    }
}
