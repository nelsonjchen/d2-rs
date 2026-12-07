// SPDX-License-Identifier: MPL-2.0
//! d2cli/motion_review.go: the compiled timeline and source facts that
//! `d2 lint --motion` and the MCP `lint_motion` tool hand to d2lint.Motion.

use d2_rs_core::{
    ast::{self, Child, Node as _, Shared},
    ir::{Node, NodeId},
};
use d2_rs_language::{compiler, format};
use d2_rs_render::target::{
    TargetDiagram,
    motion_lint::{SourceBoard, SourceEdge, SourceObject, SourcePosition, SourceRemoval},
    transitions::TransitionGraph,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub(crate) struct Capture {
    pub diagram: TargetDiagram,
    pub interval_ms: i64,
    pub boards: Vec<SourceBoard>,
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
    static CAPTURED: RefCell<Option<Capture>> = const { RefCell::new(None) };
    static INPUT: RefCell<Option<Vec<u8>>> = const { RefCell::new(None) };
}

/// Source bytes that stand in for the document's input file: the MCP tools
/// compile text that was passed inline or read under the server's policy.
pub(crate) struct InputOverride(Option<Vec<u8>>);

impl InputOverride {
    pub(crate) fn set(bytes: Vec<u8>) -> Self {
        Self(INPUT.with(|slot| slot.borrow_mut().replace(bytes)))
    }
}

impl Drop for InputOverride {
    fn drop(&mut self) {
        INPUT.with(|slot| *slot.borrow_mut() = self.0.take());
    }
}

/// The MCP tools compile from their arguments and the source alone, as
/// mcpServer.compileForRender does: the CLI's environment defaults stay out.
pub(crate) fn hermetic() -> bool {
    active() && INPUT.with(|slot| slot.borrow().is_some())
}

pub(crate) fn input_override() -> Option<Vec<u8>> {
    if !active() {
        return None;
    }
    INPUT.with(|slot| slot.borrow().clone())
}

/// Marks this thread's document compile as a motion review: the timeline is
/// sampled as for playback and captured instead of being rendered.
pub(crate) struct Scope(bool);

impl Scope {
    pub(crate) fn enter() -> Self {
        CAPTURED.with(|slot| slot.borrow_mut().take());
        Self(ACTIVE.with(|flag| flag.replace(true)))
    }

    pub(crate) fn take(&self) -> Option<Capture> {
        CAPTURED.with(|slot| slot.borrow_mut().take())
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        ACTIVE.with(|flag| flag.set(self.0));
    }
}

pub(crate) fn active() -> bool {
    ACTIVE.with(Cell::get)
}

pub(crate) fn capture(capture: Capture) {
    CAPTURED.with(|slot| *slot.borrow_mut() = Some(capture));
}

fn position(range: &ast::Range) -> SourcePosition {
    SourcePosition {
        path: range.path.clone(),
        line: range.start.line + 1,
        column: range.start.column + 1,
    }
}

fn name_position(name: &ast::StringBox) -> SourcePosition {
    let range = match name.unbox() {
        Some(Child::Unquoted(value)) => value.read().range(),
        Some(Child::DoubleQuoted(value)) => value.read().range(),
        Some(Child::SingleQuoted(value)) => value.read().range(),
        _ => return SourcePosition::default(),
    };
    position(&range)
}

fn key_position(compiler: &compiler::Compiler, id: NodeId) -> Option<SourcePosition> {
    compiler
        .arena
        .last_primary_key(id)
        .map(|key| position(&key.read().range))
}

fn map_fields(compiler: &compiler::Compiler, map: NodeId) -> Vec<NodeId> {
    match compiler.arena.node(map) {
        Node::Map(map) => map.fields.clone().unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn component(name: &ast::StringBox) -> String {
    String::from_utf8_lossy(&format::format_key_path(std::slice::from_ref(name))).into_owned()
}

fn reserved(name: &ast::StringBox) -> bool {
    name.unquoted_string.is_some()
        && ast::keywords::is_reserved_keyword(&name.scalar_string().to_lowercase())
}

/// The keyword field `name` of `map`, with its composite map.
fn keyword_field(
    compiler: &compiler::Compiler,
    map: Option<NodeId>,
    name: &str,
) -> Option<(NodeId, Option<NodeId>, bool)> {
    map_fields(compiler, map?).into_iter().find_map(|id| {
        let Node::Field(field) = compiler.arena.node(id) else {
            return None;
        };
        (field.name.unquoted_string.is_some()
            && field.name.scalar_string().eq_ignore_ascii_case(name))
        .then_some((id, field.composite, field.primary.is_some()))
    })
}

/// The class maps that compileMapFields applies before a map's own fields,
/// in application order (d2compiler compileMapFields, Map.GetClassMap).
fn class_maps(compiler: &compiler::Compiler, board: NodeId, map: Option<NodeId>) -> Vec<NodeId> {
    let Some((class, composite, _)) = keyword_field(compiler, map, "class") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    if let Some(primary) = compiler.arena.primary(class) {
        if let Node::Scalar(scalar) = compiler.arena.node(primary) {
            names.push(scalar.value.scalar_string());
        }
    } else if let Some(composite) = composite
        && let Node::Array(array) = compiler.arena.node(composite)
    {
        for value in array.values.as_deref().unwrap_or_default() {
            if let Node::Scalar(scalar) = compiler.arena.node(*value) {
                names.push(scalar.value.scalar_string());
            }
        }
    }
    let Some((_, Some(classes), _)) = keyword_field(compiler, Some(board), "classes") else {
        return Vec::new();
    };
    names
        .iter()
        .filter_map(|name| {
            map_fields(compiler, classes).into_iter().find_map(|id| {
                let Node::Field(field) = compiler.arena.node(id) else {
                    return None;
                };
                field
                    .name
                    .scalar_string()
                    .eq_ignore_ascii_case(name)
                    .then_some(field.composite)
                    .flatten()
            })
        })
        .collect()
}

/// Class recursion is bounded by d2compiler beginClass; a short depth limit
/// covers every chain that compiles.
const CLASS_DEPTH: usize = 16;

/// Label.MapKey as compileMapFields leaves it: classes first, then `label`.
fn map_label_key(
    compiler: &compiler::Compiler,
    board: NodeId,
    map: Option<NodeId>,
    depth: usize,
) -> Option<SourcePosition> {
    let mut key = None;
    if depth < CLASS_DEPTH {
        for class in class_maps(compiler, board, map) {
            if let Some(found) = map_label_key(compiler, board, Some(class), depth + 1) {
                key = Some(found);
            }
        }
    }
    if let Some((label, _, true)) = keyword_field(compiler, map, "label")
        && let Some(found) = key_position(compiler, label)
    {
        key = Some(found);
    }
    key
}

/// Style.Opacity.MapKey, with the same class precedence.
fn opacity_key(
    compiler: &compiler::Compiler,
    board: NodeId,
    map: Option<NodeId>,
    depth: usize,
) -> Option<SourcePosition> {
    let mut key = None;
    if depth < CLASS_DEPTH {
        for class in class_maps(compiler, board, map) {
            if let Some(found) = opacity_key(compiler, board, Some(class), depth + 1) {
                key = Some(found);
            }
        }
    }
    if let Some((_, style, _)) = keyword_field(compiler, map, "style")
        && let Some((opacity, _, _)) = keyword_field(compiler, style, "opacity")
        && let Some(found) = key_position(compiler, opacity)
    {
        key = Some(found);
    }
    key
}

/// Object fields by lowercased AbsID.
fn index_objects(
    compiler: &compiler::Compiler,
    map: NodeId,
    prefix: &str,
    out: &mut HashMap<String, NodeId>,
) {
    for id in map_fields(compiler, map) {
        let Node::Field(field) = compiler.arena.node(id) else {
            continue;
        };
        if reserved(&field.name) {
            continue;
        }
        let name = component(&field.name);
        let abs = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}.{name}")
        };
        if let Some(children) = field.composite {
            index_objects(compiler, children, &abs, out);
        }
        out.insert(abs.to_lowercase(), id);
    }
}

/// d2lint indexRemovals over one board's own AST.
fn index_removals(map: &Shared<ast::Map>, chain: &[String], out: &mut Vec<SourceRemoval>) {
    for node in map.read().nodes.iter().flat_map(ast::SharedSlice::iter) {
        let Some(Child::Key(key)) = node.read().unbox() else {
            continue;
        };
        let key = key.read();
        let Some(path) = &key.key else { continue };
        if key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) || path.read().has_glob() {
            continue;
        }
        let Some(last) = path.read().last() else {
            continue;
        };
        if reserved(&last.read()) {
            continue;
        }
        let mut abs = chain.last().cloned().unwrap_or_default();
        for part in path.read().path.iter().flat_map(ast::SharedSlice::iter) {
            let part = part.read();
            let Some(part) = part.as_ref() else { continue };
            let name = component(&part.read()).to_lowercase();
            abs = if abs.is_empty() {
                name
            } else {
                format!("{abs}.{name}")
            };
        }
        let mut chain = chain.to_vec();
        chain.push(abs);
        if key.value.null.is_some() {
            out.push(SourceRemoval {
                chain: chain.clone(),
                key: position(&key.range),
            });
        }
        if let Some(children) = &key.value.map {
            index_removals(children, &chain, out);
        }
    }
}

