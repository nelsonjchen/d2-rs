// SPDX-License-Identifier: MPL-2.0
//! Literal nulls in map variables become deletions where the map is spread,
//! from pinned d2ir/spread_null.go.
use super::{Compiler, substitution_maps::SpreadSite};
use d2_rs_core::{
    ast,
    ir::{FieldOrder, Node, NodeId, SpreadMember, SpreadTarget, go_lowercase},
};
use std::rc::Rc;

/// Go spreadNull.
pub(super) struct SpreadNull {
    field: NodeId,
    order: FieldOrder,
    source: ast::Child,
}

impl Compiler {
    /// Go collectSpreadNulls. Removal waits until the walk is done: a deletion
    /// can precede its own spread placeholder in the field slice, and another
    /// spread can recreate the field.
    pub(super) fn collect_spread_nulls(&mut self, dst: NodeId, src: NodeId, site: &SpreadSite) {
        let (fields, edges) = match self.arena.node(src) {
            Node::Map(m) => (
                m.fields.clone().unwrap_or_default(),
                m.edges.clone().unwrap_or_default(),
            ),
            _ => unreachable!(),
        };
        for from in fields {
            let Node::Field(f) = self.arena.node(from) else {
                unreachable!()
            };
            let name = f.name.clone();
            let template_null = f.template_null.clone();
            if name.unbox().is_none()
                || (name.unquoted_string.is_some() && go_lowercase(&name.scalar_bytes()) == b"vars")
            {
                continue;
            }
            let Some(to) = self.arena.get_field_indexed(dst, &[name]) else {
                continue;
            };
            if let Some(order) = template_null {
                self.spread_nulls.push(SpreadNull {
                    field: to,
                    order: site.place(&order),
                    source: site.source.clone(),
                });
            }
            if let (Some(from_map), Some(to_map)) = (self.arena.map(from), self.arena.map(to)) {
                self.collect_spread_nulls(to_map, from_map, site);
            }
        }
        for from in edges {
            let Node::Edge(e) = self.arena.node(from) else {
                unreachable!()
            };
            let (Some(from_map), Some(id)) = (e.map, e.id.clone()) else {
                continue;
            };
            let first = self
                .arena
                .get_edges_indexed(dst, &id.read())
                .and_then(|edges| edges.first().copied());
            if let Some(to_map) = first.and_then(|e| self.arena.map(e)) {
                self.collect_spread_nulls(to_map, from_map, site);
            }
        }
    }

