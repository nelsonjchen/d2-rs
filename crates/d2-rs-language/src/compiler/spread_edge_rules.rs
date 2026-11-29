// SPDX-License-Identifier: MPL-2.0
//! Spread replay of edge-property globs from pinned d2ir/spread_edge_rules.go.
use super::Compiler;
use d2_rs_core::{
    ast,
    ir::{GlobId, NodeId, replays_edge_properties},
};
use std::cmp::Ordering;

impl Compiler {
    fn rule_key(&self, glob: GlobId) -> ast::Shared<ast::Key> {
        let context = self
            .arena
            .glob(glob)
            .context
            .as_ref()
            .expect("nil glob context");
        context.read().key.clone().expect("nil glob key")
    }
    /// Go Map.shouldReplayEdgeProperties. A copied board must bind any
    /// captured glob to its own scope, even when the spread that wakes it only
    /// adds ordinary fields.
    pub(super) fn should_replay_edge_properties(
        &self,
        map: NodeId,
        incoming: Option<NodeId>,
    ) -> bool {
        if self.map_globs(map).next().is_some()
            || incoming.is_some_and(|m| self.arena.may_have_edges(m))
        {
            return true;
        }
        let Some(rules) = incoming.and_then(|m| self.arena.edge_property_rules(m)) else {
            return false;
        };
        // A rule-only template can style an already present edge. A relative
        // endpoint can reach outside its destination even when that map is empty.
        self.arena.may_have_edges(map) || rules.reaches_parent
    }
    /// Go compiler.edgePropertyGlobsForSpread: each scope's edge-property
    /// rules replay as copies bound to that scope, so their matches belong to
    /// it. Empty when the glob budget is exhausted.
    pub(super) fn edge_property_globs_for_spread(
        &mut self,
        map: NodeId,
        source: &ast::Child,
    ) -> Vec<GlobId> {
        let mut globs = Vec::new();
        let mut crossed_board = false;
        let mut skipped_empty_scope = false;
        let mut scope = Some(map);
        while let Some(current) = scope {
            if !self.reserve_glob_work(Some(source), 1) {
                return Vec::new();
            }
            let mut rules = self.arena.edge_property_rules(current);
            // Empty rule-bearing spreads can repeat in the same empty map. A
            // selector can only match here if it addresses a parent with `_`.
            if rules.as_ref().is_some_and(|r| !r.reaches_parent)
                && !self.arena.may_have_edges(current)
            {
                rules = None;
                skipped_empty_scope = true;
            }
            let rule_globs: Vec<_> = rules
                .iter()
                .flat_map(|r| r.iter().map(|r| r.glob))
                .collect();
            for glob in rule_globs {
                let key = self.rule_key(glob);
                if !self.reserve_glob_work(Some(&ast::Child::Key(key.clone())), 1) {
                    return Vec::new();
                }
                if crossed_board && !key.read().has_triple_glob() {
                    continue;
                }
                let Some(copy) = self.spread_rule_context(current, glob) else {
                    return Vec::new();
                };
                globs.push(copy);
            }
            if !self.arena.board_kind(current).is_empty() {
                crossed_board = true;
            }
            scope = self.arena.parent_map(current);
        }
        let own: Vec<_> = self.map_globs(map).collect();
        if globs.is_empty() && !skipped_empty_scope {
            return own;
        }
        if !self.reserve_glob_work(Some(source), own.len() as u64) {
            return Vec::new();
        }
        for glob in own {
            if !replays_edge_properties(&self.rule_key(glob).read()) {
                globs.push(glob);
            }
        }
        let order = |g: GlobId| {
            self.arena
                .glob(g)
                .context
                .as_ref()
                .unwrap()
                .read()
                .order
                .clone()
        };
        let orders: Vec<_> = globs.iter().map(|&g| order(g)).collect();
        let mut indexed: Vec<_> = (0..globs.len()).collect();
        // Go xsort.StableFunc by refctx.order.before.
        indexed.sort_by(|&a, &b| {
            if orders[a].before(&orders[b]) {
                Ordering::Less
            } else if orders[b].before(&orders[a]) {
                Ordering::Greater
            } else {
                Ordering::Equal
            }
        });
        indexed.into_iter().map(|i| globs[i]).collect()
    }
    /// Go compiler.spreadRuleContext: one copy per (scope, rule), with its
    /// own reference context and applied sets.
    fn spread_rule_context(&mut self, scope: NodeId, glob: GlobId) -> Option<GlobId> {
        if let Some(&copy) = self.spread_rule_copies.get(&(scope, glob)) {
            return Some(copy);
        }
        let source = self.arena.glob(glob);
        let applied = source.applied_edges.as_ref().map_or(0, |s| s.read().len())
            + source.applied_fields.as_ref().map_or(0, |s| s.read().len());
        let key = ast::Child::Key(self.rule_key(glob));
        if !self.reserve_glob_work(Some(&key), 1 + applied as u64) {
            return None;
        }
        let mut copy = self.arena.glob(glob).clone();
        let mut context = copy.context.as_ref().unwrap().read().clone();
        context.scope_map = Some(scope);
        copy.context = Some(ast::Shared::new(context));
        let copy = self.arena.insert_glob(copy);
        self.arena.copy_glob_applied(copy, glob);
        self.spread_rule_copies.insert((scope, glob), copy);
        Some(copy)
    }
}
