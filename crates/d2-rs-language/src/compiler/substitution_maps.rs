// SPDX-License-Identifier: MPL-2.0
//! Map overlays for whole-value substitutions from pinned d2ir/compile.go.
use super::Compiler;
use d2_rs_core::{
    ast::{self, Node as _},
    ir::{Arena, Node, NodeId},
};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

#[derive(Default)]
pub(super) struct SubstitutionOrders {
    copies: HashMap<NodeId, (NodeId, Rc<ast::Range>)>,
}

pub(super) struct SubstitutionSite {
    primary: NodeId,
    range: Rc<ast::Range>,
    pub(super) source: ast::Child,
}

impl SubstitutionSite {
    pub(super) fn new(primary: NodeId, source: ast::Child) -> Self {
        Self {
            primary,
            range: Rc::new(source.range()),
            source,
        }
    }

    fn before(&self, node: NodeId, range: Option<&ast::Range>) -> bool {
        if let Some(range) = range
            && range.path == self.range.path
            && range.start != range.end
        {
            // Board inheritance copies the field before its children.
            // Compare their original positions within the same file.
            return self.range.before(range);
        }
        self.primary.0 < node.0
    }
}

impl SubstitutionOrders {
    fn before(
        &self,
        arena: &Arena,
        site: &SubstitutionSite,
        node: NodeId,
        source: Option<ast::Child>,
    ) -> bool {
        if !self.copies.is_empty() {
            // A nested alias can overlay a member copied by an earlier
            // substitution. Its position is the earlier use, even if the
            // variable definition appears after both substitutions.
            let mut ancestor = Some(node);
            while let Some(id) = ancestor {
                if let Some((primary, range)) = self.copies.get(&id) {
                    return site.before(*primary, Some(range));
                }
                ancestor = arena.parent(id);
            }
        }
        site.before(node, source.as_ref().map(ast::Node::range).as_ref())
    }

    pub(super) fn copy(
        &mut self,
        arena: &mut Arena,
        site: &SubstitutionSite,
        source: NodeId,
        owner: NodeId,
    ) -> NodeId {
        let copy = arena.copy(source, Some(owner));
        self.copies.insert(copy, (site.primary, site.range.clone()));
        copy
    }
}

impl Compiler {
    pub(super) fn merge_substitution_map(
        &mut self,
        owner: NodeId,
        base: NodeId,
        template: NodeId,
        site: &SubstitutionSite,
        orders: &mut SubstitutionOrders,
    ) -> bool {
        if base == template {
            return true;
        }
        if !self.reserve_variable_copy(&site.source, template) {
            return false;
        }
        self.merge_substitution_fields(owner, base, template, site, orders)
    }

    /// Merge a spread's map at its placeholder (Go expandSubstitution with a
    /// spreadSite). The caller has reserved the copy and removes the placeholder.
    pub(super) fn merge_spread_map(
        &mut self,
        owner: NodeId,
        base: NodeId,
        template: NodeId,
        site: &SubstitutionSite,
        orders: &mut SubstitutionOrders,
    ) -> bool {
        self.merge_substitution_fields(owner, base, template, site, orders)
    }

    fn merge_substitution_fields(
        &mut self,
        owner: NodeId,
        mut base: NodeId,
        template: NodeId,
        site: &SubstitutionSite,
        orders: &mut SubstitutionOrders,
    ) -> bool {
        if base == template {
            return true;
        }
        let Node::Map(map) = self.arena.node(template) else {
            unreachable!()
        };
        if map.fields.as_ref().is_none_or(Vec::is_empty)
            && map.edges.as_ref().is_none_or(Vec::is_empty)
        {
            return true;
        }
        let fields = map.fields.clone().unwrap_or_default();
        let edges = map.edges.clone().unwrap_or_default();
        if self.arena.parent(base) != Some(owner) {
            // Unedited aliases share their template. Detach this occurrence
            // only when the overlay adds fields or edges.
            if !self.reserve_variable_copy(&site.source, base) {
                return false;
            }
            base = self.arena.copy(base, Some(owner));
            self.arena.set_composite(owner, Some(base));
        }

        let mut inserted = Vec::new();
        for field in fields {
            let Node::Field(source) = self.arena.node(field) else {
                unreachable!()
            };
            let name = source.name.clone();
            let target = name
                .unbox()
                .and_then(|_| self.arena.get_field_indexed(base, &[name]));
            if let Some(target) = target {
                let move_to_site = self.substitution_precedes_field(site, target, orders);
                if !self.merge_substitution_member(target, field, site, orders) {
                    return false;
                }
                if move_to_site {
                    inserted.push(target);
                }
            } else {
                let copy = orders.copy(&mut self.arena, site, field, base);
                self.arena.append_field(base, copy);
                inserted.push(copy);
            }
        }
        if !inserted.is_empty() {
            let mut moved = HashSet::with_capacity(inserted.len());
            inserted.retain(|field| moved.insert(*field));
            let Node::Map(map) = self.arena.node(base) else {
                unreachable!()
            };
            let mut preceding = map
                .fields
                .iter()
                .flatten()
                .filter(|field| !moved.contains(field));
            let at = preceding
                .position(|&field| self.substitution_precedes_field(site, field, orders))
                .unwrap_or_else(|| map.fields.as_ref().unwrap().len() - moved.len());
            let Node::Map(map) = self.arena.node_mut(base) else {
                unreachable!()
            };
            let fields = map.fields.as_mut().unwrap();
            fields.retain(|field| !moved.contains(field));
            fields.splice(at..at, inserted);
            self.arena.mark_structure_changed(base);
        }

        for edge in edges {
            let Node::Edge(source) = self.arena.node(edge) else {
                unreachable!()
            };
            let id = source.id.clone().unwrap();
            let target = self
                .arena
                .get_edges_indexed(base, &id.read())
                .and_then(|edges| edges.first().copied());
            if let Some(target) = target {
                if !self.merge_substitution_member(target, edge, site, orders) {
                    return false;
                }
            } else {
                let copy = orders.copy(&mut self.arena, site, edge, base);
                self.arena.append_edge(base, copy);
            }
        }
        true
    }

