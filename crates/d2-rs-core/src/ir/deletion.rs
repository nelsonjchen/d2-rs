// SPDX-License-Identifier: MPL-2.0
//! Field deletion and board-base copies from pinned d2ir/d2ir.go.
use super::{Arena, Map, Node, NodeId};
use crate::ast::{ByteString, keywords::RESERVED_KEYWORD_HOLDERS};
impl Arena {
    /// Go Map.deleteEdgesForReferences (without a spread-null cutoff): remove
    /// edges sharing the field's source contexts, up to its board.
    pub fn delete_edges_for_field_references(&mut self, map: NodeId, field: NodeId) {
        // An edge attribute can refer to the edge selector that assigned it,
        // but it is never an endpoint whose removal should delete that edge.
        if self.parent_edge(map).is_some() {
            return;
        }
        let Node::Field(f) = self.node(field) else {
            panic!("expected IR field")
        };
        let refs = f.references.clone().unwrap_or_default();
        for fr in refs {
            let mut current = Some(map);
            while let Some(map) = current {
                let Node::Map(m) = self.node(map) else {
                    panic!("expected IR map")
                };
                // Removing index i leaves every lower index in place.
                let edges = m.edges.clone().unwrap_or_default();
                for (i, &edge) in edges.iter().enumerate().rev() {
                    let Node::Edge(edge) = self.node(edge) else {
                        panic!("expected IR edge")
                    };
                    let matches = edge.references.iter().flatten().any(|er| {
                        match (&er.read().context, &fr.read().context) {
                            (Some(a), Some(b)) => a.ptr_eq(b),
                            (None, None) => true,
                            _ => false,
                        }
                    });
                    if matches {
                        self.remove_edge(map, i);
                    }
                }
                if !self.board_kind(map).is_empty() {
                    break;
                }
                current = self.parent_map(map);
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
                self.delete_edges_for_field_references(map, id);
                self.remove_field(map, i);
                // Go deleteFieldAt: an empty keyword holder has no
                // independent meaning.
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
                    if keyword
                        .is_some_and(|k| RESERVED_KEYWORD_HOLDERS.iter().any(|h| h.as_bytes() == k))
                        && let Some(holder) = self.parent_map(parent)
                        && let Some(index) =
                            self.map_fields(holder).iter().position(|&f| f == parent)
                    {
                        self.remove_field(holder, index);
                    }
                }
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
        let Node::Map(m) = self.node(map) else {
            panic!("expected IR map")
        };
        let fields = m.fields.clone().unwrap_or_default();
        let mut base = Vec::new();
        let mut boards = [None; 3];
        for id in fields {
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
}