struct BoardNode {
    parts: Vec<String>,
    /// None for a board declared without a map: d2compiler compiles an
    /// empty graph for it.
    map: Option<NodeId>,
    field: Option<NodeId>,
    range: SourcePosition,
    base_ast: Option<Shared<ast::Map>>,
}

fn walk_boards(compiler: &compiler::Compiler, board: &BoardNode, out: &mut Vec<BoardNode>) {
    for group in ["layers", "scenarios", "steps"] {
        let Some((_, Some(children), _)) = keyword_field(compiler, board.map, group) else {
            continue;
        };
        for id in map_fields(compiler, children) {
            let Node::Field(field) = compiler.arena.node(id) else {
                continue;
            };
            let map = field
                .composite
                .filter(|composite| matches!(compiler.arena.node(*composite), Node::Map(_)));
            let name = field.name.scalar_string();
            let mut parts = board.parts.clone();
            parts.push(group.to_owned());
            parts.push(name.clone());
            let child = BoardNode {
                parts,
                map,
                field: Some(id),
                range: name_position(&field.name),
                base_ast: board
                    .base_ast
                    .as_ref()
                    .and_then(|base| compiler::find_board_base_ast(base, &[group, &name])),
            };
            let index = out.len();
            out.push(child);
            let child = BoardNode {
                parts: out[index].parts.clone(),
                map,
                field: Some(id),
                range: out[index].range.clone(),
                base_ast: out[index].base_ast.clone(),
            };
            walk_boards(compiler, &child, out);
        }
    }
}

