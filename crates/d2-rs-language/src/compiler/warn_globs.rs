// SPDX-License-Identifier: MPL-2.0
//! Glob selector findings from pinned d2ir/warn_globs.go: contradictory
//! filters (a default source check) and the opt-in unmatched-glob rule.
//!
//! A selector can run repeatedly during IR compilation. Matches are observed
//! after filters pass, even if another declaration already set the value.

use super::{Compiler, graph, keyword, substitutions::scalar_has_substitution};
use crate::format;
use d2_rs_core::{
    ast::{
        self, Child, Node as _, Shared, SharedSlice,
        keywords::{BOARD_KEYWORDS, STYLE_KEYWORDS},
    },
    ir::{Node, NodeId},
};
use std::collections::HashMap;

/// Go CompileOptions.CheckSourceWarnings with its opt-in rules
/// (d2compiler.EnableWarning). Passing this to
/// `compile_ir_with_source_checks` turns the default source checks on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SourceCheckOptions {
    /// `unmatched-glob`
    pub unmatched_glob: bool,
    /// `overwritten-style`
    pub overwritten_style: bool,
}

impl SourceCheckOptions {
    /// d2compiler EnableWarning. The error is the Go message.
    pub fn enable(&mut self, name: &str) -> Result<(), String> {
        match name {
            "unmatched-glob" => self.unmatched_glob = true,
            "overwritten-style" => self.overwritten_style = true,
            _ => {
                return Err(format!(
                    "unknown opt-in warning {} (choose unmatched-glob or overwritten-style)",
                    d2_rs_core::quote_go_bytes(name.as_bytes())
                ));
            }
        }
        Ok(())
    }
}

pub(super) struct GlobWarningObserver {
    entry_path: String,
    unmatched: bool,
    // Keyed by AST key identity, like Go's map[*d2ast.Key]. Each observed
    // glob retains its key, so an address is never reused.
    by_key: HashMap<usize, usize>,
    in_order: Vec<ObservedGlob>,
}

struct ObservedGlob {
    key: Shared<ast::Key>,
    selector: Option<(ast::Range, Vec<u8>)>,
    matched: bool,
    filters: Option<(Shared<ast::Key>, Shared<ast::Key>)>,
}

impl GlobWarningObserver {
    pub(super) fn new(entry_path: String, unmatched: bool) -> Self {
        Self {
            entry_path,
            unmatched,
            by_key: HashMap::new(),
            in_order: Vec::new(),
        }
    }
}

fn has_edges(key: &ast::Key) -> bool {
    key.edges.as_ref().is_some_and(|edges| !edges.is_empty())
}

pub(super) fn path_parts(
    path: &Option<SharedSlice<Option<Shared<ast::StringBox>>>>,
) -> Vec<Shared<ast::StringBox>> {
    path.iter()
        .flat_map(SharedSlice::iter)
        .filter_map(|slot| slot.read().clone())
        .collect()
}

fn key_path_parts(path: Option<&Shared<ast::KeyPath>>) -> Vec<Shared<ast::StringBox>> {
    path.map(|path| path_parts(&path.read().path))
        .unwrap_or_default()
}

fn has_pattern(name: &ast::StringBox) -> bool {
    name.unquoted_string.as_ref().is_some_and(|string| {
        string
            .read()
            .pattern
            .as_ref()
            .is_some_and(|pattern| !pattern.is_empty())
    })
}

pub(super) fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes)
        .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned())
}

impl Compiler {
    /// compileMapWithChecks: a glob key written in the entry file, outside any
    /// glob application.
    pub(super) fn register_glob_warning(&mut self, key: &Shared<ast::Key>, scope: NodeId) {
        let Some(observer) = self.glob_warnings.as_deref() else {
            return;
        };
        if !self.glob_ref_context_stack.is_empty() {
            return;
        }
        let k = key.read();
        if k.range.path != observer.entry_path || !k.has_glob() {
            return;
        }
        if observer.by_key.contains_key(&key.identity()) || k.ampersand || k.not_ampersand {
            return;
        }
        let filters = if k.supports_glob_filters() {
            opposite_filters(k.value.map.as_ref())
        } else {
            None
        };
        let mut selector = None;
        if filters.is_none() {
            if !observer.unmatched || k.has_triple_glob() || k.primary.unbox().is_some() {
                return;
            }
            let mut parent = self.arena.parent_field(scope);
            while let Some(field) = parent {
                if !self.arena.board_kind(field).is_empty() {
                    break;
                }
                // Vars, classes and other reserved values are templates or data.
                if let Node::Field(holder) = self.arena.node(field)
                    && keyword(&holder.name).is_some()
                {
                    return;
                }
                parent = self.arena.parent_field(field);
            }
            selector = glob_style_selector(&k, !self.arena.board_kind(scope).is_empty());
            if selector.is_none() {
                return;
            }
        }
        drop(k);
        let observer = self.glob_warnings.as_deref_mut().unwrap();
        observer
            .by_key
            .insert(key.identity(), observer.in_order.len());
        observer.in_order.push(ObservedGlob {
            key: key.clone(),
            selector,
            matched: false,
            filters,
        });
    }

