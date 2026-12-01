// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Key scope and link-flag assignment from pinned d2parser/parse.go and
//! d2format/format.go. `child` matches `internal/d2key.Scope.Child`.

use d2_rs_core::ast::{Key, KeyPath, SharedSlice, StringBox};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum KeyScope {
    #[default]
    Board,
    Shape,
    BoardNames,
    ClassNames,
    Variables,
}

impl KeyScope {
    pub(crate) fn child(self, keyword: &str) -> Self {
        match (self, keyword) {
            (Self::Variables, _) => Self::Variables,
            (Self::BoardNames, _) => Self::Board,
            (Self::ClassNames, _) => Self::Shape,
            (_, "vars") => Self::Variables,
            (_, "classes") => Self::ClassNames,
            (Self::Board, "layers" | "scenarios" | "steps") => Self::BoardNames,
            _ => Self::Shape,
        }
    }

    /// `d2parser.parser.assignment` / `d2format.printer.assignment`.
    /// An edge forces Shape unless the parent scope is Variables, then the
    /// edge key is walked. The link flag is the final segment only.
    pub(crate) fn assignment(self, key: &Key) -> (Self, bool) {
        let mut scope = self;
        let edged = key.edges.as_ref().is_some_and(|edges| !edges.is_empty());
        let path = if edged {
            if scope != Self::Variables {
                scope = Self::Shape;
            }
            key.edge_key.as_ref()
        } else {
            key.key.as_ref()
        };
        let mut link = false;
        if let Some(path) = path {
            link = walk(&mut scope, &path.read());
        }
        (scope, link)
    }
}

fn walk(scope: &mut KeyScope, path: &KeyPath) -> bool {
    let mut link = false;
    for slot in path.path.iter().flat_map(SharedSlice::iter) {
        let keyword = slot
            .read()
            .as_ref()
            .map(|part| unquoted_keyword(&part.read()))
            .unwrap_or_default();
        link = matches!(*scope, KeyScope::Board | KeyScope::Shape) && keyword == "link";
        *scope = scope.child(&keyword);
    }
    link
}

pub(crate) fn unquoted_keyword(part: &StringBox) -> String {
    if part.unquoted_string.is_none() {
        return String::new();
    }
    super::go_lower(&part.scalar_string())
}
