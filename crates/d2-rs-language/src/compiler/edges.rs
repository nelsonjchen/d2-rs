// SPDX-License-Identifier: MPL-2.0
//! Edge key compilation from pinned d2ir/compile.go, including bounded endpoint
//! expansion and the shared filtered-map/import paths.
use super::{Compiler, edge_creation::error};
use d2_rs_core::{
    ast::{self, Shared},
    ir::*,
};
impl Compiler {
    pub(super) fn ensure_edge_map(&mut self, edge: NodeId) -> NodeId {
        if let Some(map) = self.arena.map(edge) {
            return map;
        }
        let map = self.arena.insert(Some(edge), Node::Map(Map::default()));
        let Node::Edge(e) = self.arena.node_mut(edge) else {
            unreachable!()
        };
        e.map = Some(map);
        map
    }
    pub(super) fn clear_edge_property(&mut self, map: NodeId, field: NodeId) {
        // Property references share the selector's context with its edge.
        // Removing an attribute must skip endpoint-reference deletion.
        let Node::Map(properties) = self.arena.node(map) else {
            unreachable!()
        };
        let fields = properties.fields.as_deref().unwrap_or_default();
        let Some(index) = fields.iter().position(|&id| id == field) else {
            return;
        };
        let last = fields.len() == 1;
        self.arena.remove_field(map, index);
        if last
            && let Some(holder) = self.arena.parent(map)
            && let Node::Field(holder_field) = self.arena.node(holder)
            && holder_field.name.unquoted_string.is_some()
            && holder_field.name.with_scalar_bytes(|name| {
                ast::keywords::RESERVED_KEYWORD_HOLDERS
                    .iter()
                    .any(|keyword| name.eq_ignore_ascii_case(keyword.as_bytes()))
            })
            && let Some(parent) = self.arena.parent_map(holder)
            && let Node::Map(properties) = self.arena.node(parent)
            && let Some(index) = properties
                .fields
                .iter()
                .flatten()
                .position(|&id| id == holder)
        {
            self.arena.remove_field(parent, index);
        }
    }
    pub(super) fn compile_edges(&mut self, context: Shared<RefContext>) {
        let common = context.read().key.as_ref().unwrap().read().key.clone();
        let scope = context.read().scope_map.unwrap();
        let Some(common) = common else {
            self.compile_edges_inner(context);
            return;
        };
        let fields = self.ensure_fields(scope, common.clone(), context.clone(), true);
        if let Some(e) = fields.error {
            self.errors.push(e);
            return;
        }
        for field in fields.fields {
            if self.is_array_field(field) {
                self.errors.push(error(
                    &ast::Child::KeyPath(common.clone()),
                    "cannot index into array",
                ));
                return;
            }
            let map = self.open_field_map(field);
            let mut context = context.read().clone();
            context.scope_map = Some(map);
            self.compile_edges_inner(Shared::new(context))
        }
    }
    fn compile_edges_inner(&mut self, mut context: Shared<RefContext>) {
        let key = context.read().key.clone().unwrap();
        let ids = new_edge_ids(&key.read()).unwrap_or_default();
        for (i, id) in ids.into_iter().enumerate() {
            if self.stopped() {
                return;
            }
            let scope = context.read().scope_map.unwrap();
            let (primary, value, edge_key) = {
                let key = key.read();
                (key.primary.clone(), key.value.clone(), key.edge_key.clone())
            };
            let clearing = primary.null.is_some() || value.null.is_some();
            let delete_edge = clearing && edge_key.is_none();
            if !id.glob && delete_edge {
                self.arena.delete_edge(scope, Some(&id));
                continue;
            }
            let mut next = context.read().clone();
            next.edge = key
                .read()
                .edges
                .as_ref()
                .unwrap()
                .get(i)
                .unwrap()
                .read()
                .clone();
            context = Shared::new(next);
            let edge_ast = context.read().edge.clone().unwrap();
            let select_existing = id.index.is_some() || id.glob || clearing;
            let edges = if select_existing {
                let mut edges = self.query_edges(scope, &id, &context);
                if self.stopped() {
                    return;
                }
                if clearing
                    && (id.glob || edges.is_empty())
                    && let Some(path) = &edge_key
                {
                    self.record_spread_edge_clear(scope, &id, path, &key);
                }
                if edges.is_empty() {
                    if !id.glob && !clearing {
                        self.errors.push(error(
                            &ast::Child::Edge(edge_ast.clone()),
                            "indexed edge does not exist",
                        ))
                    }
                    continue;
                }
                edges.retain(|&edge| {
                    if self.stopped() || !self.filter_value_map(edge, context.clone()) {
                        return false;
                    }
                    if delete_edge {
                        let Node::Edge(e) = self.arena.node(edge) else {
                            unreachable!()
                        };
                        let id = e.id.as_ref().unwrap().read().clone();
                        let map = self.arena.parent_map(edge).expect("edge map");
                        self.arena.delete_edge(map, Some(&id));
                        return false;
                    }
                    if let Some(suspension) =
                        primary.suspension.as_ref().or(value.suspension.as_ref())
                        && !self.lazy_glob_being_applied
                    {
                        let suspended = suspension.read().value;
                        let Node::Edge(e) = self.arena.node_mut(edge) else {
                            unreachable!()
                        };
                        e.suspended = suspended;
                        if !suspended {
                            self.unsuspend_endpoints(edge, scope)
                        }
                    }
                    let reference = Shared::new(EdgeReference {
                        context: Some(context.clone()),
                        due_to_glob: !self.glob_ref_context_stack.is_empty(),
                        due_to_lazy_glob: self.lazy_glob_being_applied,
                    });
                    let Node::Edge(e) = self.arena.node_mut(edge) else {
                        unreachable!()
                    };
                    e.append_reference(reference);
                    self.append_field_references(
                        scope,
                        0,
                        edge_ast.read().src.clone().unwrap(),
                        context.clone(),
                    );
                    self.append_field_references(
                        scope,
                        0,
                        edge_ast.read().dst.clone().unwrap(),
                        context.clone(),
                    );
                    true
                });
                edges
            } else {
                let (edges, err) = self.create_edges(scope, &id, &context);
                if self.stopped() {
                    return;
                }
                if let Some(err) = err {
                    self.errors.push(err);
                    continue;
                }
                edges
            };
            for edge in edges {
                if let Some(path) = &edge_key {
                    let map = self.ensure_edge_map(edge);
                    self.compile_field_path(map, path.clone(), context.clone());
                } else {
                    if primary.unbox().is_some() && primary.suspension.is_none() {
                        if self.ignore_lazy_glob(edge) {
                            return;
                        }
                        self.set_primary(edge, primary.clone())
                    }
                    if let Some(array) = &value.array {
                        self.errors.push(error(
                            &ast::Child::Array(array.clone()),
                            "edges cannot be assigned arrays",
                        ));
                        continue;
                    } else if let Some(map) = &value.map {
                        let dst = self.ensure_edge_map(edge);
                        self.map_ref_context_stack.push(context.clone());
                        // A primary assignment can change the label that the
                        // selected edge's filters just matched.
                        self.compile_map_with_checks(
                            dst,
                            map.clone(),
                            context.read().scope_ast.clone().unwrap(),
                            !select_existing || primary.unbox().is_none(),
                        );
                        self.map_ref_context_stack.pop();
                    } else if value.scalar_box().unbox().is_some() && value.suspension.is_none() {
                        if self.ignore_lazy_glob(edge) {
                            return;
                        }
                        self.set_primary(edge, value.scalar_box())
                    }
                }
            }
        }
    }
    fn append_field_references(
        &mut self,
        map: NodeId,
        i: usize,
        path: Shared<ast::KeyPath>,
        context: Shared<RefContext>,
    ) {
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
        let Some(field) = self.arena.get_field(map, std::slice::from_ref(&*head)) else {
            return;
        };
        let reference = Shared::new(FieldReference {
            string: head.unbox(),
            key_path: Some(path.clone()),
            context: Some(context.clone()),
            due_to_glob: !self.glob_ref_context_stack.is_empty(),
            due_to_lazy_glob: self.lazy_glob_being_applied,
        });
        let Node::Field(f) = self.arena.node_mut(field) else {
            unreachable!()
        };
        f.append_reference(reference);
        if i + 1 < path.read().path.as_ref().unwrap().len()
            && let Some(map) = self.arena.map(field)
        {
            self.append_field_references(map, i + 1, path.clone(), context)
        }
    }
    fn unsuspend_endpoints(&mut self, edge: NodeId, scope: NodeId) {
        let Node::Edge(e) = self.arena.node(edge) else {
            unreachable!()
        };
        let id = e.id.as_ref().unwrap().read();
        let mut paths = [
            id.src_path.clone().unwrap_or_default(),
            id.dst_path.clone().unwrap_or_default(),
        ];
        drop(id);
        let mut container_path = Vec::new();
        let mut current = self.arena.parent_field(edge);
        while let Some(field) = current {
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            if f.name.scalar_bytes() == b"root" {
                break;
            }
            container_path.insert(0, f.name.unbox());
            current = self.arena.parent_field(field);
        }
        let raw = |p: &Option<ast::Child>| ast::ScalarBox::from_child(p.clone()).scalar_bytes();
        let root = self.arena.root_map(scope);
        for path in &mut paths {
            if !path.is_empty()
                && !container_path.is_empty()
                && !equal_fold(&raw(&path[0]), &raw(&container_path[0]))
            {
                let mut absolute = container_path.clone();
                absolute.append(path);
                *path = absolute
            }
            let boxes: Vec<_> = path
                .iter()
                .map(|p| ast::ValueBox::from_child(p.clone()).string_box())
                .collect();
            let Some(field) = self.arena.get_field_indexed(root, &boxes) else {
                continue;
            };
            let mut current = Some(field);
            while let Some(node) = current {
                let Node::Field(f) = self.arena.node_mut(node) else {
                    unreachable!()
                };
                if node != field && f.name.scalar_bytes() == b"root" {
                    break;
                }
                f.suspended = false;
                current = self.arena.parent_field(node);
            }
        }
    }
}
