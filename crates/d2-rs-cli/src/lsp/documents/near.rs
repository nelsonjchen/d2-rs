// SPDX-License-Identifier: MPL-2.0
//! Placement references from D2 v0.10.0 d2lsp/lspserver/{near,nearvalue}.go.

use super::semantic::{
    Analysis, IrRef, Kind, Occurrence, Snapshot, Symbol, is_string, keyword, path_parts, range_key,
    scalar_text, unquoted_underscore,
};
use super::{Document, lsp_range};
use d2_rs_core::ast::{self, Child, KeyPath, Node as _, Position, Range, Shared, StringBox};
use d2_rs_core::ir::{self, NodeId};
use d2_rs_language::format;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

/// A near value is a scalar containing a second layer of D2 syntax, an
/// absolute key path. Re-encode both layers so a literal dot stays in its name.
pub(super) struct NearRef {
    pub(super) constant_scope: Option<IrRef>,
    pub(super) value: Range,
    key: KeyPath,
    pub(super) part: usize,
    pub(super) computed: bool,
    pub(super) no_hit: bool,
}

impl NearRef {
    pub(super) fn rename(&self, name: &StringBox) -> Value {
        let key = self.key.clone();
        if let Some(slot) = key.path.as_ref().and_then(|path| path.get(self.part)) {
            *slot.write() = Some(Shared::new(name.clone()));
        }
        let formatted = format::format(&Child::KeyPath(Shared::new(key)));
        let value = ast::raw_string_box(String::from_utf8_lossy(&formatted).into_owned(), false);
        let text = value
            .unbox()
            .map(|node| String::from_utf8_lossy(&format::format(&node)).into_owned())
            .unwrap_or_default();
        json!({ "range": lsp_range(self.value.start, self.value.end), "newText": text })
    }
}

pub(super) struct NearValue {
    scalar: Child,
    resolved: String,
    computed: bool,
    source: Range,
}

/// nearvalue.go nearValueAt.
pub(super) fn near_value_at(
    arena: &ir::Arena,
    field: NodeId,
    reference: &Shared<ir::FieldReference>,
) -> Option<NearValue> {
    let key = reference.read().context.as_ref()?.read().key.clone()?;
    let key = key.read();
    let scalar = key
        .primary
        .unbox()
        .or_else(|| key.value.scalar_box().unbox())?;
    let parts = match &scalar {
        Child::Unquoted(value) => value.read().value.clone(),
        Child::DoubleQuoted(value) => value.read().value.clone(),
        _ => None,
    };
    let parts = parts
        .map(|parts| parts.iter().collect::<Vec<_>>())
        .unwrap_or_default();
    let computed = !parts.is_empty() && (parts.len() != 1 || parts[0].read().raw_string.is_none());
    if !computed {
        return Some(NearValue {
            resolved: scalar_text(&scalar),
            source: scalar.range(),
            scalar,
            computed: false,
        });
    }
    let ir::Node::Field(node) = arena.node(field) else {
        return None;
    };
    let primary = arena.primary(field)?;
    if !node
        .last_primary_ref()
        .is_some_and(|last| last.ptr_eq(reference))
    {
        return None;
    }
    let mut source = scalar.range();
    // A string wrapper can end before the substitution it contains. For a
    // scalar assignment the enclosing key records the end of the expression.
    if key
        .value
        .scalar_box()
        .unbox()
        .is_some_and(|value| value.ptr_eq(&scalar))
    {
        source.end = key.range.end;
    }
    let ir::Node::Scalar(value) = arena.node(primary) else {
        return None;
    };
    Some(NearValue {
        resolved: value.value.scalar_string(),
        scalar,
        computed: true,
        source,
    })
}

fn field_keyword(arena: &ir::Arena, field: NodeId) -> String {
    match arena.node(field) {
        ir::Node::Field(field) => field.name.unbox().map(|n| keyword(&n)).unwrap_or_default(),
        _ => String::new(),
    }
}

