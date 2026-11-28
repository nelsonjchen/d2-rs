// SPDX-License-Identifier: MPL-2.0
//! Pending edge-property deletions from pinned d2ir/spread_delete.go.
use super::Compiler;
use d2_rs_core::{
    ast::{self, Shared},
    ir::{EdgeId, FieldReference, Node, NodeId},
};
use std::{collections::HashMap, ptr, rc::Rc};

enum Member {
    Field(ast::StringBox),
    Edge(EdgeId),
}

struct Path {
    member: Member,
    child: Option<Rc<Path>>,
}

struct Deletion {
    // Keep this key alive even after its placeholder detaches.
    _reference: Shared<FieldReference>,
    path: Rc<Path>,
    previous: Option<*const FieldReference>,
}

#[derive(Default)]
pub(super) struct SpreadDeletions {
    pending: HashMap<NodeId, (Option<u64>, Vec<NodeId>)>,
    histories: HashMap<*const FieldReference, Deletion>,
}

fn field_name(part: Option<ast::Child>) -> ast::StringBox {
    ast::ValueBox::from_child(part).string_box()
}

impl Compiler {
    pub(super) fn record_spread_edge_clear(
        &mut self,
        map: NodeId,
        id: &EdgeId,
        property: &Shared<ast::KeyPath>,
        key: &Shared<ast::Key>,
    ) {
        if self.spread_deletions.is_none() || self.lazy_glob_being_applied {
            return;
        }
        let endpoint_glob = [&id.src_path, &id.dst_path]
            .into_iter()
            .flatten()
            .flatten()
            .any(|part| {
                if let Some(ast::Child::Unquoted(value)) = part {
                    value.read().pattern.as_ref().is_some_and(|p| !p.is_empty())
                } else {
                    false
                }
            });
        if endpoint_glob || property.read().has_glob() {
            return;
        }
        let Ok(resolved) = id.resolve(&self.arena, map) else {
            return;
        };
        let mut child = None;
        for part in property.read().ida().into_iter().flatten().rev() {
            child = Some(Rc::new(Path {
                member: Member::Field(field_name(part)),
                child,
            }));
        }
        let mut path = Rc::new(Path {
            member: Member::Edge(resolved.id),
            child,
        });
        let mut scope = resolved.map;
        let common: Vec<_> = resolved
            .common
            .into_iter()
            .flatten()
            .map(field_name)
            .collect();
        let mut remaining = common.as_slice();
        while let Some((name, rest)) = remaining.split_first() {
            let Some(map) = self
                .arena
                .get_field_indexed(scope, std::slice::from_ref(name))
                .and_then(|field| self.arena.map(field))
            else {
                break;
            };
            scope = map;
            remaining = rest;
        }
        for name in remaining.iter().rev() {
            path = Rc::new(Path {
                member: Member::Field(name.clone()),
                child: Some(path),
            });
        }
        self.record_spread_deletion(scope, path, &ast::Child::Key(key.clone()));
    }

    pub(super) fn record_spread_property_clear(
        &mut self,
        map: NodeId,
        field: NodeId,
        key: &Shared<ast::Key>,
    ) {
        if self.spread_deletions.is_none() || self.lazy_glob_being_applied {
            return;
        }
        let Node::Field(field) = self.arena.node(field) else {
            unreachable!()
        };
        let path = Rc::new(Path {
            member: Member::Field(field.name.clone()),
            child: None,
        });
        self.record_spread_deletion(map, path, &ast::Child::Key(key.clone()));
    }

