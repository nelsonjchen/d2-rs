// SPDX-License-Identifier: MPL-2.0
//! Field deletion and board-base copies from pinned d2ir/d2ir.go.
use super::{Arena, Map, Node, NodeId};
use crate::ast::{ByteString, keywords::RESERVED_KEYWORD_HOLDERS};
impl Arena {
    /// Go Map.deleteEdgesForReferences (without a spread-null cutoff): remove
    /// edges sharing the field's source contexts, up to its board.
    pub fn delete_edges_for_field_references(&mut self, map: NodeId, field: NodeId) {
        let Node::Field(f) = self.node(field) else {
            panic!("expected IR field")
        };
        let refs = f.references.clone().unwrap_or_default();
        self.delete_edges_for_references(map, &refs, None);
    }
    /// Go Map.deleteField: delete this field (by identity) if `map` holds it.
    pub fn delete_field_node(&mut self, map: NodeId, field: NodeId) {
        if let Some(i) = self.map_fields(map).iter().position(|&f| f == field) {
            self.delete_field_at(map, i);
        }
    }
    /// Go Map.deleteFieldAt.
    fn delete_field_at(&mut self, map: NodeId, i: usize) {
        let id = self.map_fields(map)[i];
        self.delete_edges_for_field_references(map, id);
        self.remove_field(map, i);
        // Go deleteFieldAt: an empty keyword holder has no independent meaning.
        if let Some(parent) = self.parent_field(id)
            && self.map_fields(map).is_empty()
        {
            let Node::Field(f) = self.node(parent) else {
                unreachable!()
            };
            let keyword = f
                .name
                .unquoted_string
                .is_some()
                .then(|| super::pattern::go_lowercase(&f.name.scalar_bytes()));
            if keyword.is_some_and(|k| RESERVED_KEYWORD_HOLDERS.iter().any(|h| h.as_bytes() == k))
                && let Some(holder) = self.parent_map(parent)
                && let Some(index) = self.map_fields(holder).iter().position(|&f| f == parent)
            {
                self.remove_field(holder, index);
            }
        }
    }
    /// Delete the first matching field. Quote forms do not affect this lookup.
    pub fn delete_field(&mut self, map: NodeId, path: &[ByteString]) -> Option<NodeId> {
        let (name, rest) = path.split_first()?;
        let Node::Map(m) = self.node(map) else {
            panic!("expected IR map")
        };
        let fields = m.fields.clone().unwrap_or_default();
        for (i, id) in fields.into_iter().enumerate() {
            let Node::Field(f) = self.node(id) else {
                panic!("expected IR field")
            };
            // Go DeleteField skips an unresolved spread placeholder (nil Name).
            if f.name.unbox().is_none()
                || super::maps::fold_string(&f.name.scalar_bytes())
                    != super::maps::fold_string(name.as_bytes())
            {
                continue;
            }
            if rest.is_empty() {
                self.delete_field_at(map, i);
                return Some(id);
            }
            if let Some(map) = self.map(id) {
                return self.delete_field(map, rest);
            }
        }
        None
    }
    /// Copy without the first layers/scenarios/steps fields. The source is also
    /// reordered, and edges sharing those fields' contexts are removed first.
    pub fn copy_base(&mut self, map: Option<NodeId>, new_parent: Option<NodeId>) -> NodeId {
        let Some(map) = map else {
            if new_parent.is_none() {
                let id = self.new_root();
                let Node::Map(m) = self.node_mut(id) else {
                    unreachable!()
                };
                m.fields = Some(Vec::new());
                return id;
            }
            return self.insert(
                new_parent,
                Node::Map(Map {
                    fields: Some(Vec::new()),
                    ..Default::default()
                }),
            );
        };
        let (base, boards) = self.base_copy_fields(map);
        self.copy_selected_base(map, new_parent, base, boards)
    }

    /// Copy a base after the caller has reserved work for its selected fields.
    /// `base` and `boards` come from `base_copy_fields(map)`.
    pub fn copy_selected_base(
        &mut self,
        map: NodeId,
        new_parent: Option<NodeId>,
        mut base: Vec<NodeId>,
        boards: [Option<NodeId>; 3],
    ) -> NodeId {
        for board in boards.into_iter().flatten() {
            self.delete_edges_for_field_references(map, board);
        }
        let Node::Map(m) = self.node_mut(map) else {
            unreachable!()
        };
        m.fields = Some(base.clone());
        let copy = self.copy(map, new_parent);
        base.extend(boards.into_iter().flatten());
        let Node::Map(m) = self.node_mut(map) else {
            unreachable!()
        };
        m.fields = Some(base);
        self.field_indexes.remove(&map);
        copy
    }

    /// Partition the source fields the same way for a base copy and its budget.
    pub fn base_copy_fields(&self, map: NodeId) -> (Vec<NodeId>, [Option<NodeId>; 3]) {
        let fields = self.map_fields(map);
        let mut base = Vec::with_capacity(fields.len());
        let mut boards = [None; 3];
        for &id in fields {
            let Node::Field(f) = self.node(id) else {
                panic!("expected IR field")
            };
            let index = f.name.unbox().and_then(|_| {
                let folded = super::maps::fold_string(&f.name.scalar_bytes());
                ["LAYERS", "SCENARIOS", "STEPS"]
                    .iter()
                    .position(|k| *k == folded)
            });
            if let Some(i) = index
                && boards[i].is_none()
            {
                boards[i] = Some(id);
            } else {
                base.push(id);
            }
        }
        (base, boards)
    }
}
