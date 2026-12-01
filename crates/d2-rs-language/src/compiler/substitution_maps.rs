// SPDX-License-Identifier: MPL-2.0
//! Spread and whole-value substitution merges from pinned d2ir/merge.go and
//! applyCompositeSubstitution (d2ir/compile.go), with a compiler-backed
//! spreadSite: `allows` keeps assignments that follow the site.
use super::Compiler;
use d2_rs_core::{
    ast,
    ir::{FieldOrder, Node, NodeId, refs_within},
};
use std::collections::HashSet;

/// Go spreadSite with a compiler. `source` charges the variable budget.
pub(super) struct SpreadSite {
    order: FieldOrder,
    pub(super) source: ast::Child,
}

impl SpreadSite {
    pub(super) fn new(order: FieldOrder, source: ast::Child) -> Self {
        Self { order, source }
    }
    pub(super) fn before(&self, order: &FieldOrder) -> bool {
        self.order.before(order)
    }
    /// Go spreadSite.allows.
    fn allows(&self, order: &FieldOrder) -> bool {
        !self.before(order)
    }
    /// Go spreadSite.place.
    pub(super) fn order(&self) -> &FieldOrder {
        &self.order
    }
    pub(super) fn place(&self, order: &FieldOrder) -> FieldOrder {
        order.within(&self.order)
    }
}

