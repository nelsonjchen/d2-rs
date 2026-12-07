// SPDX-License-Identifier: MPL-2.0
//! The opt-in overwritten-style rule from pinned d2compiler/warn_overrides.go,
//! with the authored-key scopes of d2compiler/warnings.go indexWarningKeys.

use super::{Compiler, SourceWarning, keyword, warn_globs::path_parts, warn_globs::text};
use crate::format;
use d2_rs_core::{
    ast::{
        self, Child, Node as _, Shared, SharedSlice,
        keywords::{BOARD_KEYWORDS, STYLE_KEYWORDS},
    },
    ir::{Node, NodeId},
};
use std::collections::HashMap;

type Location = (String, i64, i64);

fn location(range: &ast::Range) -> Location {
    (range.path.clone(), range.start.byte, range.end.byte)
}

// warningKeyScope: a board namespace is special at a board root. Inside an
// ordinary shape a child named steps, scenarios or layers is another shape.
struct Scope {
    parent: Option<usize>,
    board: NodeId,
    group: Option<NodeId>,
    board_root: bool,
}

struct Walk<'a> {
    compiler: &'a Compiler,
    scopes: Vec<Scope>,
    // IR references retain the exact source path component of a board name.
    board_names: HashMap<NodeId, HashMap<Location, NodeId>>,
    found: Vec<SourceWarning>,
    replacements: Vec<(ast::Range, i64)>,
}

/// A filter can observe the first value before the second is applied. An
/// import or map substitution may introduce such a filter. In those cases
/// removing an apparently redundant write could change the diagram.
fn observed(node: &Child) -> bool {
    match node {
        Child::Key(key) => {
            let key = key.read();
            if key.ampersand || key.not_ampersand {
                return true;
            }
        }
        Child::Import(_) => return true,
        Child::Substitution(substitution) if substitution.read().spread => return true,
        _ => {}
    }
    node.children().iter().any(observed)
}

impl Compiler {
    pub(super) fn warn_overwritten_styles(&mut self, ast: &Shared<ast::Map>, root: NodeId) {
        if observed(&Child::Map(ast.clone())) {
            return;
        }
        let mut walk = Walk {
            compiler: self,
            scopes: vec![Scope {
                parent: None,
                board: root,
                group: None,
                board_root: true,
            }],
            board_names: HashMap::new(),
            found: Vec::new(),
            replacements: Vec::new(),
        };
        walk.check_adjacent_styles(ast, 0, false);
        let Walk {
            mut found,
            mut replacements,
            ..
        } = walk;
        self.warnings.append(&mut found);
        self.warning_replacements.append(&mut replacements);
    }

    /// emitWarnings: an overwritten-style finding covers the source through
    /// the end of the assignment that replaces it when graph errors are
    /// tested for overlap.
    pub fn warning_overlap_end(&self, warning: &SourceWarning) -> i64 {
        if warning.code == "overwritten-style" {
            for (range, end) in &self.warning_replacements {
                if *range == warning.range {
                    return *end;
                }
            }
        }
        warning.range.end.byte
    }
}

