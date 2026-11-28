// SPDX-License-Identifier: MPL-2.0
//! Source outline from D2 v0.10.0 d2lsp/lspserver/symbols.go.

use super::Position;
use d2_rs_core::ast::keywords::{BOARD_KEYWORDS, is_reserved_keyword};
use d2_rs_core::ast::{
    Child, Key, KeyPath, Map, MapNodeBox, Node as _, Range, Shared, SharedSlice,
};
use d2_rs_core::ir::{fold_string, go_lowercase_text};
use d2_rs_language::format;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, hash_map::Entry};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Kind {
    Namespace = 3,
    Package = 4,
    Class = 5,
    Variable = 13,
    Object = 19,
    Operator = 25,
}

#[derive(Serialize)]
struct OutlineRange {
    start: Position,
    end: Position,
}

impl From<&Range> for OutlineRange {
    fn from(range: &Range) -> Self {
        Self {
            start: Position::from_source(range.start),
            end: Position::from_source(range.end),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Symbol {
    name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    detail: String,
    kind: u8,
    range: OutlineRange,
    selection_range: OutlineRange,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    children: Vec<Symbol>,
}

struct Declaration {
    symbol: Symbol,
    explicit: bool,
    children_kind: Option<Kind>,
    children: Vec<Shared<Key>>,
}

pub(super) fn outline(root: &Map) -> Value {
    json!(map_symbols(keys(root), Kind::Object, true))
}

fn keys(map: &Map) -> impl Iterator<Item = Shared<Key>> + '_ {
    map.nodes
        .iter()
        .flat_map(SharedSlice::iter)
        .filter_map(|slot| slot.read().map_key.clone())
}

fn map_symbols(
    keys_in_scope: impl IntoIterator<Item = Shared<Key>>,
    default_kind: Kind,
    board_root: bool,
) -> Vec<Symbol> {
    let mut declarations: Vec<Declaration> = Vec::new();
    let mut by_path = HashMap::new();
    for source in keys_in_scope {
        let source = source.read();
        if source.edge_index.is_some() || source.edge_key.is_some() {
            continue;
        }
        let has_edges = source.edges.as_ref().is_some_and(|edges| !edges.is_empty());
        let split = if has_edges {
            None
        } else {
            split_namespace(&source, default_kind, board_root)
        };
        let key = split.as_ref().unwrap_or(&source);
        let mut path = key.key.clone();
        let mut kind = default_kind;
        let mut implicit = false;
        let mut namespace = None;
        let children_kind = match default_kind {
            Kind::Variable => Some(Kind::Variable),
            Kind::Class => None,
            Kind::Package => Some(Kind::Object),
            _ if has_edges => {
                kind = Kind::Operator;
                None
            }
            _ => {
                let first = path
                    .as_ref()
                    .map_or_else(String::new, |path| keyword(&path.read(), 0));
                match first.as_str() {
                    "vars" => {
                        kind = Kind::Variable;
                        namespace = Some(first);
                        Some(Kind::Variable)
                    }
                    "classes" => {
                        kind = Kind::Namespace;
                        namespace = Some(first);
                        Some(Kind::Class)
                    }
                    "layers" | "scenarios" | "steps" if board_root => {
                        kind = Kind::Namespace;
                        namespace = Some(first);
                        Some(Kind::Package)
                    }
                    "" | "layers" | "scenarios" | "steps" => {
                        if let Some(prefix) = path.as_ref().and_then(|p| shape_prefix(&p.read())) {
                            path = Some(Shared::new(prefix));
                            implicit = true;
                        }
                        (!implicit).then_some(Kind::Object)
                    }
                    _ => continue,
                }
            }
        };

        let index = if let Some(path) = path.as_ref().filter(|_| !has_edges) {
            match by_path.entry((kind, symbol_id(&path.read()))) {
                Entry::Vacant(entry) => *entry.insert(declarations.len()),
                Entry::Occupied(_) if implicit => continue,
                Entry::Occupied(entry) => *entry.get(),
            }
        } else {
            declarations.len()
        };

        let detail = if !implicit && matches!(kind, Kind::Object | Kind::Operator) {
            let scalar = if key.primary.unbox().is_some() {
                key.primary.clone()
            } else {
                key.value.scalar_box()
            };
            scalar.unbox().map(|_| scalar.scalar_string())
        } else {
            None
        };
        if let Some(declaration) = declarations.get_mut(index).filter(|entry| entry.explicit) {
            // Keep navigation at the first explicit key and extend its range
            // through subsequent declarations of the same shape.
            declaration.symbol.range.end = Position::from_source(key.range.end);
            if let Some(detail) = detail {
                declaration.symbol.detail = detail;
            }
            declaration.add_children(key, children_kind);
            continue;
        }

        let edge = key.edges.as_ref().and_then(|edges| edges.get(0));
        let edge_range =
            edge.and_then(|slot| slot.read().as_ref().map(|edge| edge.read().range.clone()));
        let selection = path
            .as_ref()
            .map(|path| path.read().range.clone())
            .or(edge_range);
        let selection = selection.as_ref().filter(|range| {
            !range.start.before(key.range.start)
                && !key.range.end.before(range.end)
                && !range.end.before(range.start)
        });
        let name = if kind == Kind::Operator {
            let edge = Key {
                key: key.key.clone(),
                edges: key.edges.clone(),
                ampersand: key.ampersand,
                not_ampersand: key.not_ampersand,
                ..Key::default()
            };
            formatted(Child::Key(Shared::new(edge)))
        } else {
            namespace
                .or_else(|| path.map(|path| formatted(Child::KeyPath(path))))
                .unwrap_or_default()
        };
        let mut declaration = Declaration {
            symbol: Symbol {
                name: if name.is_empty() {
                    "(empty)".into()
                } else {
                    name
                },
                detail: detail.unwrap_or_default(),
                kind: kind as u8,
                range: (&key.range).into(),
                selection_range: selection.unwrap_or(&key.range).into(),
                children: Vec::new(),
            },
            explicit: !implicit,
            children_kind: None,
            children: Vec::new(),
        };
        if !implicit && key.key.is_some() && !has_edges {
            declaration.add_children(key, children_kind);
        }
        if index == declarations.len() {
            declarations.push(declaration);
        } else {
            declarations[index] = declaration;
        }
    }

    declarations
        .into_iter()
        .map(|mut entry| {
            if let Some(kind) = entry.children_kind.filter(|_| !entry.children.is_empty()) {
                let board_root = entry.symbol.kind == Kind::Package as u8;
                entry.symbol.children = map_symbols(entry.children, kind, board_root);
            }
            entry.symbol
        })
        .collect()
}

impl Declaration {
    fn add_children(&mut self, key: &Key, kind: Option<Kind>) {
        self.children_kind = kind;
        if kind.is_some()
            && let Some(map) = &key.value.map
        {
            self.children.extend(keys(&map.read()));
        }
    }
}

fn formatted(node: Child) -> String {
    String::from_utf8_lossy(&format::format(&node)).into_owned()
}

fn keyword(path: &KeyPath, index: usize) -> String {
    path.path
        .as_ref()
        .and_then(|parts| parts.get(index))
        .and_then(|slot| {
            let slot = slot.read();
            let value = slot.as_ref()?.read();
            value.unquoted_string.as_ref()?;
            let name = go_lowercase_text(&value.scalar_string());
            is_reserved_keyword(&name).then_some(name)
        })
        .unwrap_or_default()
}

fn part_range(path: &KeyPath, index: usize) -> Range {
    path.path
        .as_ref()
        .and_then(|parts| parts.get(index))
        .and_then(|slot| slot.read().as_ref()?.read().unbox())
        .map_or_else(|| path.range.clone(), |part| part.range())
}

fn prefix(path: &KeyPath, len: usize) -> KeyPath {
    let mut range = path.range.clone();
    range.end = part_range(path, len - 1).end;
    let parts = path.path.as_ref().expect("nonempty key path");
    KeyPath {
        range,
        path: Some(
            parts
                .iter()
                .take(len)
                .map(|slot| slot.read().clone())
                .collect::<Vec<_>>()
                .into(),
        ),
    }
}

fn shape_prefix(path: &KeyPath) -> Option<KeyPath> {
    let len = path.path.as_ref()?.len();
    (1..len)
        .find(|&index| {
            let name = keyword(path, index);
            !name.is_empty() && !BOARD_KEYWORDS.contains(&name.as_str())
        })
        .map(|index| prefix(path, index))
}

fn split_namespace(key: &Key, kind: Kind, board_root: bool) -> Option<Key> {
    let path = key.key.as_ref()?.read();
    let parts = path.path.as_ref().filter(|parts| parts.len() > 1)?;
    if !matches!(kind, Kind::Package | Kind::Class) {
        let first = keyword(&path, 0);
        let namespace = matches!(first.as_str(), "vars" | "classes")
            || (board_root && BOARD_KEYWORDS.contains(&first.as_str()));
        if kind != Kind::Object || !namespace {
            return None;
        }
    }
    let head = prefix(&path, 1);
    let mut child = key.clone();
    let mut tail_range = path.range.clone();
    tail_range.start = part_range(&path, 1).start;
    child.range.start = tail_range.start;
    child.key = Some(Shared::new(KeyPath {
        range: tail_range,
        path: Some(parts.suffix(1)),
    }));
    Some(Key {
        key: Some(Shared::new(head)),
        range: key.range.clone(),
        value: d2_rs_core::ast::ValueBox {
            map: Some(Shared::new(Map {
                nodes: Some(
                    vec![MapNodeBox {
                        map_key: Some(Shared::new(child)),
                        ..MapNodeBox::default()
                    }]
                    .into(),
                ),
                ..Map::default()
            })),
            ..Default::default()
        },
        ..Key::default()
    })
}

fn symbol_id(path: &KeyPath) -> String {
    // Canonicalize quoting before folding, so a.b and "a.b" stay distinct.
    let parts = format::key_path(path).unwrap_or_default();
    fold_string(&parts.join(&b'.'))
}
