// SPDX-License-Identifier: MPL-2.0
//! IR reference index, navigation, symbol hover and rename from D2 v0.10.1
//! d2lsp/lspserver/{analysis,navigation,variable_definition,hover,
//! workspace,renamecheck,sqlkey}.go.

use super::super::super::{ImportOpener, compile_ir_with_native_imports, filesystem_import_opener};
use super::near::{self, NearRef};
use super::sqlkey::{self, SqlKeyRef};
use super::{Document, Documents, Position, SourceBytes, import_path, lsp_range, path_to_uri};
use super::{RpcError, rpc_error};
use d2_rs_core::ast::{self, Child, KeyPath, Node as _, Range, Scalar as _, Shared, StringBox};
use d2_rs_core::ir::{self, NodeId};
use d2_rs_language::{compiler, format};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// A source range as a map key (d2ast.Range is comparable in Go).
pub(super) type RangeKey = (String, [i64; 6]);

pub(super) fn range_key(range: &Range) -> RangeKey {
    let (s, e) = (range.start, range.end);
    (
        range.path.clone(),
        [s.line, s.column, s.byte, e.line, e.column, e.byte],
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Kind {
    Object,
    Keyword,
    Class,
    Variable,
    Board,
    Edge,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WalkContext {
    Objects,
    Variables,
    Classes,
    ClassProperties,
    Boards,
    Keywords,
}

/// An IR node within one of this request's compilations. Go compares the
/// node pointers, which are unique across compilations.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct IrRef {
    pub(super) ir: usize,
    pub(super) id: usize,
}

impl IrRef {
    pub(super) fn node(self) -> NodeId {
        NodeId(self.id)
    }
}

#[derive(Clone)]
pub(super) struct Occurrence {
    pub(super) rng: Range,
    pub(super) field: Option<IrRef>,
    pub(super) edge: Option<IrRef>,
    pub(super) kind: Kind,
    pub(super) glob: bool,
    pub(super) name: Option<Child>,
    pub(super) group: isize,
    pub(super) near: Option<Rc<NearRef>>,
    pub(super) sql_key: Option<Rc<SqlKeyRef>>,
}

pub(super) struct Compiled {
    pub(super) compiler: compiler::Compiler,
    pub(super) root: NodeId,
}

impl Compiled {
    pub(super) fn arena(&self) -> &ir::Arena {
        &self.compiler.arena
    }
}

/// d2lsp snapshot: the editor AST, and the partial IR with its reference index.
#[derive(Clone)]
pub(super) struct Snapshot {
    pub(super) ast: Rc<ast::Map>,
    parse_failed: bool,
    attempted: bool,
    pub(super) ir: Option<usize>,
    pub(super) index: Vec<Occurrence>,
    imports: Option<BTreeSet<String>>,
    unresolved: BTreeMap<String, String>,
}

pub(super) struct Symbol {
    pub(super) hit: Occurrence,
    pub(super) occurrences: Vec<Occurrence>,
    pub(super) fields: BTreeSet<IrRef>,
}

// ---------------------------------------------------------------- AST helpers

pub(super) fn is_string(node: &Child) -> bool {
    matches!(
        node,
        Child::Unquoted(_) | Child::DoubleQuoted(_) | Child::SingleQuoted(_) | Child::Block(_)
    )
}

pub(super) fn scalar_text(node: &Child) -> String {
    match node {
        Child::Unquoted(v) => v.read().scalar_string().into_owned(),
        Child::DoubleQuoted(v) => v.read().scalar_string().into_owned(),
        Child::SingleQuoted(v) => v.read().scalar_string().into_owned(),
        Child::Block(v) => v.read().scalar_string().into_owned(),
        Child::Null(v) => v.read().scalar_string().into_owned(),
        Child::Suspension(v) => v.read().scalar_string().into_owned(),
        Child::Boolean(v) => v.read().scalar_string().into_owned(),
        Child::Number(v) => v.read().scalar_string().into_owned(),
        _ => String::new(),
    }
}

/// d2ast.Keyword: the lowercase reserved keyword an unquoted string spells.
pub(super) fn keyword(node: &Child) -> String {
    if let Child::Unquoted(_) = node {
        let key = ir::go_lowercase_text(&scalar_text(node));
        if ast::keywords::is_reserved_keyword(&key) {
            return key;
        }
    }
    String::new()
}

fn box_keyword(name: &StringBox) -> String {
    name.unbox().map(|node| keyword(&node)).unwrap_or_default()
}

pub(super) fn unquoted_underscore(node: &Child) -> bool {
    matches!(node, Child::Unquoted(_)) && scalar_text(node) == "_"
}

pub(super) fn path_parts(path: &KeyPath) -> Vec<Option<StringBox>> {
    path.path
        .iter()
        .flat_map(ast::SharedSlice::iter)
        .map(|slot| slot.read().as_ref().map(|value| value.read().clone()))
        .collect()
}

pub(super) fn flat_unquoted(text: &str) -> StringBox {
    StringBox {
        unquoted_string: Some(Shared::new(ast::UnquotedString {
            value: Some(vec![ast::InterpolationBox::literal(text)].into()),
            ..Default::default()
        })),
        ..Default::default()
    }
}

pub(super) fn flat_double_quoted(text: &str) -> StringBox {
    StringBox {
        double_quoted_string: Some(Shared::new(ast::DoubleQuotedString {
            value: Some(vec![ast::InterpolationBox::literal(text)].into()),
            ..Default::default()
        })),
        ..Default::default()
    }
}

pub(super) fn string_box(node: &Child) -> StringBox {
    let mut out = StringBox::default();
    match node {
        Child::Unquoted(v) => out.unquoted_string = Some(v.clone()),
        Child::DoubleQuoted(v) => out.double_quoted_string = Some(v.clone()),
        Child::SingleQuoted(v) => out.single_quoted_string = Some(v.clone()),
        Child::Block(v) => out.block_string = Some(v.clone()),
        _ => {}
    }
    out
}

pub(super) fn key_path_of(parts: Vec<StringBox>) -> KeyPath {
    KeyPath {
        range: Range::default(),
        path: Some(
            parts
                .into_iter()
                .map(|part| Some(Shared::new(part)))
                .collect::<Vec<_>>()
                .into(),
        ),
    }
}

pub(super) fn format_key_path(parts: Vec<StringBox>) -> String {
    let formatted = format::format(&Child::KeyPath(Shared::new(key_path_of(parts))));
    String::from_utf8_lossy(&formatted).into_owned()
}

/// links.go attributePath.
pub(super) fn attribute_path(key: &ast::Key) -> Option<Shared<KeyPath>> {
    if key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) {
        key.edge_key.clone()
    } else {
        key.key.clone()
    }
}

/// links.go literalStringValue.
pub(super) fn literal_string_value(key: &ast::Key) -> Option<Child> {
    let value = key
        .primary
        .unbox()
        .filter(is_string)
        .or_else(|| key.value.string_box().unbox())?;
    value.children().is_empty().then_some(value)
}

pub(super) fn contains(range: &Range, pos: Position) -> bool {
    let here = (pos.line, pos.character);
    (range.start.line, range.start.column) <= here && here <= (range.end.line, range.end.column)
}

/// analysis.go nodePathAt, starting with the root's children.
pub(super) fn node_path(root: &ast::Map, pos: Position) -> Vec<Child> {
    let mut path = Vec::new();
    if !contains(&root.range(), pos) {
        return path;
    }
    let mut next = root
        .children()
        .into_iter()
        .find(|child| contains(&child.range(), pos));
    while let Some(node) = next {
        next = node
            .children()
            .into_iter()
            .find(|child| contains(&child.range(), pos));
        path.push(node);
    }
    path
}

/// d2ast.Walk over a Child.
pub(super) fn walk(node: &Child, visit: &mut dyn FnMut(&Child) -> bool) {
    if visit(node) {
        for child in node.children() {
            walk(&child, visit);
        }
    }
}

// ---------------------------------------------------------------- analysis

pub(super) struct Analysis<'a> {
    pub(super) docs: &'a Documents,
    pub(super) irs: Vec<Compiled>,
}

