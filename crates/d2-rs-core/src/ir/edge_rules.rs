// SPDX-License-Identifier: MPL-2.0
//! Edge-property rules carried by maps through spreads, from pinned
//! d2ir/spread_edge_rules.go.
use super::{Arena, FieldOrder, GlobId, Node, NodeId};
use crate::ast::{self, Shared, SharedSlice};
use std::rc::Rc;

/// Go spreadEdgeRule. Board copies share history: `Map` clones share the
/// immutable tail, and reopening a scope prepends one entry.
#[derive(Debug)]
pub struct SpreadEdgeRule {
    pub glob: GlobId,
    pub next: Option<Rc<SpreadEdgeRule>>,
    /// Includes preceding rules in this list.
    pub reaches_parent: bool,
}

impl SpreadEdgeRule {
    pub fn iter(self: &Rc<Self>) -> impl Iterator<Item = &SpreadEdgeRule> {
        std::iter::successors(Some(&**self), |r| r.next.as_deref())
    }
}

/// Go replaysEdgeProperties.
pub fn replays_edge_properties(k: &ast::Key) -> bool {
    if k.edge_key.is_some() && (k.primary.null.is_some() || k.value.null.is_some()) {
        return true;
    }
    // Existing-edge [*] selectors accept initially empty matches. Numeric
    // setters keep their normal validation that an indexed edge already exists.
    k.edge_index.as_ref().is_some_and(|i| i.read().glob)
        && (k.edge_key.is_some() || (k.primary.unbox().is_none() && k.value.map.is_some()))
}

/// Go edgeRuleReachesParent.
pub fn edge_rule_reaches_parent(k: &ast::Key) -> bool {
    let parent = |path: &Option<Shared<ast::KeyPath>>| {
        path.as_ref().is_some_and(|p| {
            let p = p.read();
            p.path
                .iter()
                .flat_map(SharedSlice::iter)
                .next()
                .and_then(|s| s.read().clone())
                .is_some_and(|s| {
                    let s = s.read();
                    s.unquoted_string.is_some() && s.with_scalar_bytes(|b| b == b"_")
                })
        })
    };
    if parent(&k.key) {
        return true;
    }
    k.edges.iter().flat_map(SharedSlice::iter).any(|slot| {
        slot.read().as_ref().is_some_and(|e| {
            let e = e.read();
            parent(&e.src) || parent(&e.dst)
        })
    })
}

impl Arena {
    pub fn edge_property_rules(&self, map: NodeId) -> Option<Rc<SpreadEdgeRule>> {
        match self.node(map) {
            Node::Map(m) => m.edge_property_rules.clone(),
            _ => None,
        }
    }
    fn set_edge_property_rules(&mut self, map: NodeId, rules: Option<Rc<SpreadEdgeRule>>) {
        let Node::Map(m) = self.node_mut(map) else {
            panic!("expected IR map")
        };
        m.edge_property_rules = rules;
    }
    /// Go edgeRuleWithin: a copy of the rule whose occurrence is nested in
    /// the site. The applied sets stay shared, as in Go's struct copy.
    pub fn edge_rule_within(&mut self, rule: GlobId, site: &FieldOrder) -> GlobId {
        let mut glob = self.glob(rule).clone();
        let context = glob.context.as_ref().expect("nil rule context");
        let mut context = context.read().clone();
        context.order = context.order.within(site);
        glob.context = Some(Shared::new(context));
        self.insert_glob(glob)
    }
    /// Go Map.addEdgeRule.
    pub fn add_edge_rule(&mut self, map: NodeId, glob: GlobId) {
        let next = self.edge_property_rules(map);
        let reaches = next.as_ref().is_some_and(|n| n.reaches_parent) || {
            let context = self.glob(glob).context.as_ref().expect("nil rule context");
            let key = context.read().key.clone().expect("nil rule key");
            edge_rule_reaches_parent(&key.read())
        };
        self.set_edge_property_rules(
            map,
            Some(Rc::new(SpreadEdgeRule {
                glob,
                next,
                reaches_parent: reaches,
            })),
        );
    }
    /// Go Map.mergeEdgeRules. Without a site, rules already in the list (by
    /// identity) are skipped, as Go's index does.
    pub fn merge_edge_rules(
        &mut self,
        map: NodeId,
        rules: &Rc<SpreadEdgeRule>,
        site: Option<&FieldOrder>,
    ) {
        if let Some(site) = site {
            let globs: Vec<_> = rules.iter().map(|r| r.glob).collect();
            for glob in globs {
                let copy = self.edge_rule_within(glob, site);
                self.add_edge_rule(map, copy);
            }
            return;
        }
        let Some(existing) = self.edge_property_rules(map) else {
            self.set_edge_property_rules(map, Some(rules.clone()));
            return;
        };
        if Rc::ptr_eq(&existing, rules) {
            return;
        }
        let mut present: std::collections::HashSet<GlobId> =
            existing.iter().map(|r| r.glob).collect();
        let globs: Vec<_> = rules.iter().map(|r| r.glob).collect();
        for glob in globs {
            if present.insert(glob) {
                self.add_edge_rule(map, glob);
            }
        }
    }
    /// Go spreadEdgeRule.clone with edgeRuleWithin, for nestDeclarationOrder.
    pub(super) fn nest_edge_rules(&mut self, map: NodeId, site: &FieldOrder) {
        let Some(rules) = self.edge_property_rules(map) else {
            return;
        };
        let entries: Vec<_> = rules.iter().map(|r| (r.glob, r.reaches_parent)).collect();
        // Copy head first, as Go's clone does, then link from the tail.
        let copies: Vec<_> = entries
            .into_iter()
            .map(|(glob, reaches)| (self.edge_rule_within(glob, site), reaches))
            .collect();
        let mut head = None;
        for (glob, reaches_parent) in copies.into_iter().rev() {
            head = Some(Rc::new(SpreadEdgeRule {
                glob,
                next: head,
                reaches_parent,
            }));
        }
        self.set_edge_property_rules(map, head);
    }
}
