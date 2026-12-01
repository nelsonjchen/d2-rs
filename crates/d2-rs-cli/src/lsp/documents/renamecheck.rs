// SPDX-License-Identifier: MPL-2.0
//! Rename safety checks from D2 v0.10.0 d2lsp/lspserver/renamecheck.go.

use super::semantic::{
    Analysis, IrRef, Kind, RangeKey, Request, Snapshot, Symbol, doc_path, node_path, path_parts,
    range_key, scalar_text, string_box, walk,
};
use super::{Document, Documents, MAX_DOCUMENT, Position, import_path};
use d2_rs_core::ast::{self, Child, Node as _, Shared, StringBox};
use d2_rs_core::ir;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::Path;
use std::rc::Rc;

fn fold_eq(a: &str, b: &str) -> bool {
    ir::equal_fold(a.as_bytes(), b.as_bytes())
}

impl Documents {
    /// documents.go conflictingBuffer.
    fn conflicting_buffer(&self, paths: &BTreeSet<String>) -> Option<String> {
        let mut texts: HashMap<&str, &str> = HashMap::new();
        for doc in self.0.values() {
            let Some(path) = doc.path.as_deref().and_then(Path::to_str) else {
                continue;
            };
            if !paths.contains(path) {
                continue;
            }
            if let Some(text) = texts.get(path) {
                if *text != &*doc.text {
                    return Some(path.to_owned());
                }
            }
            texts.insert(path, &doc.text);
        }
        None
    }
}

struct RenameFile {
    doc: Document,
    snap: Snapshot,
}

/// A compiled IR deliberately omits deleted and suspended fields. Selective
/// imports also retain the selected value without a field reference for the
/// selector. Do not send partial edits when such a spelling can bind the name.
pub(super) fn rename_conflict(
    analysis: &mut Analysis<'_>,
    request: &Request<'_>,
    snap: &Snapshot,
    symbol: &Symbol,
    new_name: &str,
) -> Option<String> {
    let mut authored: HashSet<RangeKey> = HashSet::new();
    let mut edited_paths = BTreeSet::new();
    for o in &symbol.occurrences {
        authored.insert(range_key(&o.rng));
        if o.near.is_none()
            && o.sql_key.is_none()
            && let Some(name) = &o.name
        {
            authored.insert(range_key(&name.range()));
        }
        edited_paths.insert(o.rng.path.clone());
    }
    if let Some(path) = analysis.docs.conflicting_buffer(&edited_paths) {
        return Some(format!(
            "{path} is open in multiple buffers with different contents"
        ));
    }
    let old_name = symbol
        .hit
        .name
        .as_ref()
        .map(scalar_text)
        .unwrap_or_default();
    let mut ancestor_fields: HashSet<IrRef> = HashSet::new();
    let mut owner_maps: HashSet<IrRef> = HashSet::new();
    for field in &symbol.fields {
        let arena = analysis.compiled(field.ir).arena();
        if let Some(map) = arena.parent_map(field.node()) {
            owner_maps.insert(IrRef {
                ir: field.ir,
                id: map.0,
            });
        }
        let mut parent = arena.parent_field(field.node());
        while let Some(id) = parent {
            ancestor_fields.insert(IrRef {
                ir: field.ir,
                id: id.0,
            });
            parent = arena.parent_field(id);
        }
    }
    let mut ancestor_groups: HashSet<isize> = HashSet::new();
    let mut indexed: HashMap<RangeKey, isize> = HashMap::new();
    for o in &snap.index {
        if let Some(near) = &o.near
            && near
                .constant_scope
                .is_some_and(|scope| owner_maps.contains(&scope))
            && fold_eq(
                &o.name.as_ref().map(scalar_text).unwrap_or_default(),
                new_name,
            )
        {
            // This placement currently resolves to a constant. A renamed sibling
            // in the same board could turn it into an object-relative placement.
            return Some("the new name would capture a near placement constant".into());
        }
        if o.group < 0 {
            continue;
        }
        if o.kind != Kind::Object && authored.contains(&range_key(&o.rng)) {
            return Some(
                "this shape shares its declaration with a different kind of symbol".into(),
            );
        }
        if o.kind == Kind::Object && o.near.is_none() && o.sql_key.is_none() {
            if let Some(name) = &o.name {
                indexed.insert(range_key(&name.range()), o.group);
            }
            if o.field
                .is_some_and(|field| ancestor_fields.contains(&field))
            {
                ancestor_groups.insert(o.group);
            }
        }
    }

    // Resolve a selective import against its own file. Its target may be a
    // shape re-exported from another file through a chain of spread imports.
    let path = doc_path(request.doc).to_owned();
    let mut files: BTreeMap<String, RenameFile> = BTreeMap::new();
    files.insert(
        path.clone(),
        RenameFile {
            doc: request.doc.clone(),
            snap: snap.clone(),
        },
    );
    for import in snap.imports() {
        if *import == path {
            continue;
        }
        match rename_file(analysis, import) {
            Err(reason) => return Some(reason),
            Ok(Some(file)) => {
                files.insert(import.clone(), file);
            }
            Ok(None) => {}
        }
    }
    let paths = files.keys().cloned().collect::<Vec<_>>();
    for file_path in paths {
        let root = Rc::clone(&files[&file_path].snap.ast);
        let mut nodes = Vec::new();
        for child in root.children() {
            walk(&child, &mut |node| {
                if matches!(node, Child::Import(_) | Child::Key(_)) {
                    nodes.push(node.clone());
                }
                true
            });
        }
        for node in nodes {
            let reason = match &node {
                Child::Import(import) => {
                    let import = import.read();
                    if import.path.as_ref().is_some_and(|path| path.len() > 1) {
                        let names = import.ida().unwrap_or_default();
                        let target = import_path(&file_path, &import);
                        drop(import);
                        selective_import_conflict(
                            analysis,
                            target.and_then(|target| files.get_mut(&target)),
                            &names,
                            &old_name,
                            &authored,
                        )
                    } else {
                        None
                    }
                }
                Child::Key(key) => removed_field_conflict(
                    &root,
                    key,
                    &old_name,
                    new_name,
                    &indexed,
                    &ancestor_groups,
                )
                .then(|| {
                    "a removed or suspended reference with this name cannot be resolved".into()
                }),
                _ => None,
            };
            if reason.is_some() {
                return reason;
            }
        }
    }
    None
}