pub(super) fn doc_path(doc: &Document) -> &str {
    doc.path
        .as_deref()
        .and_then(Path::to_str)
        .unwrap_or_default()
}

impl<'a> Analysis<'a> {
    pub(super) fn new(docs: &'a Documents) -> Self {
        Self {
            docs,
            irs: Vec::new(),
        }
    }

    pub(super) fn compiled(&self, ir: usize) -> &Compiled {
        &self.irs[ir]
    }

    pub(super) fn analyze(&self, doc: &Document) -> Snapshot {
        let parse_failed = doc.parse(true).error.is_some();
        Snapshot {
            ast: doc.syntax_rc(),
            parse_failed,
            attempted: false,
            ir: None,
            index: Vec::new(),
            imports: None,
            unresolved: BTreeMap::new(),
        }
    }

    fn import_opener(&self, recorded: Rc<RefCell<BTreeSet<String>>>) -> ImportOpener {
        let overlay = self.docs.overlay();
        let mut disk = filesystem_import_opener();
        Box::new(move |path| {
            recorded.borrow_mut().insert(path.to_owned());
            let clean = clean_path(path);
            if let Some(text) = overlay.get(Path::new(&clean)) {
                return Ok(Box::new(Cursor::new(SourceBytes(Arc::clone(text)))));
            }
            disk(path)
        })
    }

