// SPDX-License-Identifier: MPL-2.0
//! Discarding a map's earlier occurrences at a deferred null or array, from
//! pinned d2ir/spread_reset.go and spread_null.go.
use super::{Arena, FieldOrder, FieldReference, Node, NodeId};
use crate::ast::Shared;
use std::cmp::Ordering;

fn by_order(a: &FieldOrder, b: &FieldOrder) -> Ordering {
    if a.before(b) {
        Ordering::Less
    } else if b.before(a) {
        Ordering::Greater
    } else {
        Ordering::Equal
    }
}

impl Arena {
    /// Go Map.sortFieldsByDeclaration (stable).
    pub fn sort_fields_by_declaration(&mut self, map: NodeId) {
        let mut keyed: Vec<_> = self
            .map_fields(map)
            .iter()
            .map(|&f| {
                let Node::Field(field) = self.node(f) else {
                    unreachable!()
                };
                (field.declaration.clone(), f)
            })
            .collect();
        if keyed
            .windows(2)
            .all(|w| by_order(&w[0].0, &w[1].0) != Ordering::Greater)
        {
            return;
        }
        keyed.sort_by(|a, b| by_order(&a.0, &b.0));
        let Node::Map(m) = self.node_mut(map) else {
            unreachable!()
        };
        m.fields = Some(keyed.into_iter().map(|(_, f)| f).collect());
    }
    /// Go Map.discardBefore: retain each later occurrence, including a bare
    /// key that recreated a cleared field.
    pub fn discard_before(&mut self, map: NodeId, site: &FieldOrder) {
        let fields = self.map_fields(map).to_vec();
        for (i, field) in fields.into_iter().enumerate().rev() {
            if !self.retain_after(field, site) {
                self.remove_field(map, i);
            }
        }
        self.sort_fields_by_declaration(map);
        let edges = match self.node(map) {
            Node::Map(m) => m.edges.clone().unwrap_or_default(),
            _ => unreachable!(),
        };
        for (i, edge) in edges.into_iter().enumerate().rev() {
            let Node::Edge(e) = self.node(edge) else {
                unreachable!()
            };
            let first = e
                .references
                .as_ref()
                .and_then(|r| r.first())
                .expect("edge without references");
            if !site.before(&first.read().order) {
                self.remove_edge(map, i);
            }
        }
    }
    /// Go Field.retainAfter.
    pub fn retain_after(&mut self, field: NodeId, site: &FieldOrder) -> bool {
        let mut first: Option<FieldOrder> = None;
        let mut remember = |order: &FieldOrder| {
            if site.before(order) && first.as_ref().is_none_or(|f| order.before(f)) {
                first = Some(order.clone());
            }
        };
        let Node::Field(f) = self.node(field) else {
            unreachable!()
        };
        remember(&f.declaration);
        for r in f.references.iter().flatten() {
            remember(&r.read().order);
        }
        let (primary, composite, composite_order) =
            (f.primary, f.composite, f.composite_order.clone());
        if let Some(p) = primary.filter(|&p| !self.is_nil_scalar(p)) {
            let Node::Scalar(s) = self.node(p) else {
                unreachable!()
            };
            let order = s.order.clone();
            remember(&order);
            if !site.before(&order) {
                let Node::Field(f) = self.node_mut(field) else {
                    unreachable!()
                };
                f.primary = None;
            }
        }
        if composite.is_some() {
            remember(&composite_order);
            match self.map(field).filter(|&m| self.parent(m) == Some(field)) {
                Some(m) => {
                    self.discard_before(m, site);
                    let fields = self.map_fields(m);
                    if let Some(&child) = fields.first() {
                        let Node::Field(c) = self.node(child) else {
                            unreachable!()
                        };
                        remember(&c.declaration.clone());
                    }
                    let empty = self.map_fields(m).is_empty()
                        && match self.node(m) {
                            Node::Map(m) => m.edges.as_ref().is_none_or(Vec::is_empty),
                            _ => unreachable!(),
                        };
                    if empty && !site.before(&composite_order) {
                        self.set_composite(field, None);
                    }
                }
                None => {
                    if !site.before(&composite_order) {
                        self.set_composite(field, None);
                    }
                }
            }
        }
        let Some(first) = first else {
            return false;
        };
        let Node::Field(f) = self.node_mut(field) else {
            unreachable!()
        };
        f.declaration = first;
        // Implicit holders (for example a synthetic common edge scope) may
        // survive solely through their children. Keep their diagnostic location.
        if f.references
            .iter()
            .flatten()
            .any(|r| site.before(&r.read().order))
        {
            f.references
                .as_mut()
                .unwrap()
                .retain(|r| site.before(&r.read().order));
        }
        true
    }
    /// Go Edge.recreatedAfter: several uses of an edge template can share an
    /// edge ID and source context. Retain only the creation and edits after
    /// its endpoint was recreated.
    pub fn recreated_after(&mut self, edge: NodeId, cutoff: &FieldOrder) -> bool {
        let Node::Edge(e) = self.node(edge) else {
            unreachable!()
        };
        let recreated = e.references.iter().flatten().any(|r| {
            let r = r.read();
            cutoff.before(&r.order)
                && r.context.as_ref().is_some_and(|c| {
                    c.read()
                        .key
                        .as_ref()
                        .is_some_and(|k| k.read().edge_index.is_none())
                })
        });
        if !recreated {
            return false;
        }
        let primary = e.primary;
        let map = e.map;
        let Node::Edge(e) = self.node_mut(edge) else {
            unreachable!()
        };
        if let Some(refs) = e.references.as_mut() {
            refs.retain(|r| cutoff.before(&r.read().order));
        }
        if let Some(p) = primary.filter(|&p| !self.is_nil_scalar(p)) {
            let Node::Scalar(s) = self.node(p) else {
                unreachable!()
            };
            if !cutoff.before(&s.order) {
                let Node::Edge(e) = self.node_mut(edge) else {
                    unreachable!()
                };
                e.primary = None;
            }
        }
        if let Some(m) = map {
            self.discard_before(m, cutoff);
            let empty = self.map_fields(m).is_empty()
                && match self.node(m) {
                    Node::Map(m) => m.edges.as_ref().is_none_or(Vec::is_empty),
                    _ => unreachable!(),
                };
            let Node::Edge(e) = self.node(edge) else {
                unreachable!()
            };
            let map_value = e.references.iter().flatten().any(|r| {
                r.read().context.as_ref().is_some_and(|c| {
                    c.read()
                        .key
                        .as_ref()
                        .is_some_and(|k| k.read().value.map.is_some())
                })
            });
            if empty && !map_value {
                let Node::Edge(e) = self.node_mut(edge) else {
                    unreachable!()
                };
                e.map = None;
            }
        }
        true
    }
    /// Go Map.deleteEdgesForReferences: remove edges that share a reference
    /// context, up to the board. With a cutoff, only endpoint references
    /// before it count, and an edge recreated after it is trimmed instead.
    pub fn delete_edges_for_references(
        &mut self,
        map: NodeId,
        refs: &[Shared<FieldReference>],
        cutoff: Option<&FieldOrder>,
    ) {
        // An edge attribute can refer to the edge selector that assigned it,
        // but it is never an endpoint whose removal should delete that edge.
        if self.parent_edge(map).is_some() {
            return;
        }
        for fr in refs {
            let fr = fr.read();
            if let Some(cutoff) = cutoff {
                let in_edge = fr.context.as_ref().is_some_and(|c| c.read().edge.is_some());
                if !in_edge || cutoff.before(&fr.order) {
                    continue;
                }
            }
            let mut current = Some(map);
            while let Some(scope) = current {
                let edges = match self.node(scope) {
                    Node::Map(m) => m.edges.clone().unwrap_or_default(),
                    _ => panic!("expected IR map"),
                };
                // Removing index i leaves every lower index in place.
                for (i, edge) in edges.into_iter().enumerate().rev() {
                    let Node::Edge(e) = self.node(edge) else {
                        panic!("expected IR edge")
                    };
                    let matches = e.references.iter().flatten().any(|er| {
                        match (&er.read().context, &fr.context) {
                            (Some(a), Some(b)) => a.ptr_eq(b),
                            (None, None) => true,
                            _ => false,
                        }
                    });
                    if matches && cutoff.is_none_or(|c| !self.recreated_after(edge, c)) {
                        self.remove_edge(scope, i);
                    }
                }
                if !self.board_kind(scope).is_empty() {
                    break;
                }
                current = self.parent_map(scope);
            }
        }
    }
}
