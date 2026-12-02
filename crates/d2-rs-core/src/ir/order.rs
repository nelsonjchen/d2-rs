// SPDX-License-Identifier: MPL-2.0
//! Declaration order across spreads and imports from pinned d2ir/field_order.go.
use super::{Arena, Node, NodeId};
use crate::ast::{Node as _, Shared};
use std::{cmp::Ordering, rc::Rc};

/// Go fieldOrder: a sequence number within an optional chain of enclosing
/// spread/import occurrences. The chain is kept flattened, outermost first.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FieldOrder {
    pub sequence: u64,
    outer: Option<Rc<[u64]>>,
}

impl FieldOrder {
    pub fn new(sequence: u64) -> Self {
        Self {
            sequence,
            outer: None,
        }
    }
    /// Go fieldOrder.within.
    #[must_use]
    pub fn within(&self, outer: &FieldOrder) -> Self {
        let mut path = outer.path();
        path.extend(self.outer.iter().flat_map(|o| o.iter().copied()));
        Self {
            sequence: self.sequence,
            outer: Some(path.into()),
        }
    }
    /// Go fieldOrder.before: lexicographic over the outermost-first path.
    pub fn before(&self, other: &FieldOrder) -> bool {
        let a = self
            .outer
            .iter()
            .flat_map(|o| o.iter())
            .chain([&self.sequence]);
        let b = other
            .outer
            .iter()
            .flat_map(|o| o.iter())
            .chain([&other.sequence]);
        a.cmp(b) == Ordering::Less
    }
    fn path(&self) -> Vec<u64> {
        let mut path: Vec<u64> = self.outer.iter().flat_map(|o| o.iter().copied()).collect();
        path.push(self.sequence);
        path
    }
}

/// Go fieldRefsWithin/edgeRefsWithin: each moved reference is a fresh copy
/// with its occurrence nested in the site; the slice is never nil.
pub fn refs_within<T: Clone + Ordered>(
    refs: Option<&Vec<Shared<T>>>,
    site: &FieldOrder,
) -> Vec<Shared<T>> {
    refs.into_iter()
        .flatten()
        .map(|r| {
            let mut copy = r.read().clone();
            let order = copy.order_mut();
            *order = order.within(site);
            Shared::new(copy)
        })
        .collect()
}

/// References that carry an occurrence order.
pub trait Ordered {
    fn order_mut(&mut self) -> &mut FieldOrder;
}
impl Ordered for super::FieldReference {
    fn order_mut(&mut self) -> &mut FieldOrder {
        &mut self.order
    }
}
impl Ordered for super::EdgeReference {
    fn order_mut(&mut self) -> &mut FieldOrder {
        &mut self.order
    }
}

impl Arena {
    /// d2ir.DeclarationOrder, including the reference that introduced it.
    pub fn declaration_order(&self, node: NodeId) -> Option<(Vec<u64>, usize, super::Reference)> {
        let references: Vec<_> = match self.node(node) {
            Node::Field(field) => field
                .references
                .iter()
                .flatten()
                .cloned()
                .map(super::Reference::Field)
                .collect(),
            Node::Edge(edge) => edge
                .references
                .iter()
                .flatten()
                .cloned()
                .map(super::Reference::Edge)
                .collect(),
            _ => return None,
        };
        let mut best = None;
        for (index, reference) in references.into_iter().enumerate() {
            let Some(context) = reference.context() else {
                continue;
            };
            let context = context.read();
            let (Some(key), Some(ast)) = (context.key.as_ref(), reference.ast()) else {
                continue;
            };
            let authored = !reference.due_to_glob() && key.read().edge_index.is_none();
            let position = ast.range().start;
            let order = match &reference {
                super::Reference::Field(field) => field.read().order.clone(),
                super::Reference::Edge(edge) => edge.read().order.clone(),
            };
            if best.as_ref().is_none_or(
                |(best_authored, best_order, best_position, ..): &(
                    bool,
                    FieldOrder,
                    crate::ast::Position,
                    usize,
                    _,
                )| {
                    (authored && !best_authored)
                        || (authored == *best_authored
                            && (order.before(best_order)
                                || (!best_order.before(&order) && position.before(*best_position))))
                },
            ) {
                best = Some((authored, order, position, index, reference));
            }
        }
        let (_, order, position, index, reference) = best?;
        let mut path = order.path();
        path.extend([0, position.line as u64, position.column as u64]);
        Some((path, index, reference))
    }

