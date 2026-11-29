// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Go []*OVGEdge headers: copies retain backing, not a frozen list of slots.
use super::ovg_objects::ObjectRoot;
use crate::internal::go_cell::GoCell;
use std::sync::{Arc, Weak};

/// A slot value and its backing-array form. Slots never retain an owner
/// root (a header supplies it on each read), so the stored form can omit
/// that handle.
pub(super) trait SlotValue: Clone {
    type Stored: Clone + std::fmt::Debug;
    fn retained(stored: &Self::Stored, owner: Option<Arc<ObjectRoot>>) -> Self;
    fn stored(&self) -> Self::Stored;
    /// `stored` for a value the caller gives up, without a handle copy.
    fn into_stored(self) -> Self::Stored {
        self.stored()
    }
}
impl SlotValue for usize {
    type Stored = usize;
    fn retained(stored: &usize, _owner: Option<Arc<ObjectRoot>>) -> Self {
        *stored
    }
    fn stored(&self) -> usize {
        *self
    }
}

const FIRST_EDGE_CAPACITY: usize = 4;
const EDGE_LISTS_PER_SLAB: usize = 256;
type InitialList<S> = GoCell<[Option<S>; FIRST_EDGE_CAPACITY]>;
type EdgeListSlab<S> = [InitialList<S>; EDGE_LISTS_PER_SLAB];
type GrownList<S> = GoCell<Box<[Option<S>]>>;

/// ovg.go newEdgeList. Each list has its own cell so borrowing a list
/// leaves every other list in the chunk available for independent access.
#[derive(Debug)]
pub(super) struct EdgeListSlabCursor<S> {
    slab: Option<Arc<EdgeListSlab<S>>>,
    next: u16,
}
impl<S> Default for EdgeListSlabCursor<S> {
    fn default() -> Self {
        Self {
            slab: None,
            next: 0,
        }
    }
}
impl<S> Clone for EdgeListSlabCursor<S> {
    fn clone(&self) -> Self {
        // A cloned build shares existing headers and carves fresh lists.
        Self::default()
    }
}
impl<S> EdgeListSlabCursor<S> {
    fn carve(&mut self) -> EdgeBacking<S> {
        if self.slab.is_none() || usize::from(self.next) == EDGE_LISTS_PER_SLAB {
            self.slab = Some(Arc::new(std::array::from_fn(|_| {
                GoCell::new(std::array::from_fn(|_| None))
            })));
            self.next = 0;
        }
        let slab = self.slab.clone().expect("current OVG edge-list chunk");
        let index = self.next;
        self.next += 1;
        EdgeBacking::Slab(slab, index)
    }
}

#[derive(Clone, Debug)]
enum EdgeBacking<S> {
    Slab(Arc<EdgeListSlab<S>>, u16),
    Grown(Arc<GrownList<S>>),
}

#[derive(Debug)]
pub(super) struct EdgeHeader<T: SlotValue = usize> {
    backing: Option<EdgeBacking<T::Stored>>,
    owner: Weak<ObjectRoot>,
    retained_owner: Option<Arc<ObjectRoot>>,
    // Header counts are OVG edge-slot counts; u32 keeps the header (and so
    // every OVG node object) a word smaller.
    len: u32,
    capacity: u32,
}
impl<T: SlotValue> Default for EdgeHeader<T> {
    fn default() -> Self {
        Self {
            backing: None,
            owner: Weak::new(),
            retained_owner: None,
            len: 0,
            capacity: 0,
        }
    }
}
impl<T: SlotValue> Clone for EdgeHeader<T> {
    fn clone(&self) -> Self {
        Self {
            backing: self.backing.clone(),
            owner: self.owner.clone(),
            retained_owner: self.retained_owner.clone().or_else(|| self.owner.upgrade()),
            len: self.len,
            capacity: self.capacity,
        }
    }
}
impl<T: SlotValue> EdgeHeader<T> {
    pub(super) fn owner_root(&self) -> Option<Arc<ObjectRoot>> {
        self.retained_owner.clone().or_else(|| self.owner.upgrade())
    }
    pub(super) fn set_owner(&mut self, owner: Weak<ObjectRoot>) {
        self.owner = owner;
        self.retained_owner = None;
    }