/// d2graph Edge.AbsID with the IR edge of every graph edge. A sequence
/// message keeps its source address (Edge.SequenceKey).
fn board_edges(compiler: &compiler::Compiler, board: NodeId) -> Vec<(String, NodeId)> {
    let used = compiler.variable_expansion_usage().1;
    let graph = compiler::lower_graph(compiler, board);
    compiler.restore_variable_expansion_used(used);
    let origins = compiler::graph_edge_origins(compiler, board);
    let Ok(graph) = graph else {
        return Vec::new();
    };
    if graph.edges().len() != origins.len() {
        return Vec::new();
    }
    graph
        .edges()
        .zip(origins)
        .filter_map(|((id, _), (origin, _))| {
            let abs_id = graph
                .sequence_v2
                .as_ref()
                .and_then(|data| data.edges.get(&id))
                .filter(|message| !message.source_key.is_empty())
                .map(|message| message.source_key.clone())
                .or_else(|| d2_rs_core::edge_abs_id(&graph, id))?;
            Some((abs_id, origin))
        })
        .collect()
}

/// One SourceBoard per board of the compiled tree.
pub(crate) fn sources(
    compiler: &compiler::Compiler,
    root: NodeId,
    root_ast: Option<Shared<ast::Map>>,
    input_path: &str,
    graphs: &[(String, TransitionGraph)],
) -> Vec<SourceBoard> {
    let labels: HashMap<NodeId, String> = compiler::board_target_labels(compiler, root)
        .into_iter()
        .map(|(label, board)| (board, label))
        .collect();
    let targets: HashMap<NodeId, String> = compiler::board_targets(compiler, root)
        .into_iter()
        .map(|(target, board)| (board, target))
        .collect();
    let root_board = BoardNode {
        parts: Vec::new(),
        map: Some(root),
        field: None,
        range: SourcePosition {
            path: input_path.to_owned(),
            line: 1,
            column: 1,
        },
        base_ast: root_ast,
    };
    let mut boards = Vec::new();
    walk_boards(compiler, &root_board, &mut boards);
    boards.insert(0, root_board);
    boards
        .into_iter()
        .map(|board| {
            let Some(map) = board.map else {
                return SourceBoard {
                    label: board
                        .field
                        .and_then(|field| labels.get(&field))
                        .cloned()
                        .unwrap_or_default(),
                    parts: board.parts,
                    range: board.range,
                    ..Default::default()
                };
            };
            let target = targets.get(&map).map_or("", String::as_str);
            let graph = graphs
                .iter()
                .find(|(name, _)| name == target)
                .map(|(_, graph)| graph);
            let mut fields = HashMap::new();
            index_objects(compiler, map, "", &mut fields);
            let objects = graph
                .map(|graph| {
                    graph
                        .objects
                        .iter()
                        .map(|object| {
                            let field = fields.get(&object.abs_id.to_lowercase()).copied();
                            let composite = field.and_then(|id| match compiler.arena.node(id) {
                                Node::Field(field) => field.composite,
                                _ => None,
                            });
                            SourceObject {
                                abs_id: object.abs_id.clone(),
                                parent: object.parent,
                                label_key: field.and_then(|id| {
                                    map_label_key(compiler, map, composite, 0)
                                        .or_else(|| key_position(compiler, id))
                                }),
                                opacity_key: opacity_key(compiler, map, composite, 0),
                            }
                        })
                        .collect()
                })
                .unwrap_or_default();
            let edges = board_edges(compiler, map)
                .into_iter()
                .map(|(abs_id, origin)| {
                    let edge_map = match compiler.arena.node(origin) {
                        Node::Edge(edge) => edge.map,
                        _ => None,
                    };
                    SourceEdge {
                        abs_id,
                        label_key: key_position(compiler, origin),
                        opacity_key: opacity_key(compiler, map, edge_map, 0),
                    }
                })
                .collect();
            let annotation = keyword_field(compiler, Some(map), "annotation")
                .map(|(id, _, primary)| primary.then(|| key_position(compiler, id)).flatten());
            let mut removals = Vec::new();
            if let Some(ast) = &board.base_ast {
                index_removals(ast, &[], &mut removals);
            }
            SourceBoard {
                label: if board.parts.is_empty() {
                    "root".to_owned()
                } else {
                    labels.get(&map).cloned().unwrap_or_default()
                },
                parts: board.parts,
                range: board.range,
                objects,
                edges,
                annotation,
                removals,
            }
        })
        .collect()
}