    /// analysis.go ensureIR: a Partial compile of a second parse.
    pub(super) fn ensure_ir(&mut self, doc: &Document, snap: &mut Snapshot) {
        if snap.attempted {
            return;
        }
        snap.attempted = true;
        if snap.parse_failed {
            return;
        }
        let input = doc.parse(true);
        if input.error.is_some() {
            return;
        }
        let recorded = Rc::new(RefCell::new(BTreeSet::new()));
        let import_opener = doc
            .path
            .as_ref()
            .map(|_| self.import_opener(Rc::clone(&recorded)));
        if doc.path.is_some() {
            snap.imports = Some(BTreeSet::new());
        }
        let compiled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compile_ir_with_native_imports(
                Shared::new(input.map),
                compiler::CompileOptions {
                    import_opener,
                    utf16_positions: true,
                },
            )
        }));
        if doc.path.is_some() {
            snap.imports = Some(recorded.borrow().clone());
        }
        let Ok(Ok((compiler, root))) = compiled else {
            return;
        };
        let ir = self.irs.len();
        self.irs.push(Compiled { compiler, root });
        let index =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.build_index(doc, ir)));
        if let Ok(index) = index {
            snap.index = index;
            snap.ir = Some(ir);
        } else {
            self.irs.pop();
        }
    }

    fn build_index(&self, doc: &Document, ir: usize) -> Vec<Occurrence> {
        let compiled = &self.irs[ir];
        let arena = compiled.arena();
        let mut out = Vec::new();
        let mut near_out = Vec::new();
        let mut seen = HashSet::new();
        let mut lines = HashMap::new();
        self.walk_map(
            arena,
            ir,
            doc,
            compiled.root,
            WalkContext::Objects,
            &mut seen,
            &mut lines,
            &mut out,
            &mut near_out,
        );
        // A placement use is never a declaration, even when it precedes its target.
        out.extend(near_out);
        group_symbols(&mut out);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_map(
        &self,
        arena: &ir::Arena,
        ir: usize,
        doc: &Document,
        map: NodeId,
        context: WalkContext,
        seen: &mut HashSet<(usize, u8)>,
        lines: &mut HashMap<String, Vec<String>>,
        out: &mut Vec<Occurrence>,
        near_out: &mut Vec<Occurrence>,
    ) {
        if !seen.insert((map.0, context as u8)) {
            return;
        }
        let ir::Node::Map(node) = arena.node(map) else {
            return;
        };
        let fields = node.fields.clone().unwrap_or_default();
        let edges = node.edges.clone().unwrap_or_default();
        if matches!(context, WalkContext::Objects) {
            near_out.extend(sqlkey::sql_key_occurrences(
                self, doc, arena, ir, map, lines,
            ));
        }
        for field_id in fields {
            let ir::Node::Field(field) = arena.node(field_id) else {
                continue;
            };
            let field_keyword = box_keyword(&field.name);
            let (kind, next) = classify(context, &field_keyword);
            for shared in field.references.iter().flatten() {
                let reference = shared.read();
                let Some(name) = reference.ast().filter(is_string) else {
                    continue;
                };
                if matches!(context, WalkContext::Objects | WalkContext::ClassProperties)
                    && field_keyword == "near"
                    && keyword(&name) == "near"
                    && reference.primary()
                    && let Some(value) = near::near_value_at(arena, field_id, shared)
                {
                    near_out.extend(near::near_occurrences(
                        self, doc, arena, ir, field_id, value, lines,
                    ));
                }
                if unquoted_underscore(&name) {
                    continue;
                }
                out.push(Occurrence {
                    rng: self.field_range(doc, &name, lines),
                    field: Some(IrRef { ir, id: field_id.0 }),
                    edge: None,
                    kind,
                    glob: generated_field_ref(&reference),
                    name: Some(name),
                    group: 0,
                    near: None,
                    sql_key: None,
                });
            }
            if let Some(child) = arena.map(field_id) {
                self.walk_map(arena, ir, doc, child, next, seen, lines, out, near_out);
            }
        }
        for edge_id in edges {
            let ir::Node::Edge(edge) = arena.node(edge_id) else {
                continue;
            };
            for reference in edge.references.iter().flatten() {
                let reference = reference.read();
                let Some(node) = reference.ast() else {
                    continue;
                };
                out.push(Occurrence {
                    rng: node.range(),
                    field: None,
                    edge: Some(IrRef { ir, id: edge_id.0 }),
                    kind: Kind::Edge,
                    glob: reference.due_to_glob || reference.due_to_lazy_glob,
                    name: None,
                    group: 0,
                    near: None,
                    sql_key: None,
                });
            }
            if let Some(child) = arena.map(edge_id) {
                self.walk_map(
                    arena,
                    ir,
                    doc,
                    child,
                    WalkContext::Keywords,
                    seen,
                    lines,
                    out,
                    near_out,
                );
            }
        }
    }

    /// analysis.go fieldRange: include an escaped final operand.
    pub(super) fn field_range(
        &self,
        doc: &Document,
        name: &Child,
        lines: &mut HashMap<String, Vec<String>>,
    ) -> Range {
        let mut range = name.range();
        let Child::Unquoted(bare) = name else {
            return range;
        };
        let raw = {
            let bare = bare.read();
            let Some(parts) = bare.value.as_ref().filter(|parts| parts.len() == 1) else {
                return range;
            };
            let Some(raw) = parts.get(0).and_then(|part| part.read().raw_string.clone()) else {
                return range;
            };
            raw.read().clone()
        };
        let Some(last) = raw.chars().last() else {
            return range;
        };
        let prefix = &raw[..raw.len() - last.len_utf8()];
        if (prefix.len() - prefix.trim_end_matches('\\').len()) % 2 == 0 {
            return range;
        }
        if range.one_line() {
            if range.start.advance_string(prefix, true) == range.end {
                range.end = range.end.advance(last, true);
            }
        } else if self.escaped_operand_at(doc, &range, last, lines) {
            range.end = range.end.advance(last, true);
        }
        range
    }

    fn escaped_operand_at(
        &self,
        doc: &Document,
        range: &Range,
        operand: char,
        cache: &mut HashMap<String, Vec<String>>,
    ) -> bool {
        let lines = self.source_lines(doc, &range.path, cache);
        let Some(line) = usize::try_from(range.end.line)
            .ok()
            .and_then(|line| lines.get(line))
        else {
            return false;
        };
        let mut column = 0;
        let mut previous = '\0';
        for ch in line.chars() {
            if column == range.end.column {
                return previous == '\\' && ch == operand;
            }
            previous = ch;
            column += ch.len_utf16() as i64;
        }
        false
    }

    pub(super) fn source_lines<'c>(
        &self,
        doc: &Document,
        path: &str,
        cache: &'c mut HashMap<String, Vec<String>>,
    ) -> &'c Vec<String> {
        cache.entry(path.to_owned()).or_insert_with(|| {
            if path == doc_path(doc) {
                doc.text.split('\n').map(str::to_owned).collect()
            } else if let Some(text) = self.docs.read_overlay(path) {
                text.split('\n').map(str::to_owned).collect()
            } else {
                Vec::new()
            }
        })
    }

    // ------------------------------------------------------------ workspace

    /// workspace.go workspaceSnapshot: join open roots connected by imports.
    pub(super) fn workspace_snapshot(&mut self, doc: &Document, snap: &Snapshot) -> Snapshot {
        if doc.path.is_none() || self.docs.0.len() == 1 || snap.ir.is_none() {
            return snap.clone();
        }
        let path = doc_path(doc).to_owned();
        let mut by_path: BTreeMap<String, (&String, &Document)> = BTreeMap::new();
        for (uri, other) in &self.docs.0 {
            let Some(other_path) = other.path.as_deref().and_then(Path::to_str) else {
                continue;
            };
            by_path.entry(other_path.to_owned()).or_insert((uri, other));
        }
        let mut dependencies: HashMap<String, Vec<String>> = HashMap::new();
        let mut importers: HashMap<String, Vec<String>> = HashMap::new();
        let mut cached: HashMap<String, Snapshot> = HashMap::new();
        for (other_path, (_, other)) in &by_path {
            let mut imports = BTreeSet::new();
            if *other_path == path {
                imports = snap.imports.clone().unwrap_or_default();
            } else if other.text.len() <= super::MAX_DOCUMENT && other.text.contains('@') {
                let mut cache = self.analyze(other);
                for child in cache.ast.children() {
                    walk(&child, &mut |node| {
                        if let Child::Import(import) = node
                            && let Some(target) = import_path(other_path, &import.read())
                        {
                            imports.insert(target);
                        }
                        true
                    });
                }
                if imports.iter().any(|name| !by_path.contains_key(name)) {
                    // This closed dependency could itself import an open file.
                    self.ensure_ir(other, &mut cache);
                }
                if cache.ir.is_some() {
                    imports = cache.imports.clone().unwrap_or_default();
                }
                cached.insert(other_path.clone(), cache);
            }
            for name in imports {
                dependencies
                    .entry(other_path.clone())
                    .or_default()
                    .push(name.clone());
                importers.entry(name).or_default().push(other_path.clone());
            }
        }
        let connected = reachable_paths(&path, &[&dependencies, &importers]);
        let mut others: Vec<(&String, &Document)> = connected
            .iter()
            .filter(|other_path| **other_path != path)
            .filter_map(|other_path| by_path.get(other_path).copied())
            .filter(|(_, other)| other.text.len() <= super::MAX_DOCUMENT)
            .collect();
        if others.is_empty() {
            return snap.clone();
        }
        others.sort_by(|a, b| a.0.cmp(b.0));
        let mut merged = snap.clone();
        merged.imports = Some(connected);
        for (uri, other) in others {
            let other_path = doc_path(other).to_owned();
            let mut cache = cached
                .remove(&other_path)
                .unwrap_or_else(|| self.analyze(other));
            self.ensure_ir(other, &mut cache);
            if cache.ir.is_none() || cache.parse_failed {
                // A sibling importer cannot reference shapes local to this root.
                for reached in reachable_paths(&other_path, &[&dependencies]) {
                    merged.unresolved.insert(reached, uri.clone());
                }
            }
            merged.index.extend(cache.index);
        }
        group_symbols(&mut merged.index);
        merged
    }
}