    fn substitution_precedes_field(
        &self,
        site: &SubstitutionSite,
        field: NodeId,
        orders: &SubstitutionOrders,
    ) -> bool {
        let Node::Field(entry) = self.arena.node(field) else {
            unreachable!()
        };
        let source = entry
            .references
            .as_ref()
            .and_then(|refs| refs.first())
            .and_then(|r| r.read().ast());
        orders.before(&self.arena, site, field, source)
    }

    fn merge_substitution_member(
        &mut self,
        target: NodeId,
        source: NodeId,
        site: &SubstitutionSite,
        orders: &mut SubstitutionOrders,
    ) -> bool {
        let source_primary = self.arena.primary(source);
        let keep_primary = self.arena.primary(target).is_some_and(|id| {
            let Node::Scalar(scalar) = self.arena.node(id) else {
                unreachable!()
            };
            orders.before(&self.arena, site, id, scalar.value.unbox())
        });
        if let Some(primary) = source_primary.filter(|_| !keep_primary) {
            let copy = orders.copy(&mut self.arena, site, primary, target);
            match self.arena.node_mut(target) {
                Node::Field(field) => field.primary = Some(copy),
                Node::Edge(edge) => edge.primary = Some(copy),
                _ => unreachable!(),
            }
        }

        let target_map = self.arena.map(target);
        let source_map = self.arena.map(source);
        if let (Some(base), Some(template)) = (target_map, source_map) {
            if !self.merge_substitution_fields(target, base, template, site, orders) {
                return false;
            }
        } else {
            match (self.arena.node(target), self.arena.node(source)) {
                (Node::Field(base), Node::Field(template)) => {
                    if let Some(composite) = template.composite
                        && !base
                            .composite
                            .is_some_and(|id| orders.before(&self.arena, site, id, None))
                    {
                        let copy = orders.copy(&mut self.arena, site, composite, target);
                        self.arena.set_composite(target, Some(copy));
                    }
                }
                (Node::Edge(_), Node::Edge(_)) => {
                    if let Some(template) = source_map {
                        let copy = orders.copy(&mut self.arena, site, template, target);
                        let Node::Edge(edge) = self.arena.node_mut(target) else {
                            unreachable!()
                        };
                        edge.map = Some(copy);
                    }
                }
                _ => unreachable!(),
            }
        }

        // Keep the winning primary's references last for diagnostics and
        // graph edits, including when the later value was already compiled.
        let prepend = source_primary.is_some() && keep_primary;
        match self.arena.node(source) {
            Node::Field(field) => {
                let incoming = field.references.clone();
                let Node::Field(target) = self.arena.node_mut(target) else {
                    unreachable!()
                };
                merge_references(&mut target.references, incoming, prepend);
            }
            Node::Edge(edge) => {
                let incoming = edge.references.clone();
                let Node::Edge(target) = self.arena.node_mut(target) else {
                    unreachable!()
                };
                merge_references(&mut target.references, incoming, prepend);
            }
            _ => unreachable!(),
        }
        true
    }
}

fn merge_references<T>(current: &mut Option<Vec<T>>, incoming: Option<Vec<T>>, prepend: bool) {
    if let Some(mut incoming) = incoming {
        let current = current.get_or_insert_default();
        if prepend {
            incoming.append(current);
            *current = incoming;
        } else {
            current.append(&mut incoming);
        }
    }
}
