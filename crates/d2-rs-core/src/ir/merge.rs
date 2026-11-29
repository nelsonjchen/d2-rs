// SPDX-License-Identifier: MPL-2.0
//! IR overlays and substitution expansion from pinned d2ir/merge.go. These are
//! the compiler-less paths (spreadSite.compiler == nil): `allows` always holds,
//! while `before` and the insertion index still place a spread's fields.
use super::{Arena, FieldOrder, Node, NodeId, refs_within};
use std::collections::HashSet;
impl Arena {
    fn structure_counts(&self, map: Option<NodeId>) -> (usize, usize) {
        map.map_or((0, 0), |m| {
            (self.field_count_recursive(m), self.edge_count_recursive(m))
        })
    }
    fn mark_structure_count_delta(
        &mut self,
        parent: Option<NodeId>,
        before: (usize, usize),
        after: Option<NodeId>,
    ) {
        if before != self.structure_counts(after)
            && let Some(parent) = parent
        {
            self.mark_structure_changed(parent);
        }
    }
    pub fn overlay_map(&mut self, base: NodeId, overlay: NodeId, indexed: bool) {
        self.merge_map(base, overlay, indexed, None, 0);
    }
    /// Go spreadSite.insertionIndex: the first field declared after the site.
    pub fn spread_insertion_index(&self, map: NodeId, site: Option<&FieldOrder>) -> usize {
        let Some(site) = site else {
            return 0;
        };
        self.map_fields(map)
            .iter()
            .position(|&f| {
                let Node::Field(f) = self.node(f) else {
                    unreachable!()
                };
                site.before(&f.declaration)
            })
            .unwrap_or(self.map_fields(map).len())
    }
    /// Go ExpandSubstitution: merge at the placeholder's declaration. The
    /// placeholder itself is retained.
    pub fn expand_substitution(
        &mut self,
        map: NodeId,
        resolved: NodeId,
        placeholder: NodeId,
        indexed: bool,
    ) {
        let at = self
            .map_fields(map)
            .iter()
            .position(|&f| f == placeholder)
            .unwrap_or(self.map_fields(map).len());
        let Node::Field(f) = self.node(placeholder) else {
            panic!("expected substitution placeholder")
        };
        let site = f.declaration.clone();
        self.merge_map(map, resolved, indexed, Some(&site), at);
    }
    /// Go mergeMap without a compiler.
    fn merge_map(
        &mut self,
        map: NodeId,
        overlay: NodeId,
        indexed: bool,
        site: Option<&FieldOrder>,
        at: usize,
    ) {
        if let Some(rules) = self.edge_property_rules(overlay) {
            self.merge_edge_rules(map, &rules, site);
        }
        let Node::Map(m) = self.node(overlay) else {
            panic!("expected overlay map")
        };
        let fields = m.fields.clone().unwrap_or_default();
        let edges = m.edges.clone().unwrap_or_default();
        let mut spread = HashSet::new();
        let mut insert = Vec::new();
        for field in fields {
            let Node::Field(f) = self.node(field) else {
                panic!("expected overlay field")
            };
            let name = f.name.clone();
            // An unresolved spread placeholder always has its own slot.
            let target = match () {
                _ if name.unbox().is_none() => None,
                _ if indexed => self.get_field_indexed(map, &[name]),
                _ => self.get_field(map, &[name]),
            };
            let target = match target {
                Some(target) => {
                    self.overlay_field_at(target, field, indexed, site);
                    target
                }
                None => {
                    let copy = self.copy(field, Some(map));
                    if let Some(site) = site {
                        self.nest_field_declaration_order(copy, site);
                    }
                    self.append_field(map, copy);
                    copy
                }
            };
            if site.is_some() && spread.insert(target) {
                insert.push(target);
            }
        }
        if site.is_some() {
            let fields = self.map_fields(map);
            for f in &fields[..at.min(fields.len())] {
                spread.remove(f);
            }
            if !spread.is_empty() {
                insert.retain(|f| spread.contains(f));
                let Node::Map(m) = self.node_mut(map) else {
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
        }
        for edge in edges {
            let Node::Edge(e) = self.node(edge) else {
                panic!("expected overlay edge")
            };
            let id = e.id.clone().expect("nil overlay edge identifier");
            let id = id.read();
            let targets = if indexed {
                self.get_edges_indexed(map, &id)
            } else {
                self.get_edges(map, &id)
            };
            if let Some(target) = targets.and_then(|v| v.first().copied()) {
                self.overlay_edge_at(target, edge, indexed, site);
            } else {
                let copy = self.copy(edge, Some(map));
                if let Some(site) = site {
                    self.nest_edge_declaration_order(copy, site);
                }
                self.append_edge(map, copy);
            }
        }
    }
    /// Upstream retains this field-level operation as a deprecated public API.
    pub fn overlay_field(&mut self, base: NodeId, overlay: NodeId, indexed: bool) {
        self.overlay_field_at(base, overlay, indexed, None);
    }
    fn place(site: Option<&FieldOrder>, order: &FieldOrder) -> FieldOrder {
        site.map_or_else(|| order.clone(), |site| order.within(site))
    }
    /// Go overlayFieldAt without a compiler.
    fn overlay_field_at(
        &mut self,
        base: NodeId,
        overlay: NodeId,
        indexed: bool,
        site: Option<&FieldOrder>,
    ) {
        let Node::Field(of) = self.node(overlay) else {
            panic!("expected overlay field")
        };
        let (of_null, of_declaration, of_primary, of_composite, of_composite_order) = (
            of.template_null.clone(),
            of.declaration.clone(),
            of.primary,
            of.composite,
            of.composite_order.clone(),
        );
        if let Some(order) = of_null {
            let order = Self::place(site, &order);
            let Node::Field(bf) = self.node_mut(base) else {
                panic!("expected base field")
            };
            if bf.template_null.as_ref().is_none_or(|t| t.before(&order)) {
                bf.template_null = Some(order);
            }
        }
        // Composite substitutions share their variable's map until an overlay
        // edits it. Detach this occurrence and anchor its children at the use.
        if site.is_some()
            && self.map(overlay).is_some()
            && let Some(map) = self.map(base)
            && self.parent(map) != Some(base)
        {
            let copy = self.copy_alias_map(base, base);
            self.set_composite(base, Some(copy));
        }
        if let Some(site) = site {
            let Node::Field(bf) = self.node_mut(base) else {
                unreachable!()
            };
            if site.before(&bf.declaration) {
                bf.declaration = of_declaration.within(site);
            }
        }
        if let Some(primary) = of_primary {
            let copy = self.copy(primary, Some(base));
            if let Node::Scalar(s) = self.node_mut(copy) {
                s.order = Self::place(site, &s.order);
            }
            let Node::Field(f) = self.node_mut(base) else {
                panic!("expected base field")
            };
            f.primary = Some(copy);
        }
        if let Some(composite) = of_composite {
            let array = matches!(self.node(composite), Node::Array(_));
            match (self.map(base), self.map(overlay)) {
                (Some(base_map), Some(overlay_map)) => {
                    let at = self.spread_insertion_index(base_map, site);
                    self.merge_map(base_map, overlay_map, indexed, site, at);
                    let Node::Field(f) = self.node_mut(base) else {
                        unreachable!()
                    };
                    f.composite_order = Self::place(site, &of_composite_order);
                }
                (_, overlay_map) => {
                    let before = self.structure_counts(self.map(base));
                    let copy = match overlay_map {
                        Some(m) if self.parent(m) != Some(overlay) => {
                            self.copy_alias_map(overlay, base)
                        }
                        _ => self.copy(composite, Some(base)),
                    };
                    self.set_composite(base, Some(copy));
                    let order = Self::place(site, &of_composite_order);
                    let Node::Field(f) = self.node_mut(base) else {
                        unreachable!()
                    };
                    f.composite_order = order.clone();
                    if array {
                        f.map_reset = order;
                    }
                    if let Some(site) = site
                        && let Some(map) = self.map(base)
                    {
                        self.nest_map_declaration_order(map, site);
                    }
                    self.mark_structure_count_delta(self.parent_map(base), before, self.map(base));
                }
            }
        }
        let Node::Field(f) = self.node(overlay) else {
            unreachable!()
        };
        let refs = match site {
            Some(site) => refs_within(f.references.as_ref(), site),
            None => f.references.clone().unwrap_or_default(),
        };
        if !refs.is_empty() {
            let Node::Field(f) = self.node_mut(base) else {
                panic!("expected base field")
            };
            f.references.get_or_insert_default().extend(refs);
        }
    }
    /// Upstream retains this edge-level operation as a deprecated public API.
    pub fn overlay_edge(&mut self, base: NodeId, overlay: NodeId, indexed: bool) {
        self.overlay_edge_at(base, overlay, indexed, None);
    }
    /// Go overlayEdge without a compiler.
    fn overlay_edge_at(
        &mut self,
        base: NodeId,
        overlay: NodeId,
        indexed: bool,
        site: Option<&FieldOrder>,
    ) {
        let Node::Edge(e) = self.node(overlay) else {
            panic!("expected overlay edge")
        };
        let (primary, map) = (e.primary, e.map);
        if let Some(primary) = primary {
            let copy = self.copy(primary, Some(base));
            if let Node::Scalar(s) = self.node_mut(copy) {
                s.order = Self::place(site, &s.order);
            }
            let Node::Edge(e) = self.node_mut(base) else {
                panic!("expected base edge")
            };
            e.primary = Some(copy);
        }
        if let Some(overlay_map) = map {
            if let Some(base_map) = self.map(base) {
                let at = self.spread_insertion_index(base_map, site);
                self.merge_map(base_map, overlay_map, indexed, site, at);
            } else {
                let before = self.structure_counts(self.map(base));
                let copy = self.copy(overlay_map, Some(base));
                if let Some(site) = site {
                    self.nest_map_declaration_order(copy, site);
                }
                let Node::Edge(e) = self.node_mut(base) else {
                    panic!("expected base edge")
                };
                e.map = Some(copy);
                self.mark_structure_count_delta(self.parent_map(base), before, self.map(base));
            }
        }
        let Node::Edge(e) = self.node(overlay) else {
            unreachable!()
        };
        let refs = match site {
            Some(site) => refs_within(e.references.as_ref(), site),
            None => e.references.clone().unwrap_or_default(),
        };
        if !refs.is_empty() {
            let Node::Edge(e) = self.node_mut(base) else {
                panic!("expected base edge")
            };
            e.references.get_or_insert_default().extend(refs);
        }
    }
}