/// path/filepath.Clean for the slash-separated paths imports open.
pub(super) fn clean_path(path: &str) -> String {
    if path.is_empty() {
        return ".".to_owned();
    }
    let rooted = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|last| *last != "..") {
                    parts.pop();
                } else if !rooted {
                    parts.push("..");
                }
            }
            _ => parts.push(part),
        }
    }
    let joined = parts.join("/");
    match (rooted, joined.is_empty()) {
        (true, _) => format!("/{joined}"),
        (false, true) => ".".to_owned(),
        (false, false) => joined,
    }
}

fn reachable_paths(start: &str, graphs: &[&HashMap<String, Vec<String>>]) -> BTreeSet<String> {
    let mut seen = BTreeSet::from([start.to_owned()]);
    let mut queue = std::collections::VecDeque::from([start.to_owned()]);
    while let Some(path) = queue.pop_front() {
        for graph in graphs {
            for next in graph.get(&path).into_iter().flatten() {
                if seen.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }
    seen
}

/// A literal prefix in group.* is an authored use of group. A literal after
/// the wildcard, or in a map produced by a glob, can name many fields.
fn generated_field_ref(reference: &ir::FieldReference) -> bool {
    if !reference.due_to_glob && !reference.due_to_lazy_glob {
        return false;
    }
    let first = reference
        .key_path
        .as_ref()
        .map_or(-1, |path| path.read().first_glob());
    first < 0 || reference.key_path_index() as isize >= first
}

fn classify(context: WalkContext, keyword: &str) -> (Kind, WalkContext) {
    match context {
        WalkContext::Variables => return (Kind::Variable, WalkContext::Variables),
        WalkContext::Classes => return (Kind::Class, WalkContext::ClassProperties),
        WalkContext::Boards => return (Kind::Board, WalkContext::Objects),
        WalkContext::ClassProperties | WalkContext::Keywords => {
            return (Kind::Keyword, WalkContext::Keywords);
        }
        WalkContext::Objects => {}
    }
    match keyword {
        "vars" => (Kind::Keyword, WalkContext::Variables),
        "classes" => (Kind::Keyword, WalkContext::Classes),
        "layers" | "scenarios" | "steps" => (Kind::Keyword, WalkContext::Boards),
        "" => (Kind::Object, WalkContext::Objects),
        _ => (Kind::Keyword, WalkContext::Keywords),
    }
}

/// analysis.go groupSymbols: union by owner and by authored source range.
pub(super) fn group_symbols(index: &mut [Occurrence]) {
    let mut owners: HashMap<(Option<IrRef>, Option<IrRef>, Kind), usize> = HashMap::new();
    let mut sources: HashMap<(RangeKey, Kind), usize> = HashMap::new();
    let mut parent = vec![0usize; index.len()];
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while i != parent[i] {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    for i in 0..index.len() {
        let o = &mut index[i];
        // Zero-width synthetic nodes have no authored spelling to link or edit.
        if o.glob || !o.rng.start.before(o.rng.end) {
            o.group = -1;
            continue;
        }
        parent[i] = i;
        let key = (o.field, o.edge, o.kind);
        if let Some(&prev) = owners.get(&key) {
            parent[i] = root(&mut parent, prev);
        } else if o.near.is_some() || o.sql_key.is_some() {
            // There is no authored declaration to rename with this use.
            o.group = -1;
            continue;
        } else {
            owners.insert(key, i);
        }
        // The same imported near value can resolve differently on two boards.
        // A sql-key member is joined onto the column, not declared by itself.
        if index[i].near.is_some() || index[i].sql_key.is_some() {
            continue;
        }
        let site = (range_key(&index[i].rng), index[i].kind);
        if let Some(&prev) = sources.get(&site) {
            let a = root(&mut parent, i);
            let b = root(&mut parent, prev);
            parent[a] = b;
        } else {
            sources.insert(site, i);
        }
    }
    for i in 0..index.len() {
        if index[i].group >= 0 {
            index[i].group = root(&mut parent, i) as isize;
        }
    }
}

impl Snapshot {
    /// analysis.go symbolAt.
    pub(super) fn symbol_at(&self, path: &str, pos: Position) -> Option<Symbol> {
        // An edge covers both its arrow and its endpoints. Never let that wider
        // range turn a parent selector or a glob into an editable symbol.
        if let Some(Child::Unquoted(last)) = node_path(&self.ast, pos).last() {
            let last = last.read();
            if last.scalar_string() == "_" || last.pattern.as_ref().is_some_and(|p| !p.is_empty()) {
                return None;
            }
        }
        let mut hit: Option<&Occurrence> = None;
        for o in &self.index {
            if o.near
                .as_ref()
                .is_some_and(|near| near.computed || near.no_hit)
            {
                continue;
            }
            if o.sql_key.as_ref().is_some_and(|key| key.computed) {
                continue;
            }
            if o.group < 0 || o.rng.path != path || !contains(&o.rng, pos) {
                continue;
            }
            let width = o.rng.end.byte - o.rng.start.byte;
            if hit.is_none_or(|hit| width < hit.rng.end.byte - hit.rng.start.byte) {
                hit = Some(o);
            }
        }
        let hit = hit?.clone();
        let mut symbol = Symbol {
            hit,
            occurrences: Vec::new(),
            fields: BTreeSet::new(),
        };
        let mut seen = HashSet::new();
        for o in &self.index {
            if o.group != symbol.hit.group {
                continue;
            }
            if let Some(field) = o.field {
                symbol.fields.insert(field);
            }
            if seen.insert(range_key(&o.rng)) {
                symbol.occurrences.push(o.clone());
            }
        }
        Some(symbol)
    }
}

// ---------------------------------------------------------------- requests

pub(super) struct Request<'a> {
    pub(super) uri: &'a str,
    pub(super) doc: &'a Document,
    pub(super) pos: Position,
    pub(super) markdown: bool,
    pub(super) document_changes: bool,
}

impl Documents {
    fn document_for_path(&self, path: &str) -> Option<(&String, &Document)> {
        self.0
            .iter()
            .find(|(_, doc)| doc.path.as_deref().and_then(Path::to_str) == Some(path))
    }

    /// links.go uriForPath.
    pub(super) fn uri_for_path(&self, uri: &str, doc: &Document, path: &str) -> String {
        if path == doc_path(doc) {
            return uri.to_owned();
        }
        if let Some((uri, _)) = self.document_for_path(path) {
            return uri.clone();
        }
        path_to_uri(path)
    }

    pub(super) fn overlay(&self) -> BTreeMap<PathBuf, Arc<str>> {
        self.0
            .values()
            .filter_map(|opened| Some((opened.path.clone()?, Arc::clone(&opened.text))))
            .rev()
            .collect()
    }

    fn read_overlay(&self, path: &str) -> Option<String> {
        let clean = clean_path(path);
        if let Some((_, doc)) = self.document_for_path(&clean) {
            return Some(doc.text.to_string());
        }
        std::fs::read_to_string(path).ok()
    }

    fn location(&self, request: &Request<'_>, range: &Range) -> Value {
        json!({
            "uri": self.uri_for_path(request.uri, request.doc, &range.path),
            "range": lsp_range(range.start, range.end),
        })
    }

    /// documentRequest after the syntax-only methods.
    pub(super) fn semantic(
        &self,
        method: &str,
        request: &Request<'_>,
        params: &super::color_presentation::Params<'_>,
    ) -> Result<Value, RpcError> {
        let mut analysis = Analysis::new(self);
        let doc = request.doc;
        let mut snap = analysis.analyze(doc);
        analysis.ensure_ir(doc, &mut snap);
        if method == "textDocument/rename" || method == "textDocument/references" {
            snap = analysis.workspace_snapshot(doc, &snap);
        }
        Ok(match method {
            "textDocument/definition" => analysis.definition(request, &snap),
            "textDocument/references" => {
                let include = params.include_declaration()?;
                analysis.references(request, &snap, include)
            }
            "textDocument/prepareRename" => prepare_rename(request, &snap),
            "textDocument/rename" => {
                let new_name = params.new_name()?;
                if snap.ir.is_none() {
                    return Ok(Value::Null);
                }
                analysis.rename(request, &snap, &new_name)?
            }
            "textDocument/hover" => analysis.symbol_hover(request, &snap),
            _ => return Err(rpc_error(-32601, "method not found")),
        })
    }
}

pub(super) fn make_hover(
    markdown: bool,
    name: &str,
    group: &str,
    text: &str,
    range: &Range,
) -> Value {
    let (kind, name) = if markdown {
        ("markdown", format!("**{name}**"))
    } else {
        ("plaintext", name.to_owned())
    };
    json!({
        "contents": { "kind": kind, "value": format!("{name} ({group})\n\n{text}") },
        "range": lsp_range(range.start, range.end),
    })
}

fn prepare_rename(request: &Request<'_>, snap: &Snapshot) -> Value {
    let Some(symbol) = snap.symbol_at(doc_path(request.doc), request.pos) else {
        return Value::Null;
    };
    if symbol.hit.kind != Kind::Object {
        return Value::Null;
    }
    let range = &symbol.hit.rng;
    json!({
        "range": lsp_range(range.start, range.end),
        "placeholder": symbol.hit.name.as_ref().map(scalar_text).unwrap_or_default(),
    })
}

fn scalar_value(arena: &ir::Arena, id: NodeId) -> Option<String> {
    let scalar = arena.primary(id)?;
    match arena.node(scalar) {
        ir::Node::Scalar(value) => Some(value.value.scalar_string()),
        _ => None,
    }
}

fn field_name(arena: &ir::Arena, id: NodeId) -> Option<StringBox> {
    match arena.node(id) {
        ir::Node::Field(field) => Some(field.name.clone()),
        _ => None,
    }
}

impl Analysis<'_> {
    /// hover.go symbolHover.
    fn symbol_hover(&self, request: &Request<'_>, snap: &Snapshot) -> Value {
        let Some(symbol) = snap.symbol_at(doc_path(request.doc), request.pos) else {
            return Value::Null;
        };
        let Some(field) = symbol.hit.field else {
            return Value::Null;
        };
        let arena = self.compiled(field.ir).arena();
        let id = field.node();
        let mut name = field_name(arena, id)
            .map(|name| name.scalar_string())
            .unwrap_or_default();
        let mut lines = Vec::new();
        let group = match symbol.hit.kind {
            Kind::Object => {
                let mut label = name.clone();
                if let Some(value) = scalar_value(arena, id) {
                    label = value;
                }
                let map = arena.map(id);
                if let Some(attr) =
                    map.and_then(|map| arena.get_field(map, &[flat_unquoted("label")]))
                    && let Some(value) = scalar_value(arena, attr)
                {
                    label = value;
                }
                name = shape_path(arena, id);
                lines.push(format!("label: {label}"));
                if let Some(shape) =
                    map.and_then(|map| arena.get_field(map, &[flat_unquoted("shape")]))
                    && let Some(value) = scalar_value(arena, shape)
                {
                    lines.push(format!("shape: {value}"));
                }
                "shape"
            }
            Kind::Class => "class",
            Kind::Variable => {
                if let Some(value) = scalar_value(arena, id) {
                    lines.push(format!("value: {value}"));
                }
                "variable"
            }
            Kind::Board => "board",
            _ => return Value::Null,
        };
        let count = symbol.occurrences.len();
        lines.push(if count == 1 {
            "1 reference".to_owned()
        } else {
            format!("{count} references")
        });
        make_hover(
            request.markdown,
            &name,
            group,
            &lines.join("\n"),
            &symbol.hit.rng,
        )
    }

    // ------------------------------------------------------------ navigation

    /// navigation.go definition.
    fn definition(&mut self, request: &Request<'_>, snap: &Snapshot) -> Value {
        let nodes = node_path(&snap.ast, request.pos);
        let mut key: Option<Shared<ast::Key>> = None;
        let mut sub: Option<Shared<ast::Substitution>> = None;
        for node in &nodes {
            match node {
                Child::Import(import) => {
                    return self
                        .docs
                        .import_location(request.doc, request.uri, &import.read())
                        .unwrap_or(Value::Null);
                }
                Child::Key(k) => key = Some(k.clone()),
                Child::Substitution(s) => sub = Some(s.clone()),
                _ => {}
            }
        }
        let Some(ir) = snap.ir else {
            return Value::Null;
        };
        if let Some(class) = key
            .as_ref()
            .and_then(|key| class_at(&key.read(), request.pos))
        {
            let parts = vec![
                flat_unquoted("classes"),
                ast::raw_string_box(scalar_text(&class), true),
            ];
            return self.declaration(request, snap, ir, &nodes, &parts);
        }
        if sub.is_none()
            && let Some(key) = &key
        {
            // An interpolated string's range can end before its substitution.
            walk(&Child::Key(key.clone()), &mut |node| match node {
                Child::Map(_) => false,
                Child::Substitution(s) => {
                    if contains(&s.read().range, request.pos) {
                        sub = Some(s.clone());
                    }
                    sub.is_none()
                }
                _ => sub.is_none(),
            });
        }
        if let Some(sub) = sub.filter(|sub| sub.read().path.as_ref().is_some_and(|p| !p.is_empty()))
        {
            let arena = self.compiled(ir).arena();
            let root = self.compiled(ir).root;
            let board = board_at(arena, root, &nodes);
            let field = key.as_ref().and_then(|key| {
                super::variables::variable_at(snap, arena, ir, board, &key.read(), &sub.read())
            });
            return self.field_declaration(request, snap, ir, board, field);
        }
        let Some(symbol) = snap.symbol_at(doc_path(request.doc), request.pos) else {
            return Value::Null;
        };
        if symbol.hit.kind == Kind::Keyword || symbol.occurrences.is_empty() {
            return Value::Null;
        }
        self.docs.location(request, &symbol.occurrences[0].rng)
    }

    fn declaration(
        &self,
        request: &Request<'_>,
        snap: &Snapshot,
        ir: usize,
        nodes: &[Child],
        path: &[StringBox],
    ) -> Value {
        let compiled = self.compiled(ir);
        let arena = compiled.arena();
        let mut board = board_at(arena, compiled.root, nodes);
        let mut field = arena.get_field(board, path);
        if field.is_none() && board != compiled.root {
            board = compiled.root;
            field = arena.get_field(board, path);
        }
        self.field_declaration(request, snap, ir, board, field)
    }

    fn field_declaration(
        &self,
        request: &Request<'_>,
        snap: &Snapshot,
        ir: usize,
        board: NodeId,
        field: Option<NodeId>,
    ) -> Value {
        let compiled = self.compiled(ir);
        let arena = compiled.arena();
        let Some(ir::Node::Field(field)) = field.map(|field| arena.node(field)) else {
            return Value::Null;
        };
        let references = field.references.clone().unwrap_or_default();
        // A board-local override retains its inherited references. Prefer the
        // first declaration on this board, falling back to the inherited one.
        let mut first = None;
        for reference in &references {
            let reference = reference.read();
            if reference.due_to_glob || reference.due_to_lazy_glob {
                continue;
            }
            let Some(name) = reference.ast().filter(is_string) else {
                continue;
            };
            let range = name.range();
            let location = self.docs.location(request, &range);
            if first.is_none() {
                first = Some(location.clone());
            }
            if board == compiled.root || references.len() == 1 {
                return location;
            }
            if range.path == doc_path(request.doc)
                && board_at(
                    arena,
                    compiled.root,
                    &node_path(&snap.ast, Position::from_source(range.start)),
                ) == board
            {
                return location;
            }
        }
        first.unwrap_or(Value::Null)
    }

    fn references(&mut self, request: &Request<'_>, snap: &Snapshot, include: bool) -> Value {
        if snap.ir.is_none() {
            return Value::Null;
        }
        let Some(symbol) = snap.symbol_at(doc_path(request.doc), request.pos) else {
            return json!([]);
        };
        if symbol.hit.kind == Kind::Keyword {
            return json!([]);
        }
        Value::Array(
            symbol
                .occurrences
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != 0 || include)
                .map(|(_, o)| self.docs.location(request, &o.rng))
                .collect(),
        )
    }

    /// navigation.go rename.
    fn rename(
        &mut self,
        request: &Request<'_>,
        snap: &Snapshot,
        new_name: &str,
    ) -> Result<Value, RpcError> {
        let rename_error = |message: String| rpc_error(-32803, message);
        let symbol = snap
            .symbol_at(doc_path(request.doc), request.pos)
            .filter(|symbol| symbol.hit.kind == Kind::Object)
            .ok_or_else(|| rename_error("only shapes can be renamed".into()))?;
        if new_name.is_empty() || new_name.contains(['\r', '\n']) {
            return Err(rename_error("invalid name".into()));
        }
        for use_ in &symbol.occurrences {
            if let Some(root) = snap
                .unresolved
                .get(&use_.rng.path)
                .filter(|root| !root.is_empty())
            {
                return Err(rename_error(format!("cannot resolve references in {root}")));
            }
            if use_.near.as_ref().is_some_and(|near| near.computed) {
                return Err(rename_error(
                    "cannot rename this shape because a near value referring to it is computed"
                        .into(),
                ));
            }
            if use_.sql_key.as_ref().is_some_and(|key| key.computed) {
                return Err(rename_error(
                    "cannot rename this column because its composite primary key is computed or shared"
                        .into(),
                ));
            }
        }
        if near::shared_near_target(snap, &symbol) {
            return Err(rename_error(
                "a shared near value refers to different shapes on different boards".into(),
            ));
        }
        if sqlkey::shared_sql_key(snap, &symbol) {
            return Err(rename_error(
                "a shared composite primary key refers to different columns".into(),
            ));
        }
        if let Some(reason) =
            super::renamecheck::rename_conflict(self, request, snap, &symbol, new_name)
        {
            return Err(rename_error(reason));
        }
        for owner in &symbol.fields {
            let arena = self.compiled(owner.ir).arena();
            let Some(parent) = arena
                .parent(owner.node())
                .filter(|parent| matches!(arena.node(*parent), ir::Node::Map(_)))
            else {
                return Err(rename_error(
                    "cannot resolve the containing map for this shape".into(),
                ));
            };
            let ir::Node::Map(map) = arena.node(parent) else {
                unreachable!()
            };
            for sibling in map.fields.iter().flatten() {
                if *sibling == owner.node() {
                    continue;
                }
                let Some(name) = field_name(arena, *sibling).filter(|name| name.unbox().is_some())
                else {
                    continue;
                };
                if ir::equal_fold(name.scalar_string().as_bytes(), new_name.as_bytes()) {
                    return Err(rename_error(format!(
                        "{} already exists in this container",
                        d2_rs_core::quote_go_bytes(new_name.as_bytes())
                    )));
                }
            }
        }

        let lowered = ir::go_lowercase_text(new_name);
        let name = if ast::keywords::is_reserved_keyword(&lowered)
            || new_name == "_"
            || ir::equal_fold(new_name.as_bytes(), b"null")
        {
            // A bare underscore selects a parent. The formatter canonicalizes
            // an unquoted null to lowercase, even when used as a shape name.
            flat_double_quoted(new_name)
        } else {
            ast::raw_string_box(new_name, true)
        };
        // Format a key path to use key escaping rules for literal dollars.
        let replacement = format_key_path(vec![name.clone()]);
        let mut changes: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for o in &symbol.occurrences {
            let uri = self
                .docs
                .uri_for_path(request.uri, request.doc, &o.rng.path);
            let change = if o.sql_key.is_some() {
                json!({
                    "range": lsp_range(o.rng.start, o.rng.end),
                    "newText": sqlkey::sql_key_rename(new_name),
                })
            } else {
                match &o.near {
                    Some(near) => near.rename(&name),
                    None => json!({
                        "range": lsp_range(o.rng.start, o.rng.end),
                        "newText": replacement,
                    }),
                }
            };
            changes.entry(uri).or_default().push(change);
        }
        if !request.document_changes {
            return Ok(json!({ "changes": changes }));
        }
        Ok(json!({
            "documentChanges": changes
                .into_iter()
                .map(|(uri, edits)| {
                    let version = self.docs.0.get(&uri).map(|open| open.version);
                    json!({ "textDocument": { "uri": uri, "version": version }, "edits": edits })
                })
                .collect::<Vec<_>>(),
        }))
    }
}