/// near.go nearOccurrences.
pub(super) fn near_occurrences(
    analysis: &Analysis<'_>,
    doc: &Document,
    arena: &ir::Arena,
    ir_index: usize,
    near: NodeId,
    value: NearValue,
    lines: &mut HashMap<String, Vec<String>>,
) -> Vec<Occurrence> {
    let Ok(path) = d2_rs_language::parse_key(value.resolved.as_bytes()) else {
        return Vec::new();
    };
    let Some(board) = arena.parent_board(near) else {
        return Vec::new();
    };
    let mut map = arena.map(board);
    let scalar = &value.scalar;
    let mut range = value.source.clone();
    if is_string(scalar) && !value.computed {
        range = analysis.field_range(doc, scalar, lines);
    }
    let spans = if value.computed {
        Vec::new()
    } else {
        near_part_ranges(analysis, doc, scalar, &range, &path, lines)
    };
    let parts = path_parts(&path);
    let mut out = Vec::new();
    for (i, part) in parts.iter().enumerate() {
        let Some(name_box) = part.as_ref() else {
            return Vec::new();
        };
        let Some(name) = name_box.unbox() else {
            return Vec::new();
        };
        if unquoted_underscore(&name) {
            return Vec::new();
        }
        let field = map.and_then(|map| arena.get_field(map, std::slice::from_ref(name_box)));
        // NearTarget accepts a trailing property (e.g. box.label) as its
        // container. Board words may also name real children below a shape.
        let word = keyword(&name);
        if i == parts.len() - 1
            && !word.is_empty()
            && word != "style"
            && field.is_none_or(|field| !field_keyword(arena, field).is_empty())
        {
            break;
        }
        let Some(field) = field.filter(|field| field_keyword(arena, *field).is_empty()) else {
            // Keep track of literal placement constants for sharedNearTarget.
            let first = parts[0]
                .as_ref()
                .map(StringBox::scalar_string)
                .unwrap_or_default();
            if ast::keywords::NEAR_CONSTANTS.contains(&first.as_str()) {
                return vec![Occurrence {
                    rng: range.clone(),
                    field: None,
                    edge: None,
                    kind: Kind::Object,
                    glob: false,
                    name: Some(name),
                    group: 0,
                    near: Some(Rc::new(NearRef {
                        constant_scope: map.map(|id| IrRef {
                            ir: ir_index,
                            id: id.0,
                        }),
                        value: range,
                        key: path,
                        part: 0,
                        computed: false,
                        no_hit: false,
                    })),
                    sql_key: None,
                }];
            }
            return Vec::new();
        };
        out.push(Occurrence {
            rng: spans.get(i).cloned().unwrap_or_else(|| range.clone()),
            field: Some(IrRef {
                ir: ir_index,
                id: field.0,
            }),
            edge: None,
            kind: Kind::Object,
            glob: false,
            name: Some(name),
            group: 0,
            near: Some(Rc::new(NearRef {
                constant_scope: None,
                value: range.clone(),
                key: path.clone(),
                part: i,
                computed: value.computed,
                no_hit: spans.is_empty() && parts.len() > 1,
            })),
            sql_key: None,
        });
        map = arena.map(field);
    }
    out
}

struct Cursor {
    raw: String,
    start: Position,
    quote: char,
    offset: usize,
}

impl Cursor {
    fn skip_fold(&mut self) -> bool {
        if self.quote == '|' || !self.raw.starts_with("\\\n") {
            return false;
        }
        let old_len = self.raw.len();
        let mut rest = self.raw[2..].to_owned();
        if self.quote == '\0' {
            rest = rest.trim_start_matches(char::is_whitespace).to_owned();
        }
        let consumed = self.raw[..old_len - rest.len()].to_owned();
        self.start = self.start.advance_string(&consumed, true);
        self.raw = rest;
        true
    }

    fn advance_to(&mut self, target: usize) -> Position {
        while !self.raw.is_empty() && self.offset < target {
            if self.skip_fold() {
                continue;
            }
            let mut chars = self.raw.chars();
            let mut ch = chars.next().unwrap();
            self.raw = chars.as_str().to_owned();
            self.start = self.start.advance(ch, true);
            if self.quote == '\'' && ch == '\'' && self.raw.starts_with('\'') {
                self.raw.remove(0);
                self.start = self.start.advance(ch, true);
            } else if self.quote != '\'' && self.quote != '|' && ch == '\\' && !self.raw.is_empty()
            {
                let next = self.raw.chars().next().unwrap();
                self.raw = self.raw[next.len_utf8()..].to_owned();
                self.start = self.start.advance(next, true);
                ch = decode_escape(next);
            }
            self.offset += ch.len_utf8();
        }
        self.start
    }
}

fn decode_escape(r: char) -> char {
    match r {
        'a' => '\u{7}',
        'b' => '\u{8}',
        'f' => '\u{c}',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\u{b}',
        _ => r,
    }
}