impl Walk<'_> {
    // indexWarningKeys child().
    fn child(&mut self, index: usize, part: &ast::StringBox) -> Option<usize> {
        let parent = &self.scopes[index];
        if part.unquoted_string.is_some() && part.scalar_bytes() == b"_" {
            return parent.parent;
        }
        let mut child = Scope {
            parent: Some(index),
            board: parent.board,
            group: None,
            board_root: false,
        };
        let name = keyword(part);
        if let Some(group) = parent.group {
            let compiler = self.compiler;
            let names = self.board_names.entry(group).or_insert_with(|| {
                let mut names = HashMap::new();
                let Node::Map(group) = compiler.arena.node(group) else {
                    return names;
                };
                for field in group.fields.iter().flatten() {
                    let Node::Field(record) = compiler.arena.node(*field) else {
                        continue;
                    };
                    let Some(map) = compiler.arena.map(*field) else {
                        continue;
                    };
                    for reference in record.references.iter().flatten() {
                        let reference = reference.read();
                        if !reference.due_to_glob
                            && !reference.due_to_lazy_glob
                            && let Some(string) = &reference.string
                        {
                            names.insert(location(&string.range()), map);
                        }
                    }
                }
                names
            });
            child.board = *names.get(&location(&part.unbox()?.range()))?;
            child.board_root = true;
        } else if matches!(name, Some("classes" | "vars")) {
            return None;
        } else if parent.board_root && name.is_some_and(|name| BOARD_KEYWORDS.contains(&name)) {
            let group = self
                .compiler
                .arena
                .get_field(parent.board, std::slice::from_ref(part))
                .and_then(|field| self.compiler.arena.map(field))?;
            child.group = Some(group);
        }
        self.scopes.push(child);
        Some(self.scopes.len() - 1)
    }

    // The authored walk and checkAdjacentStyles visit the same maps: both
    // descend only through authored keys without globs.
    fn check_adjacent_styles(&mut self, map: &Shared<ast::Map>, scope: usize, in_style: bool) {
        let mut previous: Option<(Shared<ast::Key>, Option<Vec<u8>>)> = None;
        let nodes: Vec<_> = map
            .read()
            .nodes
            .iter()
            .flat_map(SharedSlice::iter)
            .collect();
        for node in nodes {
            let Some(shared) = node.read().map_key.clone() else {
                previous = None;
                continue;
            };
            let k = shared.read();
            let mut target = (!k.ampersand && !k.not_ampersand).then_some(scope);
            if target.is_some()
                && let Some(path) = &k.key
            {
                for part in path_parts(&path.read().path) {
                    let Some(index) = target else { break };
                    target = self.child(index, &part.read());
                }
            }
            let Some(target) = target.filter(|_| !k.has_glob()) else {
                previous = None;
                continue;
            };
            let has_edges = k.edges.as_ref().is_some_and(|edges| !edges.is_empty());
            let path = if has_edges { &k.edge_key } else { &k.key };
            let path = path
                .as_ref()
                .map(|path| path_parts(&path.read().path))
                .unwrap_or_default();
            if let Some(value) = &k.value.map {
                let style_map = path
                    .last()
                    .is_some_and(|last| keyword(&last.read()) == Some("style"));
                self.check_adjacent_styles(value, target, style_map);
            }
            let name = style_assignment(&k, has_edges, &path, in_style);
            if let Some((before_key, before_name)) = &previous
                && name.is_some()
                && name == *before_name
            {
                let before_key = before_key.read();
                let before = before_key.value.scalar_box();
                let after = k.value.scalar_box();
                if before.scalar_bytes() != after.scalar_bytes()
                    && let (Some(before), Some(after)) = (before.unbox(), after.unbox())
                {
                    self.replacements
                        .push((before_key.range.clone(), k.range.end.byte));
                    self.found.push(SourceWarning {
                        code: "overwritten-style".into(),
                        range: before_key.range.clone(),
                        message: format!(
                            "The next assignment at {} replaces {} with {}. Remove the earlier assignment.",
                            k.range.start,
                            text(format::format(&before)),
                            text(format::format(&after))
                        ),
                        omit_on_check: false,
                    });
                }
            }
            drop(k);
            previous = Some((shared, name));
        }
    }
}

fn style_assignment(
    k: &ast::Key,
    has_edges: bool,
    path: &[Shared<ast::StringBox>],
    in_style: bool,
) -> Option<Vec<u8>> {
    if path.is_empty()
        || k.primary.unbox().is_some()
        || k.value.null.is_some()
        || k.value.suspension.is_some()
    {
        return None;
    }
    // An unindexed edge key creates a new connection on each declaration, so
    // adjacent lines configure distinct parallel edges rather than overwriting.
    if has_edges
        && k.edge_index
            .as_ref()
            .is_none_or(|index| index.read().int.is_none())
    {
        return None;
    }
    let last = path.len() - 1;
    if !keyword(&path[last].read()).is_some_and(|name| STYLE_KEYWORDS.contains(&name)) {
        return None;
    }
    if !(last == 0 && in_style) && !(last > 0 && keyword(&path[last - 1].read()) == Some("style")) {
        return None;
    }
    k.value.scalar_box().unbox()?;
    // Array/map values, interpolations, and remove/suspend semantics cannot
    // be diagnosed just by comparing two adjacent literals.
    if k.value
        .unbox()?
        .children()
        .iter()
        .any(|part| matches!(part, Child::Substitution(_)))
    {
        return None;
    }
    let mut address = k.clone();
    address.value = ast::ValueBox::default();
    Some(format::format(&Child::Key(Shared::new(address))))
}
