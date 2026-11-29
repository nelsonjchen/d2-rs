// SPDX-License-Identifier: MPL-2.0
//! Deferred array assignments that replace an earlier map, from pinned
//! d2ir/spread_reset.go.
use super::{Compiler, substitution_maps::SpreadSite};
use d2_rs_core::{
    ast::{Shared, SharedSlice},
    ir::{FieldOrder, FieldReference, Node, NodeId},
};
use std::{cell::RefCell, rc::Rc};

/// Go arrayAccessCheck: an unresolved later spread can reopen the map before
/// an indexed access.
pub(super) struct ArrayAccessCheck {
    array: FieldOrder,
    access: FieldOrder,
    pub(super) reference: Shared<FieldReference>,
    pub(super) reopened: bool,
}
pub(super) type ArrayAccess = Rc<RefCell<ArrayAccessCheck>>;

impl Compiler {
    /// Go compiler.noteMapOpening.
    pub(super) fn note_map_opening(&mut self, field: NodeId, order: &FieldOrder) {
        for check in self.field_array_access.get(&field).into_iter().flatten() {
            let mut check = check.borrow_mut();
            if check.array.before(order) && order.before(&check.access) {
                check.reopened = true;
            }
        }
    }
    /// Go spreadSite.applyArrayReset: an array replaces the whole previous
    /// map. When a deferred assignment introduces that array, later dotted
    /// keys see the same type error they would see inline, and a subsequent
    /// map literal reopens it with fresh children. True keeps the map.
    pub(super) fn apply_array_reset(&mut self, field: NodeId, site: &SpreadSite) -> bool {
        if self.arena.map(field).is_none() {
            return false;
        }
        let Node::Field(f) = self.arena.node(field) else {
            unreachable!()
        };
        let mut reopen: Option<(Shared<FieldReference>, FieldOrder)> = None;
        let mut index: Option<(Shared<FieldReference>, FieldOrder)> = None;
        for reference in f.references.iter().flatten() {
            let r = reference.read();
            let Some(path) = r.key_path.as_ref() else {
                continue;
            };
            if !site.before(&r.order) {
                continue;
            }
            let earlier = |slot: &Option<(Shared<FieldReference>, FieldOrder)>| {
                slot.as_ref().is_none_or(|(_, o)| r.order.before(o))
            };
            let map_value = r.context.as_ref().is_some_and(|c| {
                c.read()
                    .key
                    .as_ref()
                    .is_some_and(|k| k.read().value.map.is_some())
            });
            if r.primary() && map_value {
                if earlier(&reopen) {
                    reopen = Some((reference.clone(), r.order.clone()));
                }
            } else if r.key_path_index() + 1 < path.read().path.as_ref().map_or(0, SharedSlice::len)
                && earlier(&index)
            {
                index = Some((reference.clone(), r.order.clone()));
            }
        }
        if let Some((reference, access)) = &index
            && reopen.as_ref().is_none_or(|(_, o)| access.before(o))
        {
            let check = Rc::new(RefCell::new(ArrayAccessCheck {
                array: site.order().clone(),
                access: access.clone(),
                reference: reference.clone(),
                reopened: false,
            }));
            self.field_array_access
                .entry(field)
                .or_default()
                .push(check.clone());
            self.array_access.push(check);
        }
        if reopen.is_none() && index.is_none() {
            return false;
        }
        let map = self.arena.map(field).unwrap();
        if self.arena.parent(map) != Some(field) {
            if !self.reserve_variable_copy(&site.source, map) {
                return false;
            }
            let copy = self.arena.copy_alias_map(field, field);
            self.arena.set_composite(field, Some(copy));
        }
        let map = self.arena.map(field).unwrap();
        self.arena.discard_before(map, site.order());
        let Node::Field(f) = self.arena.node_mut(field) else {
            unreachable!()
        };
        f.map_reset = site.order().clone();
        true
    }
}