impl Compiler {
    fn field_declaration(&self, field: NodeId) -> &FieldOrder {
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        &f.declaration
    }
    /// Go spreadSite.insertionIndex.
    fn insertion_index(&self, map: NodeId, site: &SpreadSite) -> usize {
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        let fields = m.fields.as_deref().unwrap_or_default();
        fields
            .iter()
            .position(|&f| site.before(self.field_declaration(f)))
            .unwrap_or(fields.len())
    }
    /// Go applyCompositeSubstitution for a map value.
    pub(super) fn apply_composite_substitution(
        &mut self,
        field: NodeId,
        value: NodeId,
        site: &SpreadSite,
    ) -> bool {
        if matches!(self.arena.node(value), Node::Array(_)) && self.apply_array_reset(field, site) {
            return true;
        }
        if self.arena.map(value).is_some() {
            self.note_map_opening(field, &site.order);
        }
        let value_map = self.arena.map(value);
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        let (map_reset, composite_order) = (f.map_reset.clone(), f.composite_order.clone());
        if let (Some(map), Some(value_map)) = (self.arena.map(field), value_map) {
            if site.order.before(&map_reset) {
                return true;
            }
            if !self.reserve_variable_copy(&site.source, value) {
                return false;
            }
            let mut map = map;
            if self.arena.parent(map) != Some(field) {
                if !self.reserve_variable_copy(&site.source, map) {
                    return false;
                }
                map = self.arena.copy_alias_map(field, field);
                self.arena.set_composite(field, Some(map));
            }
            let at = self.insertion_index(map, site);
            if !self.spread_merge_map(map, value_map, site, at) {
                return false;
            }
        } else if !site.order.before(&composite_order) {
            self.arena.set_composite(field, Some(value));
            self.note_warning_field(field);
        }
        if !site.order.before(&composite_order) {
            let Node::Field(f) = self.arena.node_mut(field) else {
                unreachable!()
            };
            f.composite_order = site.order.clone();
        }
        true
    }
    /// Go compileSubstitutions for an edge map value.
    pub(super) fn apply_edge_substitution(
        &mut self,
        edge: NodeId,
        value_map: NodeId,
        site: &SpreadSite,
    ) -> bool {
        if !self.reserve_variable_copy(&site.source, value_map) {
            return false;
        }
        if let Some(map) = self.arena.map(edge) {
            let at = self.insertion_index(map, site);
            return self.spread_merge_map(map, value_map, site, at);
        }
        self.require_warning_walk();
        let copy = self.arena.copy(value_map, Some(edge));
        self.arena.nest_map_declaration_order(copy, &site.order);
        let Node::Edge(e) = self.arena.node_mut(edge) else {
            unreachable!()
        };
        e.map = Some(copy);
        true
    }
    /// Go expandSubstitution with a compiler: merge a spread's map at its
    /// placeholder's declaration. The caller removes the placeholder.
    pub(super) fn expand_spread(
        &mut self,
        map: NodeId,
        resolved: NodeId,
        placeholder: NodeId,
        source: ast::Child,
    ) -> bool {
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        let fields = m.fields.as_deref().unwrap_or_default();
        let at = fields
            .iter()
            .position(|&f| f == placeholder)
            .unwrap_or(fields.len());
        let site = SpreadSite::new(self.field_declaration(placeholder).clone(), source);
        if !self.spread_merge_map(map, resolved, &site, at) {
            return false;
        }
        if self.has_template_null && !self.stopped() && !self.arena.is_var(map) {
            self.collect_spread_nulls(map, resolved, &site);
        }
        true
    }
    /// Go mergeMap with a compiler-backed site.
    fn spread_merge_map(
        &mut self,
        map: NodeId,
        overlay: NodeId,
        site: &SpreadSite,
        at: usize,
    ) -> bool {
        self.require_warning_walk();
        if let Some(rules) = self.arena.edge_property_rules(overlay) {
            self.arena.merge_edge_rules(map, &rules, Some(&site.order));
        }
        let Node::Map(m) = self.arena.node(overlay) else {
            unreachable!()
        };
        let fields = m.fields.clone().unwrap_or_default();
        let edges = m.edges.clone().unwrap_or_default();
        let mut spread = HashSet::with_capacity(fields.len());
        let mut insert = Vec::new();
        for field in fields {
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let name = f.name.clone();
            // An unresolved spread placeholder always has its own slot.
            let target = name
                .unbox()
                .and_then(|_| self.arena.get_field_indexed(map, &[name]));
            let target = match target {
                Some(target) => {
                    if !self.spread_overlay_field(target, field, site) {
                        return false;
                    }
                    if self.halted {
                        return true;
                    }
                    target
                }
                None => {
                    let copy = self.arena.copy(field, Some(map));
                    self.arena.nest_field_declaration_order(copy, &site.order);
                    self.arena.append_field(map, copy);
                    copy
                }
            };
            if spread.insert(target) {
                insert.push(target);
            }
        }
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        for f in m.fields.iter().flatten().take(at) {
            spread.remove(f);
        }
        if !spread.is_empty() {
            insert.retain(|f| spread.contains(f));
            let Node::Map(m) = self.arena.node_mut(map) else {
                unreachable!()
            };
            let fields = m.fields.as_mut().unwrap();
            let tail: Vec<_> = fields[at..]
                .iter()
                .copied()
                .filter(|f| !spread.contains(f))
                .collect();
            fields.truncate(at);
            fields.extend(insert);
            fields.extend(tail);
        }
        for edge in edges {
            let Node::Edge(e) = self.arena.node(edge) else {
                unreachable!()
            };
            let id = e.id.clone().unwrap();
            let target = self
                .arena
                .get_edges_indexed(map, &id.read())
                .and_then(|edges| edges.first().copied());
            match target {
                Some(target) => {
                    if !self.spread_overlay_edge(target, edge, site) {
                        return false;
                    }
                }
                None => {
                    let copy = self.arena.copy(edge, Some(map));
                    self.arena.nest_edge_declaration_order(copy, &site.order);
                    self.arena.append_edge(map, copy);
                }
            }
        }
        true
    }
    pub(super) fn primary_order(&self, node: NodeId) -> Option<FieldOrder> {
        let primary = self.arena.primary(node)?;
        let Node::Scalar(s) = self.arena.node(primary) else {
            unreachable!()
        };
        Some(s.order.clone())
    }
    /// Go overlayFieldAt with a compiler-backed site.
    fn spread_overlay_field(&mut self, base: NodeId, overlay: NodeId, site: &SpreadSite) -> bool {
        self.require_warning_walk();
        let Node::Field(of) = self.arena.node(overlay) else {
            unreachable!()
        };
        let (of_null, of_declaration, of_primary, of_composite, of_composite_order) = (
            of.template_null.clone(),
            of.declaration.clone(),
            of.primary,
            of.composite,
            of.composite_order.clone(),
        );
        if let Some(order) = of_null {
            let order = site.place(&order);
            let Node::Field(bf) = self.arena.node_mut(base) else {
                unreachable!()
            };
            if bf.template_null.as_ref().is_none_or(|t| t.before(&order)) {
                bf.template_null = Some(order);
            }
        }
        // Composite substitutions share their variable's map until an overlay
        // edits it. Detach this occurrence and anchor its children at the use.
        if self.arena.map(overlay).is_some()
            && let Some(map) = self.arena.map(base)
            && self.arena.parent(map) != Some(base)
        {
            if !self.reserve_variable_copy(&site.source, map) {
                return false;
            }
            let copy = self.arena.copy_alias_map(base, base);
            self.arena.set_composite(base, Some(copy));
        }
        let Node::Field(bf) = self.arena.node_mut(base) else {
            unreachable!()
        };
        if site.before(&bf.declaration) {
            bf.declaration = of_declaration.within(&site.order);
        }
        let apply_primary = of_primary.is_some()
            && self
                .primary_order(base)
                .is_none_or(|order| site.allows(&order));
        if apply_primary {
            let copy = self.arena.copy(of_primary.unwrap(), Some(base));
            let Node::Scalar(s) = self.arena.node_mut(copy) else {
                unreachable!()
            };
            s.order = site.place(&s.order);
            let Node::Field(f) = self.arena.node_mut(base) else {
                unreachable!()
            };
            f.primary = Some(copy);
        }
        if self.arena.map(overlay).is_some() {
            self.note_map_opening(base, &site.order);
        }
        let reset = |c: &mut Self, composite: NodeId| {
            matches!(c.arena.node(composite), Node::Array(_)) && c.apply_array_reset(base, site)
        };
        if let Some(composite) = of_composite.filter(|&composite| !reset(self, composite)) {
            let Node::Field(bf) = self.arena.node(base) else {
                unreachable!()
            };
            let (map_reset, composite_order) = (bf.map_reset.clone(), bf.composite_order.clone());
            let array = matches!(self.arena.node(composite), Node::Array(_));
            match (self.arena.map(base), self.arena.map(overlay)) {
                (Some(base_map), Some(overlay_map)) => {
                    if site.allows(&map_reset) {
                        let at = self.insertion_index(base_map, site);
                        if !self.spread_merge_map(base_map, overlay_map, site, at) {
                            return false;
                        }
                    }
                    if site.allows(&composite_order) {
                        let Node::Field(f) = self.arena.node_mut(base) else {
                            unreachable!()
                        };
                        f.composite_order = site.place(&of_composite_order);
                    }
                }
                (_, overlay_map) if site.allows(&composite_order) => {
                    let before = self.structure_counts(base);
                    let copy = match overlay_map {
                        Some(m) if self.arena.parent(m) != Some(overlay) => {
                            self.arena.copy_alias_map(overlay, base)
                        }
                        _ => self.arena.copy(composite, Some(base)),
                    };
                    self.arena.set_composite(base, Some(copy));
                    let order = site.place(&of_composite_order);
                    let Node::Field(f) = self.arena.node_mut(base) else {
                        unreachable!()
                    };
                    f.composite_order = order.clone();
                    if array {
                        f.map_reset = order;
                    }
                    if let Some(map) = self.arena.map(base) {
                        self.arena.nest_map_declaration_order(map, &site.order);
                    }
                    if before != self.structure_counts(base)
                        && let Some(parent) = self.arena.parent_map(base)
                    {
                        self.arena.mark_structure_changed(parent);
                    }
                }
                _ => {}
            }
        }
        // Preserve the winning assignment as the last primary reference so
        // diagnostics and graph edits address the same source that supplied it.
        let Node::Field(of) = self.arena.node(overlay) else {
            unreachable!()
        };
        let refs = refs_within(of.references.as_ref(), &site.order);
        let earlier = of_primary.is_some() && !apply_primary;
        self.merge_field_references(base, refs, earlier, site)
    }
    fn structure_counts(&self, node: NodeId) -> (usize, usize) {
        self.arena.map(node).map_or((0, 0), |m| {
            (
                self.arena.field_count_recursive(m),
                self.arena.edge_count_recursive(m),
            )
        })
    }
    /// Go insertEarlierRefs, or a plain append for a winning overlay.
    fn merge_field_references(
        &mut self,
        base: NodeId,
        refs: Vec<ast::Shared<d2_rs_core::ir::FieldReference>>,
        earlier: bool,
        site: &SpreadSite,
    ) -> bool {
        let Node::Field(f) = self.arena.node(base) else {
            unreachable!()
        };
        let current = f.references.as_deref().unwrap_or_default();
        let at = if earlier {
            let mut at = current.len();
            while at > 0 && site.before(&current[at - 1].read().order) {
                at -= 1;
            }
            let moved = (current.len() - at) as u64;
            if !self.reserve_variable(Some(&site.source), moved) {
                return true;
            }
            at
        } else {
            current.len()
        };
        if refs.is_empty() {
            return true;
        }
        let Node::Field(f) = self.arena.node_mut(base) else {
            unreachable!()
        };
        let current = f.references.get_or_insert_default();
        current.splice(at..at, refs);
        true
    }
    /// Go overlayEdge with a compiler-backed site.
    fn spread_overlay_edge(&mut self, base: NodeId, overlay: NodeId, site: &SpreadSite) -> bool {
        let Node::Edge(oe) = self.arena.node(overlay) else {
            unreachable!()
        };
        let (of_primary, overlay_map) = (oe.primary, oe.map);
        let apply_primary = of_primary.is_some()
            && self
                .primary_order(base)
                .is_none_or(|order| site.allows(&order));
        if apply_primary {
            let copy = self.arena.copy(of_primary.unwrap(), Some(base));
            let Node::Scalar(s) = self.arena.node_mut(copy) else {
                unreachable!()
            };
            s.order = site.place(&s.order);
            let Node::Edge(e) = self.arena.node_mut(base) else {
                unreachable!()
            };
            e.primary = Some(copy);
        }
        if let Some(overlay_map) = overlay_map {
            if let Some(base_map) = self.arena.map(base) {
                let at = self.insertion_index(base_map, site);
                if !self.spread_merge_map(base_map, overlay_map, site, at) {
                    return false;
                }
            } else {
                let before = self.structure_counts(base);
                let copy = self.arena.copy(overlay_map, Some(base));
                self.arena.nest_map_declaration_order(copy, &site.order);
                let Node::Edge(e) = self.arena.node_mut(base) else {
                    unreachable!()
                };
                e.map = Some(copy);
                if before != self.structure_counts(base)
                    && let Some(parent) = self.arena.parent_map(base)
                {
                    self.arena.mark_structure_changed(parent);
                }
            }
        }
        let Node::Edge(oe) = self.arena.node(overlay) else {
            unreachable!()
        };
        let refs = refs_within(oe.references.as_ref(), &site.order);
        let Node::Edge(e) = self.arena.node(base) else {
            unreachable!()
        };
        let current = e.references.as_deref().unwrap_or_default();
        let mut at = current.len();
        if of_primary.is_some() && !apply_primary {
            while at > 0 && site.before(&current[at - 1].read().order) {
                at -= 1;
            }
            if !self.reserve_variable(Some(&site.source), (current.len() - at) as u64) {
                return true;
            }
        }
        if !refs.is_empty() {
            let Node::Edge(e) = self.arena.node_mut(base) else {
                unreachable!()
            };
            e.references.get_or_insert_default().splice(at..at, refs);
        }
        true
    }
}
