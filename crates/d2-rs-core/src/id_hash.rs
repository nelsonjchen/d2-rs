// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! A fast hasher for lookup maps keyed by small integer ids ([`crate::NodeId`],
//! [`crate::EdgeId`], indexes and tuples of them).
//!
//! The standard `RandomState` (SipHash) is randomized per process, so no
//! parity path can depend on the iteration order of such a map; replacing it
//! with this deterministic multiply-rotate hash therefore changes only
//! lookup cost. Keep these maps lookup-only, like the maps they replace.

use std::hash::{BuildHasherDefault, Hasher};

/// Multiply-rotate hasher over the integer writes a derived `Hash` makes.
#[derive(Clone, Copy, Debug, Default)]
pub struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.write_u64(u64::from(byte));
        }
    }
    fn write_u64(&mut self, value: u64) {
        self.0 = (self.0.rotate_left(5) ^ value).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
    fn write_u32(&mut self, value: u32) {
        self.write_u64(u64::from(value));
    }
    fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }
}

/// `HashMap` with [`IdHasher`]; construct with `default()` or
/// `with_capacity_and_hasher(n, Default::default())`.
pub type IdHashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<IdHasher>>;
/// `HashSet` with [`IdHasher`].
pub type IdHashSet<K> = std::collections::HashSet<K, BuildHasherDefault<IdHasher>>;
