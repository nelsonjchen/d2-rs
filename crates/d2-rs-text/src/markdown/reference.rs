// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/parser.go link definition storage and lookup.
use super::{bytes::Bytes, link::normalize_reference_label, text::Index};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Shared reference fields; retain nil separately from an empty byte slice.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Reference {
    pub label: Option<Bytes>,
    pub destination: Option<Bytes>,
    pub title: Option<Bytes>,
}

pub type ReferenceHandle = Rc<RefCell<Reference>>;

#[derive(Debug)]
struct Entry {
    reference: ReferenceHandle,
    /// util.ToLinkReference returns BytesToReadOnlyString, an unsafe string
    /// over the label itself whenever trimming, case folding and space
    /// replacement copy nothing. Such a map key changes with its label.
    alias: Option<Bytes>,
    /// The definition node's Destination.Index() and Title.Indices().
    destination_index: Index,
    title_indices: Vec<Index>,
}

impl Entry {
    /// A Go map lookup hashes the requested key, then compares it with the
    /// stored key's current bytes.
    fn matches(&self, key: &[u8]) -> bool {
        self.alias
            .as_ref()
            .is_none_or(|alias| *alias.bytes() == *key)
    }
}

#[derive(Debug, Default)]
pub struct References {
    entries: HashMap<Vec<u8>, Entry>,
}

/// The label range that ToLinkReference returns uncopied, if any.
fn uncopied_key_range(label: &[u8], key: &[u8]) -> Option<(usize, usize)> {
    let space = |b: &u8| matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r');
    let start = label.iter().position(|b| !space(b))?;
    let end = label.iter().rposition(|b| !space(b))? + 1;
    let trimmed = &label[start..end];
    // DoFullUnicodeCaseFolding copies only when it folds a byte; ReplaceSpaces
    // copies on any interior whitespace run, even a single ' '.
    (trimmed == key && !trimmed.iter().any(space)).then_some((start, end))
}

impl References {
    /// Normalize only at insertion. The first definition for a key wins,
    /// retaining the original reference object rather than copying its fields.
    pub fn add(&mut self, reference: ReferenceHandle) {
        self.add_with_indices(reference, Index::default(), Vec::new());
    }

    /// Context.AddLinkDefinition for a parsed LinkReferenceDefinition node,
    /// whose links share the node's destination and title values.
    pub fn add_with_indices(
        &mut self,
        reference: ReferenceHandle,
        destination_index: Index,
        title_indices: Vec<Index>,
    ) {
        let (key, alias) = {
            let value = reference.borrow();
            match value.label.as_ref() {
                None => (Vec::new(), None),
                Some(label) => {
                    let bytes = label.bytes();
                    let key = normalize_reference_label(&bytes);
                    let alias = uncopied_key_range(&bytes, &key)
                        .map(|(start, end)| label.slice(start, end));
                    (key, alias)
                }
            }
        };
        if self
            .entries
            .get(&key)
            .is_some_and(|entry| entry.matches(&key))
        {
            return;
        }
        self.entries.insert(
            key,
            Entry {
                reference,
                alias,
                destination_index,
                title_indices,
            },
        );
    }

    /// The caller supplies a normalized key, matching Context.LinkDefinition.
    pub fn get(&self, key: &[u8]) -> Option<ReferenceHandle> {
        self.entries
            .get(key)
            .filter(|entry| entry.matches(key))
            .map(|entry| entry.reference.clone())
    }

    /// The destination index and title indices of the definition `get` finds.
    pub fn indices(&self, key: &[u8]) -> (Index, Vec<Index>) {
        self.entries
            .get(key)
            .filter(|entry| entry.matches(key))
            .map_or_else(Default::default, |entry| {
                (entry.destination_index, entry.title_indices.clone())
            })
    }

    /// Context.LinkDefinitions is empty exactly when no definition was added.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