fn selective_import_conflict(
    analysis: &mut Analysis<'_>,
    target: Option<&mut RenameFile>,
    names: &[Option<Child>],
    old_name: &str,
    authored: &HashSet<RangeKey>,
) -> Option<String> {
    let target = target?;
    for (i, part) in names.iter().enumerate() {
        if !fold_eq(
            &part.as_ref().map(scalar_text).unwrap_or_default(),
            old_name,
        ) {
            continue;
        }
        analysis.ensure_ir(&target.doc, &mut target.snap);
        let Some(ir) = target.snap.ir else {
            return Some("cannot resolve a selective import using this name".into());
        };
        let compiled = analysis.compiled(ir);
        let arena = compiled.arena();
        let path = names[..=i]
            .iter()
            .map(|name| name.as_ref().map(string_box).unwrap_or_default())
            .collect::<Vec<StringBox>>();
        let Some(selected) = arena.get_field(compiled.root, &path) else {
            continue;
        };
        let ir::Node::Field(selected) = arena.node(selected) else {
            continue;
        };
        for reference in selected.references.iter().flatten() {
            if let Some(node) = reference.read().ast()
                && authored.contains(&range_key(&node.range()))
            {
                return Some("a selective import uses this shape name".into());
            }
        }
    }
    None
}