    pub(super) fn len(&self) -> usize {
        self.len as usize
    }
    pub(super) fn capacity(&self) -> usize {
        self.capacity as usize
    }
    pub(super) fn is_empty(&self) -> bool {
        self.len == 0
    }
    pub(super) fn is_nil(&self) -> bool {
        self.backing.is_none()
    }
    pub(super) fn get(&self, index: usize) -> Option<T> {
        assert!(index < self.len(), "OVG edge slice index out of range");
        self.with_slots(|slots| {
            slots[index].as_ref().map(|value| {
                T::retained(
                    value,
                    self.retained_owner.clone().or_else(|| self.owner.upgrade()),
                )
            })
        })
    }

    pub(super) fn push(&mut self, edge: T, cursor: &mut EdgeListSlabCursor<T::Stored>) {
        if self.len == self.capacity {
            if self.backing.is_none() {
                self.backing = Some(cursor.carve());
                self.capacity = FIRST_EDGE_CAPACITY as u32;
            } else {
                self.grow();
            }
        }
        self.write_slot(self.len(), Some(edge.into_stored()));
        self.len += 1;
    }

    fn grow(&mut self) {
        let len = self.len();
        let capacity = crate::internal::container_slices::go127_pointer_growth_capacity(
            self.capacity(),
            len + 1,
        )
        .expect("OVG edge pointer slice capacity");
        let mut slots = vec![None; capacity].into_boxed_slice();
        match self.backing.take().expect("full OVG edge list") {
            // Other headers can still refer to this list in the slab.
            EdgeBacking::Slab(slab, index) => {
                let old = slab[usize::from(index)]
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                slots[..len].clone_from_slice(&old[..len]);
            }
            EdgeBacking::Grown(backing) => match Arc::try_unwrap(backing) {
                // A unique backing can move its slots without copying handles.
                Ok(old) => {
                    let old = old
                        .into_inner()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    for (slot, value) in slots.iter_mut().zip(old.into_vec().into_iter().take(len))
                    {
                        *slot = value;
                    }
                }
                Err(old) => {
                    let old = old
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    slots[..len].clone_from_slice(&old[..len]);
                }
            },
        }
        self.backing = Some(EdgeBacking::Grown(Arc::new(GoCell::new(slots))));
        self.capacity = u32::try_from(capacity).expect("OVG edge pointer slice capacity");
    }