    fn record_spread_deletion(&mut self, mut map: NodeId, mut path: Rc<Path>, source: &ast::Child) {
        loop {
            let Node::Map(scope) = self.arena.node(map) else {
                unreachable!()
            };
            let pending = &mut self.spread_deletions.as_mut().unwrap().pending;
            let (version, fields) = pending.entry(map).or_default();
            if *version != Some(scope.structure_version) {
                *fields = scope
                    .fields
                    .iter()
                    .flatten()
                    .copied()
                    .filter(|&id| matches!(self.arena.node(id), Node::Field(f) if f.name.unbox().is_none()))
                    .collect();
                *version = Some(scope.structure_version);
            }
            let count = fields.len();
            if count != 0 {
                if !self.reserve_variable(Some(source), count as u64) {
                    return;
                }
                let state = self.spread_deletions.as_mut().unwrap();
                for &id in &state.pending[&map].1 {
                    let Node::Field(field) = self.arena.node_mut(id) else {
                        unreachable!()
                    };
                    // IR copies retain references. Replace just this placeholder's
                    // handle, so prior copies keep their existing history and later
                    // copies inherit the new history without mutating either use.
                    let reference = &mut field.references.as_mut().unwrap()[0];
                    let previous = ptr::from_ref(&*reference.read());
                    let previous = state.histories.contains_key(&previous).then_some(previous);
                    let detached = Shared::new(reference.read().clone());
                    *reference = detached.clone();
                    state.histories.insert(
                        ptr::from_ref(&*detached.read()),
                        Deletion {
                            _reference: detached.clone(),
                            path: path.clone(),
                            previous,
                        },
                    );
                }
            }
            if !self.arena.board_kind(map).is_empty() {
                return;
            }
            let Some(owner) = self.arena.parent(map) else {
                return;
            };
            let Some(parent) = self.arena.parent_map(owner) else {
                return;
            };
            let member = match self.arena.node(owner) {
                Node::Field(field) => Member::Field(field.name.clone()),
                Node::Edge(edge) => Member::Edge(edge.id.as_ref().unwrap().read().clone()),
                _ => return,
            };
            path = Rc::new(Path {
                member,
                child: Some(path),
            });
            map = parent;
        }
    }

    pub(super) fn apply_spread_deletions(
        &mut self,
        resolved: NodeId,
        placeholder: NodeId,
        source: &ast::Child,
    ) -> Option<NodeId> {
        let Node::Field(field) = self.arena.node(placeholder) else {
            unreachable!()
        };
        let Some(state) = self.spread_deletions.as_ref() else {
            return Some(resolved);
        };
        let Some(first) = field
            .references
            .as_ref()
            .and_then(|refs| refs.first())
            .map(|reference| ptr::from_ref(&*reference.read()))
            .filter(|reference| state.histories.contains_key(reference))
        else {
            return Some(resolved);
        };
        if !self.reserve_variable_copy(source, resolved) {
            return None;
        }
        let copy = self.arena.copy(resolved, None);
        let mut next = Some(first);
        while let Some(reference) = next {
            let deletion = &self.spread_deletions.as_ref().unwrap().histories[&reference];
            let path = deletion.path.clone();
            next = deletion.previous;
            if !self.apply_spread_deletion(copy, &path, source) {
                return None;
            }
        }
        Some(copy)
    }

    fn apply_spread_deletion(
        &mut self,
        mut map: NodeId,
        mut path: &Path,
        source: &ast::Child,
    ) -> bool {
        loop {
            if !self.reserve_variable(Some(source), 1) {
                return false;
            }
            let target = match &path.member {
                Member::Field(name) => self
                    .arena
                    .get_field_indexed(map, std::slice::from_ref(name)),
                Member::Edge(id) => {
                    let edges = self.arena.get_edges_indexed(map, id).unwrap_or_default();
                    if id.glob
                        && let Some(child) = &path.child
                    {
                        return self.reserve_variable(Some(source), edges.len() as u64)
                            && edges.into_iter().all(|edge| {
                                self.arena.map(edge).is_none_or(|map| {
                                    self.apply_spread_deletion(map, child, source)
                                })
                            });
                    }
                    edges.first().copied()
                }
            };
            let Some(target) = target else {
                return true;
            };
            let Some(child) = &path.child else {
                self.clear_edge_property(map, target);
                return true;
            };
            let Some(child_map) = self.arena.map(target) else {
                return true;
            };
            map = child_map;
            path = child;
        }
    }
}