/// near.go nearPartRanges: ParseKey offsets, translated past quotes and escapes.
fn near_part_ranges(
    analysis: &Analysis<'_>,
    doc: &Document,
    scalar: &Child,
    range: &Range,
    key: &KeyPath,
    lines: &mut HashMap<String, Vec<String>>,
) -> Vec<Range> {
    let parts = path_parts(key);
    if parts.len() == 1 {
        return vec![range.clone()];
    }
    let single_raw = |value: &Option<ast::SharedSlice<ast::InterpolationBox>>| {
        let parts = value.as_ref().filter(|parts| parts.len() == 1)?;
        let raw = parts.get(0)?.read().raw_string.clone()?;
        Some(raw.read().clone())
    };
    let (mut raw, quote) = match scalar {
        Child::Unquoted(value) => match single_raw(&value.read().value) {
            Some(raw) => (raw, '\0'),
            None => return Vec::new(),
        },
        Child::DoubleQuoted(value) => match single_raw(&value.read().value) {
            Some(raw) => (raw, '"'),
            None => return Vec::new(),
        },
        Child::SingleQuoted(value) => (value.read().value.to_text().replace('\'', "''"), '\''),
        Child::Block(_) => (String::new(), '|'),
        _ => return Vec::new(),
    };
    let mut start = range.start;
    let text = scalar_text(scalar);
    // A folded string loses line continuations in its AST. Block strings
    // also shed their fence and indentation. Recover their physical positions.
    if !range.one_line() || quote == '|' {
        raw = literal_source(analysis.source_lines(doc, &range.path, lines), range);
        if raw.is_empty() {
            return Vec::new();
        }
        if quote == '|' {
            let Some(header) = raw.find(char::is_whitespace) else {
                return Vec::new();
            };
            let Child::Block(block) = scalar else {
                unreachable!()
            };
            let suffix = format!("{}|", block.read().quote);
            let body = raw[header..]
                .strip_suffix(&suffix)
                .unwrap_or(&raw[header..]);
            let Some(i) = body.find(&text) else {
                return Vec::new();
            };
            start = start.advance_string(&raw[..header + i], true);
            raw = text.clone();
        } else if quote != '\0' {
            if let Some(rest) = raw.strip_prefix(quote) {
                raw = rest.to_owned();
            }
        }
    }
    if quote != '\0' && quote != '|' {
        start = start.advance(quote, true);
    }
    let mut cursor = Cursor {
        raw,
        start,
        quote,
        offset: 0,
    };
    let mut ranges = Vec::with_capacity(parts.len());
    for part in &parts {
        let Some(name) = part.as_ref().and_then(StringBox::unbox) else {
            return Vec::new();
        };
        let part_range = name.range();
        // As in fieldRange, a final escape operand can fall just outside an
        // unquoted element's reported range.
        let mut end = part_range.end.byte as usize;
        if let Child::Unquoted(value) = &name
            && let Some(spelling) = single_raw(&value.read().value)
        {
            let begin = part_range.start.byte as usize;
            if text
                .get(begin..)
                .is_some_and(|rest| rest.starts_with(&spelling))
            {
                end = end.max(begin + spelling.len());
            }
        }
        cursor.advance_to(part_range.start.byte as usize);
        while cursor.skip_fold() {}
        let begin = cursor.start;
        let finish = cursor.advance_to(end);
        ranges.push(Range {
            path: range.path.clone(),
            start: begin,
            end: finish,
        });
    }
    ranges
}

fn literal_source(lines: &[String], range: &Range) -> String {
    let (start, end) = (range.start.line, range.end.line);
    if start < 0 || end >= lines.len() as i64 || start > end {
        return String::new();
    }
    let byte_at = |line: &str, mut column: i64| {
        for (i, ch) in line.char_indices() {
            if column <= 0 {
                return i;
            }
            column -= ch.len_utf16() as i64;
        }
        line.len()
    };
    let mut parts = lines[start as usize..=end as usize].to_vec();
    let last = parts.len() - 1;
    let cut = byte_at(&parts[last], range.end.column);
    parts[last].truncate(cut);
    let cut = byte_at(&parts[0], range.start.column);
    parts[0] = parts[0][cut..].to_owned();
    parts.join("\n")
}

/// near.go sharedNearTarget: an imported placement can bind to unrelated
/// declarations in different boards.
pub(super) fn shared_near_target(snap: &Snapshot, symbol: &Symbol) -> bool {
    let uses: HashSet<_> = symbol
        .occurrences
        .iter()
        .filter_map(|o| o.near.as_ref())
        .map(|near| (range_key(&near.value), near.part))
        .collect();
    !uses.is_empty()
        && snap.index.iter().any(|o| {
            o.near.as_ref().is_some_and(|near| {
                o.group != symbol.hit.group && uses.contains(&(range_key(&near.value), near.part))
            })
        })
}