    fn write_slot(&self, index: usize, value: Option<T::Stored>) {
        match self.backing.as_ref().expect("allocated OVG edge list") {
            EdgeBacking::Slab(slab, offset) => {
                slab[usize::from(*offset)]
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)[index] = value;
            }
            EdgeBacking::Grown(backing) => {
                backing
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)[index] = value;
            }
        }
    }
    /// Borrow slots for a walk that neither mutates the backing nor invokes
    /// caller callbacks. The caller keeps the owning OVG node/root alive.
    pub(super) fn with_slots<R>(&self, read: impl FnOnce(&[Option<T::Stored>]) -> R) -> R {
        match &self.backing {
            Some(EdgeBacking::Slab(slab, index)) => {
                let slots = slab[usize::from(*index)]
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                read(&slots[..self.len()])
            }
            Some(EdgeBacking::Grown(backing)) => {
                let slots = backing
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                read(&slots[..self.len()])
            }
            None => read(&[]),
        }
    }

    pub(super) fn iter_slots(&self) -> impl Iterator<Item = Option<T>> + '_ {
        (0..self.len()).map(|index| self.get(index))
    }
    #[cfg(test)]
    pub(super) fn set(&self, index: usize, edge: Option<T>) {
        assert!(index < self.len());
        self.write_slot(index, edge.map(T::into_stored));
    }
}
impl<T: SlotValue + serde::Serialize> serde::Serialize for EdgeHeader<T> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.iter_slots().collect::<Vec<_>>().serialize(serializer)
    }
}
impl<T: SlotValue + PartialEq<usize>, const N: usize> PartialEq<[usize; N]> for EdgeHeader<T> {
    fn eq(&self, other: &[usize; N]) -> bool {
        self.len() == N
            && self
                .iter_slots()
                .zip(other)
                .all(|(a, b)| a.is_some_and(|a| a == *b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn captured_range_reads_live_slots_and_keeps_its_length_after_append() {
        let mut cursor = EdgeListSlabCursor::default();
        let mut current = EdgeHeader::default();
        current.push(10, &mut cursor);
        current.push(20, &mut cursor);
        current.push(30, &mut cursor);
        let captured = current.clone();
        assert_eq!(captured.iter_slots().next(), Some(Some(10)));
        current.set(1, Some(99));
        assert_eq!(captured.iter_slots().nth(1), Some(Some(99)));
        current.push(40, &mut cursor);
        assert_eq!(captured.len(), 3);
        assert_eq!(current.len(), 4);
        // Growth replaces the current backing, while the captured header keeps
        // the earlier allocation and remains independently writable.
        let old = current.clone();
        current.push(50, &mut cursor);
        current.set(0, None);
        assert_eq!(old.iter_slots().next(), Some(Some(10)));
        assert_eq!(current.iter_slots().next(), Some(None));
        assert!(!captured.is_nil());
    }

    /// Growth of an unaliased backing moves its live slots; an aliased one
    /// copies them. Both publish the same slots, length and Go capacity, and
    /// a header captured before growth keeps the old contents.
    #[test]
    fn growth_preserves_slots_whether_or_not_the_backing_is_aliased() {
        let mut cursor = EdgeListSlabCursor::default();
        let mut unaliased = EdgeHeader::<usize>::default();
        let mut aliased = EdgeHeader::<usize>::default();
        let mut captures = Vec::new();
        for value in 0..40 {
            if aliased.len() == aliased.capacity() {
                captures.push((aliased.clone(), aliased.len()));
            }
            unaliased.push(value, &mut cursor);
            aliased.push(value, &mut cursor);
            assert_eq!(unaliased.len(), aliased.len());
            assert_eq!(unaliased.capacity(), aliased.capacity());
            assert_eq!(
                unaliased.iter_slots().collect::<Vec<_>>(),
                (0..=value).map(Some).collect::<Vec<_>>()
            );
            assert_eq!(
                aliased.iter_slots().collect::<Vec<_>>(),
                unaliased.iter_slots().collect::<Vec<_>>()
            );
        }
        for (captured, len) in captures {
            assert_eq!(
                captured.iter_slots().collect::<Vec<_>>(),
                (0..len).map(Some).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn initial_lists_are_independent_and_survive_cursor_rollover() {
        let mut cursor = EdgeListSlabCursor::default();
        let mut first = EdgeHeader::<usize>::default();
        first.push(10, &mut cursor);
        assert_eq!(first.capacity(), FIRST_EDGE_CAPACITY);

        let mut neighbor = EdgeHeader::<usize>::default();
        neighbor.push(20, &mut cursor);
        first.with_slots(|slots| {
            neighbor.set(0, Some(21));
            assert_eq!(slots, &[Some(10)]);
        });

        for _ in 2..=EDGE_LISTS_PER_SLAB {
            let mut list = EdgeHeader::<usize>::default();
            list.push(30, &mut cursor);
        }
        drop(cursor);
        assert_eq!(first.get(0), Some(10));
        assert_eq!(neighbor.get(0), Some(21));
    }
}