    fn nest_scalar_order(&mut self, scalar: Option<NodeId>, site: &FieldOrder) {
        if let Some(id) = scalar.filter(|&id| !self.is_nil_scalar(id))
            && let Node::Scalar(s) = self.node_mut(id)
        {
            s.order = s.order.within(site);
        }
    }
    /// Go Field.nestDeclarationOrder.
    pub fn nest_field_declaration_order(&mut self, field: NodeId, site: &FieldOrder) {
        let Node::Field(f) = self.node_mut(field) else {
            panic!("expected IR field")
        };
        if let Some(order) = &mut f.template_null {
            *order = order.within(site);
        }
        f.declaration = f.declaration.within(site);
        f.references = Some(refs_within(f.references.as_ref(), site));
        if f.composite.is_some() {
            f.composite_order = f.composite_order.within(site);
        }
        if f.map_reset.sequence != 0 {
            f.map_reset = f.map_reset.within(site);
        }
        let primary = f.primary;
        self.nest_scalar_order(primary, site);
        if let Some(map) = self.map(field)
            && self.parent(map) == Some(field)
        {
            self.nest_map_declaration_order(map, site);
        }
    }
    /// Go Edge.nestDeclarationOrder.
    pub fn nest_edge_declaration_order(&mut self, edge: NodeId, site: &FieldOrder) {
        let Node::Edge(e) = self.node_mut(edge) else {
            panic!("expected IR edge")
        };
        e.references = Some(refs_within(e.references.as_ref(), site));
        let (primary, map) = (e.primary, e.map);
        self.nest_scalar_order(primary, site);
        if let Some(map) = map {
            self.nest_map_declaration_order(map, site);
        }
    }
    /// Go Map.nestDeclarationOrder.
    pub fn nest_map_declaration_order(&mut self, map: NodeId, site: &FieldOrder) {
        self.nest_edge_rules(map, site);
        let Node::Map(m) = self.node(map) else {
            panic!("expected IR map")
        };
        let fields = m.fields.clone().unwrap_or_default();
        let edges = m.edges.clone().unwrap_or_default();
        for field in fields {
            self.nest_field_declaration_order(field, site);
        }
        for edge in edges {
            self.nest_edge_declaration_order(edge, site);
        }
    }
    /// Go Field.copyAliasMap: copy an alias's map under `parent` and anchor its
    /// declarations at this occurrence.
    pub fn copy_alias_map(&mut self, field: NodeId, parent: NodeId) -> NodeId {
        let Node::Field(f) = self.node(field) else {
            panic!("expected IR field")
        };
        let order = f.composite_order.clone();
        let map = self.map(field).expect("alias field has no map");
        let copy = self.copy(map, Some(parent));
        self.nest_map_declaration_order(copy, &order);
        copy
    }
}

#[cfg(test)]
mod tests {
    use super::FieldOrder;
    #[test]
    fn nested_orders_compare_outermost_first() {
        let site = FieldOrder::new(5);
        let inner = FieldOrder::new(9).within(&site);
        assert!(FieldOrder::new(4).before(&inner));
        assert!(inner.before(&FieldOrder::new(6)));
        assert!(FieldOrder::new(5).before(&inner));
        let nested = FieldOrder::new(1).within(&inner);
        assert_eq!(nested.path(), vec![5, 9, 1]);
        // A zero site still nests (Go `var fallback fieldOrder`).
        assert_eq!(
            FieldOrder::new(3).within(&FieldOrder::default()).path(),
            vec![0, 3]
        );
    }
}
