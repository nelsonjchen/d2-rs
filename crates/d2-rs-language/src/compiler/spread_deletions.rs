// SPDX-License-Identifier: MPL-2.0
//! Pending edge-property deletions from pinned d2ir/spread_delete.go.
use super::Compiler;
use d2_rs_core::{
    ast::{self, Shared},
    ir::{
        EdgeId, FieldOrder, Node, NodeId, SpreadDeletion, SpreadMember as Path,
        SpreadTarget as Member,
    },
};
use std::{collections::HashMap, rc::Rc};

#[derive(Default)]
pub(super) struct SpreadDeletions {
    pending: HashMap<NodeId, (Option<u64>, Vec<NodeId>)>,
}

fn field_name(part: Option<ast::Child>) -> ast::StringBox {
    ast::ValueBox::from_child(part).string_box()
}

impl Compiler {
    pub(super) fn record_spread_edge_clear(
        &mut self,
        map: NodeId,
        id: &EdgeId,
        property: Option<&Shared<ast::KeyPath>>,
        key: &Shared<ast::Key>,
    ) {
        // Go recordSpreadEdgeDeletion: the deletion is recorded in the edge's
        // owning scope, which underscores or a shared prefix can change.
        if self.spread_deletions.is_none() {
            return;
        }
        let Ok(resolved) = id.resolve(&self.arena, map) else {
            return;
        };
        let mut child = None;
        let parts = property.map(|p| p.read().ida()).unwrap_or_default();
        for part in parts.into_iter().flatten().rev() {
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
        if self.spread_deletions.is_none() {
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

    /// Go recordSpreadDeletion: a lazy glob's deletion applies only to
    /// spreads declared before its rule.
    /// Go recordSpreadDeletion for a deleted edge.
    pub(super) fn record_spread_edge_removal(&mut self, edge: NodeId, key: &Shared<ast::Key>) {
        if self.spread_deletions.is_none() {
            return;
        }
        let Node::Edge(e) = self.arena.node(edge) else {
            unreachable!()
        };
        let path = Rc::new(Path {
            member: Member::Edge(e.id.as_ref().unwrap().read().clone()),
            child: None,
        });
        let map = self.arena.parent_map(edge).expect("edge map");
        self.record_spread_deletion(map, path, &ast::Child::Key(key.clone()));
    }

    fn record_spread_deletion(&mut self, map: NodeId, path: Rc<Path>, source: &ast::Child) {
        let cutoff = self
            .glob_ref_context_stack
            .first()
            .filter(|_| self.lazy_glob_being_applied)
            .map(|rule| rule.read().order.clone());
        self.record_spread_deletion_before(map, path, source, cutoff.as_ref());
    }

    /// Go recordSpreadDeletionBefore.
    pub(super) fn record_spread_deletion_before(
        &mut self,
        mut map: NodeId,
        mut path: Rc<Path>,
        source: &ast::Child,
        cutoff: Option<&FieldOrder>,
    ) {
        if self.spread_deletions.is_none() {
            return;
        }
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
                    if cutoff.is_some_and(|c| !field.declaration.before(c)) {
                        continue;
                    }
                    // Go Field.spreadDeletions: prior copies keep their existing
                    // list, and later copies share the extended one.
                    field.spread_deletions = Some(Rc::new(SpreadDeletion {
                        path: path.clone(),
                        next: field.spread_deletions.take(),
                    }));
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

    /// Go keepChildAfterGlobDeletion: a lazy rule targeting a child runs when
    /// its containing shape first appears. During spread replay, that shape
    /// already contains its later explicit writes.
    pub(super) fn keep_child_after_glob_deletion(
        &self,
        field: NodeId,
        context: &Shared<d2_rs_core::ir::RefContext>,
    ) -> bool {
        if !self.replaying_spread_globs {
            return false;
        }
        let Some(rule) = self.glob_ref_context_stack.first() else {
            return false;
        };
        if rule.ptr_eq(context)
            && let Some(key) = context.read().key.as_ref().unwrap().read().key.clone()
        {
            let key = key.read();
            let len = key.path.as_ref().map_or(0, ast::SharedSlice::len) as isize;
            if key.first_glob() == len - 1 {
                return false;
            }
        }
        let rule = rule.read();
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        let primary = f
            .primary
            .filter(|&p| !self.arena.is_nil_scalar(p))
            .is_some_and(|p| {
                let Node::Scalar(s) = self.arena.node(p) else {
                    unreachable!()
                };
                rule.order.before(&s.order)
            });
        primary || (f.composite.is_some() && rule.order.before(&f.composite_order))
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
        let Some(first) = field.spread_deletions.clone() else {
            return Some(resolved);
        };
        if !self.reserve_variable_copy(source, resolved) {
            return None;
        }
        let copy = self.arena.copy(resolved, None);
        self.require_warning_walk();
        let mut next = Some(first);
        while let Some(deletion) = next {
            if !self.apply_spread_deletion(copy, &deletion.path, source) {
                return None;
            }
            next = deletion.next.clone();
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
                match &path.member {
                    Member::Field(_) => self.arena.delete_field_node(map, target),
                    Member::Edge(id) => {
                        self.arena.delete_edge(map, Some(id));
                    }
                }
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

#[cfg(test)]
mod tests {
    use d2_rs_core::ast::Shared;

    #[test]
    fn null_after_unresolved_spread_reports_the_missing_variable() {
        // Go DeleteField skips an unresolved spread placeholder (nil Name);
        // the spread then reports its variable instead of panicking.
        for source in [
            "...${t}; a: null",
            "...${t}; a: null; a -> c",
            "...${t}; a: null; ...${t}",
            "...${t}\na: 1\na: null",
        ] {
            let parsed = crate::parse("main.d2", source.as_bytes(), None);
            assert!(parsed.error.is_none());
            let messages = match super::super::compile::compile_ir(Shared::new(parsed.map)) {
                Ok((c, _)) => c.errors.iter().map(ToString::to_string).collect(),
                Err(error) => vec![error.to_string()],
            };
            assert!(
                messages
                    .iter()
                    .any(|m| m.contains(r#"could not resolve variable "t""#)),
                "{source}: {messages:?}"
            );
        }
    }
}