    /// Go finishSpreadNulls.
    pub(super) fn finish_spread_nulls(&mut self) {
        if self.spread_nulls.is_empty() || self.stopped() {
            return;
        }
        let nulls = std::mem::take(&mut self.spread_nulls);
        let mut reorder = Vec::new();
        for deletion in nulls {
            let field = deletion.field;
            let order = &deletion.order;
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            if f.template_null.as_ref().is_none_or(|t| order.before(t)) {
                continue;
            }
            let name = f.name.clone();
            let map = self.arena.parent_map(field).unwrap();
            let Node::Field(f) = self.arena.node_mut(field) else {
                unreachable!()
            };
            f.template_null = None;
            // Imports may still contain an earlier spread supplied by the caller.
            let path = Rc::new(SpreadMember {
                member: SpreadTarget::Field(name),
                child: None,
            });
            self.record_spread_deletion_before(map, path, &deletion.source, Some(order));
            if !self.reserve_variable_copy(&deletion.source, field) {
                return;
            }
            if let Some(m) = self.arena.map(field)
                && self.arena.parent(m) != Some(field)
            {
                let copy = self.arena.copy_alias_map(field, field);
                self.arena.set_composite(field, Some(copy));
            }
            // A later reference can recreate an endpoint. Its earlier incident
            // edges still belonged to the deleted occurrence.
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let refs = f.references.clone().unwrap_or_default();
            self.arena
                .delete_edges_for_references(map, &refs, Some(order));
            if self.arena.retain_after(field, order) {
                if !reorder.contains(&map) {
                    reorder.push(map);
                }
            } else {
                self.arena.delete_field_node(map, field);
            }
        }
        for map in reorder {
            self.arena.sort_fields_by_declaration(map);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Compiler, compile::compile_ir};
    use d2_rs_core::{
        ast::Shared,
        ir::{Node, NodeId},
    };

    fn compile(source: &str) -> (Compiler, NodeId) {
        let parsed = crate::parse("main.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{source}");
        compile_ir(Shared::new(parsed.map)).unwrap_or_else(|e| panic!("{source}: {e}"))
    }
    fn errors(c: &Compiler) -> Vec<String> {
        c.errors.iter().map(ToString::to_string).collect()
    }
    fn edge_count(c: &Compiler, map: NodeId) -> usize {
        let Node::Map(m) = c.arena.node(map) else {
            unreachable!()
        };
        m.edges.as_ref().map_or(0, Vec::len)
    }

    #[test]
    fn template_null_deletes_where_the_map_is_spread() {
        // v0.10.0 spread_null.go: the null in a map variable is kept in vars
        // and becomes a deletion at the use site, unless a later key wins.
        let vars = "vars: {t: {node.style.fill: null}}\n";
        let (c, root) = compile(&format!(
            "{vars}node.style.fill: red; node.style.stroke: green; ...${{t}}"
        ));
        assert!(errors(&c).is_empty(), "{:?}", errors(&c));
        assert!(
            c.arena
                .get_field_unquoted(root, &["node", "style", "fill"])
                .is_none()
        );
        assert!(
            c.arena
                .get_field_unquoted(root, &["node", "style", "stroke"])
                .is_some()
        );
        let (c, root) = compile(&format!(
            "{vars}node.style.fill: red; ...${{t}}; node.style.fill: blue"
        ));
        assert!(errors(&c).is_empty(), "{:?}", errors(&c));
        assert!(
            c.arena
                .get_field_unquoted(root, &["node", "style", "fill"])
                .is_some()
        );
        // Deleting a spread endpoint removes its earlier incident edges.
        let (c, root) = compile("vars: {t: {node: null}}\nnode -> other; ...${t}");
        assert!(errors(&c).is_empty(), "{:?}", errors(&c));
        assert!(c.arena.get_field_unquoted(root, &["node"]).is_none());
        assert_eq!(edge_count(&c, root), 0);
    }

    #[test]
    fn deferred_array_replaces_an_earlier_map() {
        // v0.10.0 spread_reset.go: indexing the spread array reports the same
        // error as the inline form, unless a later map reopens it first.
        let prefix = "vars: {defaults: {node: [a; b]}; reopened: {node: {first}}}\n";
        for (body, fails) in [
            ("...${defaults}\nnode.child: invalid", true),
            (
                "node.old\n...${defaults}\n...${reopened}; node.child: valid",
                false,
            ),
        ] {
            let (c, _) = compile(&format!("{prefix}{body}"));
            let failed = errors(&c)
                .iter()
                .any(|e| e.contains("cannot index into array"));
            assert_eq!(failed, fails, "{body}: {:?}", errors(&c));
        }
    }

    #[test]
    fn deletions_after_a_spread_apply_to_its_edges() {
        // v0.10.0 recordSpreadDeletion: a null after an unresolved spread is
        // applied when the spread expands, including incident edges.
        let vars = "vars: {t: {a -> b; a: {style.fill: red}}}\n";
        for body in ["...${t}; a: null", "...${t}; (a -> b)[0]: null"] {
            let (c, root) = compile(&format!("{vars}{body}"));
            assert!(errors(&c).is_empty(), "{body}: {:?}", errors(&c));
            assert_eq!(edge_count(&c, root), 0, "{body}");
        }
    }

    #[test]
    fn edge_property_rules_replay_on_spread_edges() {
        // v0.10.0 spread_edge_rules.go: an existing-edge selector declared
        // after a spread styles the spread's edges.
        let (c, root) = compile("vars: {x: {a -> b}}; ...${x}; (* -> *)[*].style.fill: red");
        assert!(errors(&c).is_empty(), "{:?}", errors(&c));
        let Node::Map(m) = c.arena.node(root) else {
            unreachable!()
        };
        let edge = m.edges.as_ref().unwrap()[0];
        let map = c.arena.map(edge).expect("edge map");
        assert!(
            c.arena
                .get_field_unquoted(map, &["style", "fill"])
                .is_some()
        );
    }
}