    #[inline]
    pub(super) fn record_glob_match(&mut self, key: &Shared<ast::Key>) {
        if let Some(observer) = self.glob_warnings.as_deref_mut()
            && let Some(&index) = observer.by_key.get(&key.identity())
        {
            observer.in_order[index].matched = true;
        }
    }

    pub(super) fn finish_glob_warnings(&mut self, root: NodeId) {
        let Some(observer) = self.glob_warnings.take() else {
            return;
        };
        if observer.in_order.is_empty() {
            return;
        }
        let check_unmatched = observer.unmatched && has_diagram_objects(self, Some(root));
        for glob in observer.in_order {
            if let Some((first, second)) = glob.filters {
                let second = second.read();
                let property = second
                    .key
                    .as_ref()
                    .map(|path| format::format(&Child::KeyPath(path.clone())))
                    .unwrap_or_default();
                let message = format!(
                    "This glob both requires and excludes {} {}. Remove one of the filters. The first is at {}.",
                    text(property),
                    d2_rs_core::quote_go_bytes(&second.value.scalar_box().scalar_bytes()),
                    first.read().range
                );
                self.push_source_warning(
                    "contradictory-glob-filters",
                    second.range.clone(),
                    message,
                );
                continue;
            }
            if check_unmatched
                && !glob.matched
                && let Some((range, selector)) = glob.selector
            {
                let kind = if has_edges(&glob.key.read()) {
                    "connections"
                } else {
                    "shapes"
                };
                let message = format!(
                    "The selector {} did not match any {kind} while compiling this diagram.",
                    d2_rs_core::quote_go_bytes(&selector)
                );
                self.push_source_warning("unmatched-glob", range, message);
            }
        }
    }
}

impl Compiler {
    /// d2ir warnDeprecatedFilter: a literal shape or constraint operand in its
    /// deprecated underscore spelling. `property` is globFilterKey of the last
    /// path component.
    pub(super) fn warn_deprecated_filter(
        &mut self,
        key: &Shared<ast::Key>,
        property: &[u8],
        filter: &super::filters::FilterValue,
    ) {
        let shape = match property {
            b"shape" => true,
            b"constraint" => false,
            _ => return,
        };
        // isFilterPattern
        if filter.glob.is_some()
            || filter
                .value
                .unquoted_string
                .as_ref()
                .is_some_and(|string| string.read().pattern.is_some())
        {
            return;
        }
        let value = filter.value.scalar_bytes();
        let canonical = if shape {
            graph::deprecated_shape_replacement(&text(super::go_lowercase(&value)))
        } else {
            std::str::from_utf8(&value)
                .ok()
                .and_then(graph::deprecated_constraint_replacement)
        };
        let Some(canonical) = canonical else {
            return;
        };
        let Some(range) = filter.value.unbox().map(|scalar| scalar.range()) else {
            return;
        };
        if !self.deprecated_filters.insert(key.identity()) {
            return;
        }
        let (code, kind) = if shape {
            ("deprecated-shape-name", "shape")
        } else {
            ("deprecated-constraint-name", "constraint")
        };
        let message = format!(
            "{kind} {} is deprecated and will be removed in D2 1.0. Use {} instead.",
            d2_rs_core::quote_go_bytes(&value),
            d2_rs_core::quote_go_bytes(canonical.as_bytes())
        );
        self.deprecated_filter_warnings.push(super::SourceWarning {
            code: code.to_owned(),
            range,
            message,
            omit_on_check: false,
        });
    }
}

/// A standalone style pack without any diagram objects has no concrete targets.
fn has_diagram_objects(compiler: &Compiler, map: Option<NodeId>) -> bool {
    let Some(Node::Map(record)) = map.map(|map| compiler.arena.node(map)) else {
        return false;
    };
    for &field in record.fields.iter().flatten() {
        let Node::Field(holder) = compiler.arena.node(field) else {
            continue;
        };
        let Some(name) = keyword(&holder.name) else {
            return true;
        };
        if BOARD_KEYWORDS.contains(&name)
            && let Some(group) = compiler.arena.map(field)
            && let Node::Map(group) = compiler.arena.node(group)
        {
            for &board in group.fields.iter().flatten() {
                if has_diagram_objects(compiler, compiler.arena.map(board)) {
                    return true;
                }
            }
        }
    }
    record.edges.as_ref().is_some_and(|edges| !edges.is_empty())
}