/// navigation.go classAt.
fn class_at(key: &ast::Key, pos: Position) -> Option<Child> {
    let path = attribute_path(key)?;
    let path = path.read();
    let last = path_parts(&path).last()?.clone()?;
    if box_keyword(&last) != "class" {
        return None;
    }
    if let Some(value) = key
        .primary
        .unbox()
        .filter(|value| contains(&value.range(), pos))
    {
        return Some(value);
    }
    if let Some(value) = key
        .value
        .scalar_box()
        .unbox()
        .filter(|value| contains(&value.range(), pos))
    {
        return Some(value);
    }
    if let Some(array) = &key.value.array {
        for item in array.read().nodes.iter().flat_map(ast::SharedSlice::iter) {
            let Some(value) = item.read().unbox() else {
                continue;
            };
            if matches!(
                value,
                Child::Null(_)
                    | Child::Boolean(_)
                    | Child::Number(_)
                    | Child::Unquoted(_)
                    | Child::DoubleQuoted(_)
                    | Child::SingleQuoted(_)
                    | Child::Block(_)
            ) && contains(&value.range(), pos)
            {
                return Some(value);
            }
        }
    }
    None
}

/// navigation.go boardAt: walk board kind and name pairs under the cursor.
pub(super) fn board_at(arena: &ir::Arena, root: NodeId, nodes: &[Child]) -> NodeId {
    let mut board = root;
    let mut kind: Option<StringBox> = None;
    for node in nodes {
        let Child::Key(key) = node else {
            continue;
        };
        let Some(path) = key.read().key.clone() else {
            continue;
        };
        for part in path_parts(&path.read()) {
            let Some(name) = part.filter(|part| part.unbox().is_some()) else {
                return board;
            };
            let Some(board_kind) = kind.take() else {
                if !ast::keywords::BOARD_KEYWORDS.contains(&box_keyword(&name).as_str()) {
                    return board;
                }
                kind = Some(name);
                continue;
            };
            let Some(child) = arena
                .get_field(board, &[board_kind, name])
                .and_then(|child| arena.map(child))
            else {
                return board;
            };
            board = child;
        }
    }
    board
}

/// hover.go shapePath.
fn shape_path(arena: &ir::Arena, mut field: NodeId) -> String {
    let mut path = Vec::new();
    loop {
        if let Some(name) = field_name(arena, field) {
            path.push(name);
        }
        let Some(map) = arena
            .parent(field)
            .filter(|map| matches!(arena.node(*map), ir::Node::Map(_)))
        else {
            break;
        };
        if arena.root(map) || !arena.board_kind(map).is_empty() {
            break;
        }
        let Some(parent) = arena
            .parent(map)
            .filter(|parent| matches!(arena.node(*parent), ir::Node::Field(_)))
        else {
            break;
        };
        field = parent;
    }
    path.reverse();
    String::from_utf8_lossy(&format::format_key_path(&path)).into_owned()
}

impl Snapshot {
    pub(super) fn imports(&self) -> impl Iterator<Item = &String> {
        self.imports.iter().flatten()
    }

    pub(super) fn parse_only(ast: Rc<ast::Map>, parse_failed: bool) -> Self {
        Self {
            ast,
            parse_failed,
            attempted: false,
            ir: None,
            index: Vec::new(),
            imports: None,
            unresolved: BTreeMap::new(),
        }
    }
}