fn removed_field_conflict(
    root: &ast::Map,
    key: &Shared<ast::Key>,
    old_name: &str,
    new_name: &str,
    indexed: &HashMap<RangeKey, isize>,
    ancestors: &HashSet<isize>,
) -> bool {
    let k = key.read();
    if k.value.null.is_none()
        && k.primary.null.is_none()
        && k.value.suspension.is_none()
        && k.primary.suspension.is_none()
    {
        return false;
    }
    // The IR can discard the endpoints along with a removed edge. Its shared
    // prefix and each endpoint are shape paths, just like a removed field.
    let conflicts = |path: Option<&Shared<ast::KeyPath>>, shared: Option<&Shared<ast::KeyPath>>| {
        let Some(path) = path else {
            return false;
        };
        let parts = path_parts(&path.read());
        for (i, part) in parts.iter().enumerate() {
            let Some(name) = part.as_ref().and_then(StringBox::unbox) else {
                continue;
            };
            if indexed.contains_key(&range_key(&name.range())) {
                continue;
            }
            let text = scalar_text(&name);
            if fold_eq(&text, old_name) || fold_eq(&text, new_name) {
                let mut prefix = shared
                    .map(|shared| path_parts(&shared.read()))
                    .unwrap_or_default();
                prefix.extend(parts[..i].iter().cloned());
                let (scope, known) = removal_scope(root, key, &prefix, indexed);
                if !known || ancestors.contains(&scope) {
                    return true;
                }
            }
        }
        false
    };
    if conflicts(k.key.as_ref(), None) {
        return true;
    }
    for edge in k.edges.iter().flat_map(ast::SharedSlice::iter) {
        let Some(edge) = edge.read().clone() else {
            continue;
        };
        let edge = edge.read();
        if conflicts(edge.src.as_ref(), k.key.as_ref())
            || conflicts(edge.dst.as_ref(), k.key.as_ref())
        {
            return true;
        }
    }
    false
}

/// A surviving authored prefix identifies the container even after the IR has
/// discarded the last component.
fn removal_scope(
    root: &ast::Map,
    key: &Shared<ast::Key>,
    prefix: &[Option<StringBox>],
    indexed: &HashMap<RangeKey, isize>,
) -> (isize, bool) {
    let start = key.read().range.start;
    let (mut group, mut known) = (0, false);
    for node in node_path(root, Position::from_source(start)) {
        let Child::Key(k) = node else {
            continue;
        };
        let same = k.ptr_eq(key);
        let path = if same {
            prefix.to_vec()
        } else {
            k.read()
                .key
                .as_ref()
                .map(|path| path_parts(&path.read()))
                .unwrap_or_default()
        };
        for part in path {
            let Some(name) = part.as_ref().and_then(StringBox::unbox) else {
                return (0, false);
            };
            if let Some(g) = indexed.get(&range_key(&name.range())) {
                (group, known) = (*g, true);
            } else {
                known = false;
            }
        }
        if same {
            break;
        }
    }
    (group, known)
}

fn rename_file(analysis: &Analysis<'_>, path: &str) -> Result<Option<RenameFile>, String> {
    if let Some((_, doc)) = analysis
        .docs
        .0
        .iter()
        .find(|(_, doc)| doc.path.as_deref().and_then(Path::to_str) == Some(path))
    {
        if doc.text.len() > MAX_DOCUMENT {
            return Err(format!("cannot check rename in oversized file {path}"));
        }
        return Ok(Some(RenameFile {
            doc: doc.clone(),
            snap: analysis.analyze(doc),
        }));
    }
    let Ok(file) = std::fs::File::open(path) else {
        return Ok(None); // unresolved import in a partial document
    };
    let mut data = Vec::new();
    if file
        .take(MAX_DOCUMENT as u64 + 1)
        .read_to_end(&mut data)
        .is_err()
        || data.len() > MAX_DOCUMENT
    {
        return Err(format!("cannot check rename in imported file {path}"));
    }
    let doc = Document::closed(path, String::from_utf8_lossy(&data).into_owned());
    let parsed = doc.parse(true);
    let failed = parsed.error.is_some();
    Ok(Some(RenameFile {
        snap: Snapshot::parse_only(Rc::new(parsed.map), failed),
        doc,
    }))
}