fn glob_style_selector(k: &ast::Key, mut at_board_root: bool) -> Option<(ast::Range, Vec<u8>)> {
    if has_edges(k) {
        let index = k.edge_index.as_ref()?;
        if k.edges.as_ref().is_none_or(|edges| edges.len() != 1)
            || !glob_style_value(&key_path_parts(k.edge_key.as_ref()), &k.value, false)
        {
            return None;
        }
        if k.key.as_ref().is_some_and(|path| path.read().has_glob()) {
            return None;
        }
        let mut range = k.range.clone();
        range.end = index.read().range.end;
        let selector = ast::Key {
            range: range.clone(),
            key: k.key.clone(),
            edges: k.edges.clone(),
            edge_index: k.edge_index.clone(),
            ..Default::default()
        };
        return Some((range, format::format(&Child::Key(Shared::new(selector)))));
    }
    let key_path = k.key.as_ref()?.read();
    // The shape selector ends where its style property begins. Restrict the
    // wildcard to shape IDs, so patterns creating children are left alone.
    let path = path_parts(&key_path.path);
    let mut cut = path.len();
    let mut i = 0;
    while i < path.len() {
        let name = keyword(&path[i].read());
        let board_group = name.is_some_and(|name| BOARD_KEYWORDS.contains(&name));
        if board_group && at_board_root {
            // Only a named board can qualify an ordinary shape selector.
            if i + 1 >= path.len() || has_pattern(&path[i + 1].read()) {
                return None;
            }
            i += 2;
            continue;
        }
        if name.is_some() && !board_group {
            cut = i;
            break;
        }
        at_board_root = false;
        i += 1;
    }
    if cut == 0 || !has_pattern(&path[cut - 1].read()) {
        return None;
    }
    if !glob_style_value(&path[cut..], &k.value, false) {
        return None;
    }
    let mut range = key_path.range.clone();
    range.end = path[cut - 1].read().unbox()?.range().end;
    let selector = ast::KeyPath {
        range: range.clone(),
        path: Some(SharedSlice::from(
            path[..cut].iter().cloned().map(Some).collect::<Vec<_>>(),
        )),
    };
    Some((
        range,
        format::format(&Child::KeyPath(Shared::new(selector))),
    ))
}

/// Accept style.fill, style: {fill: ...} and filtered maps of directly
/// written style assignments. Exclude style libraries that create shapes.
fn glob_style_value(
    mut path: &[Shared<ast::StringBox>],
    value: &ast::ValueBox,
    mut in_style: bool,
) -> bool {
    if !in_style && !path.is_empty() {
        if keyword(&path[0].read()) != Some("style") {
            return false;
        }
        path = &path[1..];
        in_style = true;
    }
    if !path.is_empty() {
        let style = keyword(&path[0].read()).is_some_and(|name| STYLE_KEYWORDS.contains(&name));
        return in_style
            && path.len() == 1
            && style
            && value.scalar_box().unbox().is_some()
            && value.null.is_none()
            && value.suspension.is_none();
    }
    let Some(map) = &value.map else {
        return false;
    };
    let mut has_style = false;
    for node in map.read().nodes.iter().flat_map(SharedSlice::iter) {
        let node = node.read();
        if node.comment.is_some() || node.block_comment.is_some() {
            continue;
        }
        let Some(k) = &node.map_key else {
            return false;
        };
        let k = k.read();
        if k.key.is_none() || has_edges(&k) || k.primary.unbox().is_some() {
            return false;
        }
        if k.ampersand || k.not_ampersand {
            continue;
        }
        if !glob_style_value(&key_path_parts(k.key.as_ref()), &k.value, in_style) {
            return false;
        }
        has_style = true;
    }
    has_style
}

/// d2ir globFilterKey.
fn glob_filter_key(name: &ast::StringBox) -> Vec<u8> {
    if name.unquoted_string.is_none() {
        return Vec::new();
    }
    keyword(name).map_or_else(
        || name.scalar_bytes(),
        |keyword| keyword.as_bytes().to_vec(),
    )
}

fn opposite_filters(
    map: Option<&Shared<ast::Map>>,
) -> Option<(Shared<ast::Key>, Shared<ast::Key>)> {
    let map = map?.read();
    let mut seen = HashMap::<(Vec<u8>, Vec<u8>), Shared<ast::Key>>::new();
    for node in map.nodes.iter().flat_map(SharedSlice::iter) {
        let Some(shared) = node.read().map_key.clone() else {
            continue;
        };
        let k = shared.read();
        let Some(path) = &k.key else {
            continue;
        };
        if (!k.ampersand && !k.not_ampersand) || has_edges(&k) || path.read().has_glob() {
            continue;
        }
        let scalar = k.value.scalar_box();
        if scalar.unbox().is_none() || scalar_has_substitution(&scalar) {
            continue;
        }
        let mut value = scalar.scalar_bytes();
        if value.contains(&b'*') {
            continue;
        }
        let property = path
            .read()
            .last()
            .map(|last| glob_filter_key(&last.read()))
            .unwrap_or_default();
        match property.as_slice() {
            b"shape" => {
                value = graph::canonical_shape_text(text(super::go_lowercase(&value))).into_bytes();
            }
            b"constraint" => {
                if let Some(canonical) = std::str::from_utf8(&value)
                    .ok()
                    .and_then(graph::deprecated_constraint_replacement)
                {
                    value = canonical.as_bytes().to_vec();
                }
            }
            _ => {}
        }
        let predicate = (format::format(&Child::KeyPath(path.clone())), value);
        if let Some(prior) = seen.get(&predicate) {
            if prior.read().not_ampersand != k.not_ampersand {
                return Some((prior.clone(), shared.clone()));
            }
            continue;
        }
        drop(k);
        seen.insert(predicate, shared);
    }
    None
}
