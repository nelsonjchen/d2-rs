// SPDX-License-Identifier: MPL-2.0
//! Source provenance and grid spacing findings from d2compiler/warnings.go
//! and d2compiler/warn_objects.go.

use super::{Compiler, GraphCompileError, SourceWarning, keyword, late_validation};
use d2_rs_core::{
    ast::{self, Child, Node as _, Shared, keywords::BOARD_KEYWORDS},
    ir::{Node, NodeId},
};
use std::collections::{HashMap, HashSet};

type KeyLocation = (String, i64, i64);

fn location(range: &ast::Range) -> KeyLocation {
    (range.path.clone(), range.start.byte, range.end.byte)
}

struct Scope {
    parent: Option<usize>,
    board: NodeId,
    group: Option<NodeId>,
    board_root: bool,
}

/// Associate only authored gap keys with the board where each one was written.
/// IR copies preserve key locations across scenario and step inheritance.
fn authored_gaps(
    compiler: &Compiler,
    ast: &Shared<ast::Map>,
    root: NodeId,
) -> Result<HashMap<KeyLocation, NodeId>, GraphCompileError> {
    let mut scopes = vec![Scope {
        parent: None,
        board: root,
        group: None,
        board_root: true,
    }];
    let mut pending = vec![(ast.clone(), 0)];
    let mut authored = HashMap::new();
    let mut board_names = HashMap::<NodeId, HashMap<KeyLocation, NodeId>>::new();
    while let Some((map, scope)) = pending.pop() {
        for node in map.read().nodes.iter().flat_map(ast::SharedSlice::iter) {
            compiler.graph_check()?;
            let Some(Child::Key(key)) = node.read().unbox() else {
                continue;
            };
            let key = key.read();
            if key.ampersand || key.not_ampersand || key.has_glob() {
                continue;
            }
            let mut target = Some(scope);
            let mut gap = false;
            if let Some(path) = &key.key {
                for part in path.read().path.iter().flat_map(ast::SharedSlice::iter) {
                    let part = part.read();
                    let Some(part) = part.as_ref() else { break };
                    let part = part.read();
                    let Some(index) = target.take() else { break };
                    let parent = &scopes[index];
                    let name = keyword(&part);
                    gap = name.is_some_and(|name| late_validation::GAP_NAMES.contains(&name));
                    if part.unquoted_string.is_some() && part.scalar_string() == "_" {
                        target = parent.parent;
                        continue;
                    }
                    let mut child = Scope {
                        parent: Some(index),
                        board: parent.board,
                        group: None,
                        board_root: false,
                    };
                    if let Some(group) = parent.group {
                        let names = board_names.entry(group).or_insert_with(|| {
                            let mut names = HashMap::new();
                            let Node::Map(group) = compiler.arena.node(group) else {
                                return names;
                            };
                            for field in group.fields.iter().flatten() {
                                let Node::Field(record) = compiler.arena.node(*field) else {
                                    continue;
                                };
                                let Some(map) = compiler.arena.map(*field) else {
                                    continue;
                                };
                                for reference in record.references.iter().flatten() {
                                    let reference = reference.read();
                                    if !reference.due_to_glob
                                        && !reference.due_to_lazy_glob
                                        && let Some(string) = &reference.string
                                    {
                                        names.insert(location(&string.range()), map);
                                    }
                                }
                            }
                            names
                        });
                        let Some(board) = part
                            .unbox()
                            .and_then(|part| names.get(&location(&part.range())))
                        else {
                            break;
                        };
                        child.board = *board;
                        child.board_root = true;
                    } else if matches!(name, Some("classes" | "vars")) {
                        break;
                    } else if parent.board_root
                        && name.is_some_and(|name| BOARD_KEYWORDS.contains(&name))
                    {
                        let Some(group) = compiler
                            .arena
                            .get_field(parent.board, std::slice::from_ref(&part))
                            .and_then(|field| compiler.arena.map(field))
                        else {
                            break;
                        };
                        child.group = Some(group);
                    }
                    target = Some(scopes.len());
                    scopes.push(child);
                }
            }
            let Some(index) = target else { continue };
            if gap {
                authored.insert(location(&key.range), scopes[index].board);
            }
            if let Some(map) = &key.value.map {
                pending.push((map.clone(), index));
            }
        }
    }
    Ok(authored)
}

impl Compiler {
    /// Run graph-dependent warnings after successful whole-document graph
    /// validation, when there can be no diagnostics from partially built boards.
    pub fn grid_gap_warnings(
        &self,
        root: NodeId,
        ast: &Shared<ast::Map>,
    ) -> Result<Vec<SourceWarning>, GraphCompileError> {
        let authored = authored_gaps(self, ast, root)?;
        if authored.is_empty() {
            return Ok(Vec::new());
        }
        let _session = self.graph_field_session();
        let mut used = HashSet::new();
        let mut unused = HashMap::new();
        let boards = super::board_targets(self, root)
            .into_iter()
            .map(|(_, board)| board);
        for board in std::iter::once(root).chain(boards) {
            self.graph_check()?;
            late_validation::Board::new(self, board).gap_settings(board, |name, key, used_here| {
                let key = key.read();
                let pos = location(&key.range);
                let Some(&owner) = authored.get(&pos) else {
                    return;
                };
                if used_here {
                    used.insert(pos);
                } else if owner == board {
                    unused.insert(pos, (name, key.range.clone()));
                }
            });
        }
        let mut warnings: Vec<_> = unused
            .into_iter()
            .filter(|(pos, _)| !used.contains(pos))
            .map(|(_, (name, range))| SourceWarning {
                code: "grid-gap-without-grid".into(),
                range,
                message: format!("{name} has no effect here. Set grid-columns or grid-rows on this container, or remove {name}."),
                omit_on_check: false,
            })
            .collect();
        warnings.sort_by(|a, b| {
            a.range
                .path
                .cmp(&b.range.path)
                .then(a.range.start.byte.cmp(&b.range.start.byte))
                .then(a.range.end.byte.cmp(&b.range.end.byte))
        });
        self.graph_check()?;
        Ok(warnings)
    }
}
