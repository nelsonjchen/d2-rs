// SPDX-License-Identifier: MPL-2.0
//! Markdown substitution used by D2 block strings.
//!
//! A translation of d2 v0.10.0 lib/textmeasure/substitutions.go. D2 resolves
//! references in Markdown prose, autolinks, link destinations and titles,
//! leaves code spans and blocks untouched, and keeps authored reference IDs
//! stable. Replacements are collected by source offset and applied forward.

use super::{
    arena::NodeId,
    block_reader::BlockReader,
    context::{Context, NodeKind},
    inline::Text,
    link::{LinkValue, normalize_reference_label},
    reference::References,
    text::{Index, Segment, is_space},
};
use d2_rs_core::LayoutError;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

/// A failed substitution never publishes partial text or a partial work count.
#[derive(Clone, Debug)]
pub enum SubstitutionError {
    NegativeLimit,
    ExpansionLimit,
    ResultTooLarge,
    Context(LayoutError),
}
impl std::fmt::Display for SubstitutionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NegativeLimit => "negative Markdown substitution expansion limit",
            Self::ExpansionLimit => "Markdown substitution expansion limit exceeded",
            Self::ResultTooLarge => "Markdown substitution result is too large",
            Self::Context(error) => return std::fmt::Display::fmt(error, f),
        })
    }
}
impl std::error::Error for SubstitutionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Context(error) => Some(error),
            _ => None,
        }
    }
}
type Check<'a> = dyn FnMut() -> Option<LayoutError> + 'a;
/// The resolve callback receives the original spelling between the braces.
pub type Resolve<'a> = dyn FnMut(&str) -> Option<String> + 'a;
#[cfg(test)]
mod sparse_tests;
fn check_context(check: &mut Check<'_>) -> Result<(), SubstitutionError> {
    check().map_or(Ok(()), |error| Err(SubstitutionError::Context(error)))
}

/// referenceParserState. Context checks made while parsing are counted and
/// replayed after the parse, which is where Go reports state.err.
#[derive(Debug, Default)]
pub(crate) struct ReferenceParserState {
    next: usize,
    checks: usize,
}

const MARKDOWN_SYNTAX: &[u8] = b"`*_[]<>~&\\|";

fn has_markdown_syntax(value: &[u8]) -> bool {
    value.iter().any(|b| MARKDOWN_SYNTAX.contains(b))
}

impl Context {
    /// referenceInlineParser.Parse, triggered by `$` and `\` during the
    /// substitution parse only. D2 owns a complete reference in prose, so a
    /// key such as `${__version__}` is not split across emphasis nodes.
    pub(super) fn parse_reference_inline(&mut self, block: &mut BlockReader<'_>) -> Option<NodeId> {
        let (line, segment) = block.peek_line();
        let line = line?;
        let end = {
            let line = line.bytes();
            let mut rest: &[u8] = &line;
            let mut start = usize::try_from(segment.start).ok()?;
            if rest.first() == Some(&b'\\') {
                rest = &rest[1..];
                start += 1;
            }
            if rest.len() < 2 || rest[0] != b'$' || rest[1] != b'{' {
                return None;
            }
            let state = self.reference_inline.as_mut()?;
            if (segment.start as usize) < state.next {
                return None;
            }
            let source = block.source();
            let source = source.bytes();
            let mut checks = 0;
            let (end, next) = markdown_reference_end(&source, start + 2, &mut || {
                checks += 1;
                Ok(())
            })
            .ok()?;
            state.checks += checks;
            state.next = next;
            if end == 0
                || end as isize > segment.stop
                || !has_markdown_syntax(&source[start + 2..end - 1])
            {
                return None;
            }
            end as isize
        };
        block.advance(end - segment.start);
        Some(
            self.arena
                .insert(NodeKind::Text(Text::new(Segment::new(segment.start, end)))),
        )
    }
}

/// parseMarkdownSubstitutions: the substitution parser's document.
fn parse_markdown_substitutions(
    source: &[u8],
    check: &mut Check<'_>,
) -> Result<(Context, NodeId), SubstitutionError> {
    let mut context = Context::default();
    context.reference_inline = Some(ReferenceParserState::default());
    let (mut context, root) = super::document::parse_document_with(context, source);
    let checks = context
        .reference_inline
        .take()
        .map_or(0, |state| state.checks);
    for _ in 0..checks {
        check_context(check)?;
    }
    Ok((context, root))
}

// markdownReferenceEnd locates a closing brace outside quoted or escaped key
// segments, as (end, next); end 0 means no complete reference. next lets the
// caller continue in one forward pass even when the candidate is incomplete.
fn markdown_reference_end(
    s: &[u8],
    start: usize,
    check: &mut dyn FnMut() -> Result<(), SubstitutionError>,
) -> Result<(usize, usize), SubstitutionError> {
    let mut quote = 0u8;
    let mut segment_start = true;
    let mut next_check = start;
    let mut i = start;
    while i < s.len() {
        if i >= next_check {
            next_check = i + 1024;
            check()?;
        }
        let c = s[i];
        if c == b'\n' {
            return Ok((0, i + 1));
        }
        if c == b'\\' && quote != b'\'' {
            i += 2;
            segment_start = false;
            continue;
        }
        if quote != 0 {
            if c == quote {
                if quote == b'\'' && i + 1 < s.len() && s[i + 1] == b'\'' {
                    i += 1;
                } else {
                    quote = 0;
                }
            }
            i += 1;
            continue;
        }
        match c {
            b'}' => return Ok((i + 1, i + 1)),
            b'{' => {
                if i > start && s[i - 1] == b'$' {
                    return Ok((0, i - 1));
                }
                return Ok((0, i + 1));
            }
            b'.' => segment_start = true,
            b'"' | b'\'' => {
                if segment_start {
                    quote = c;
                }
                segment_start = false;
            }
            _ => {
                if segment_start {
                    // utf8.DecodeRuneInString: invalid UTF-8 is a RuneError of width 1.
                    let (r, size) = super::reader::decode_rune(&s[i..]);
                    segment_start = r.is_whitespace();
                    i += size.max(1) - 1;
                }
            }
        }
        i += 1;
    }
    Ok((0, s.len()))
}

/// An interpolated URL or title is data inside Markdown syntax. Escape only
/// the inserted bytes, leaving the author's delimiters and escapes intact.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Escapes {
    LiteralKey,
    /// Keep interpolated brackets and backslashes inside the visible label.
    Reference,
    Destination,
    Title,
    /// CommonMark autolinks do not interpret backslash escapes.
    Autolink,
}

impl Escapes {
    fn get(self, b: u8) -> Option<&'static str> {
        match self {
            Self::LiteralKey => Some(match b {
                b'`' => "&#96;",
                b'*' => "&#42;",
                b'_' => "&#95;",
                b'[' => "&#91;",
                b']' => "&#93;",
                b'<' => "&#60;",
                b'>' => "&#62;",
                b'~' => "&#126;",
                b'&' => "&#38;",
                b'\\' => "&#92;",
                b'|' => "&#124;",
                _ => return None,
            }),
            Self::Reference => Some(match b {
                b'[' => "\\[",
                b']' => "\\]",
                b'\\' => "\\\\",
                b'\n' => "&#10;",
                b'\r' => "&#13;",
                _ => return None,
            }),
            Self::Destination => Some(match b {
                b' ' => "%20",
                b'\t' => "%09",
                b'\n' => "%0A",
                b'\r' => "%0D",
                b'(' => "\\(",
                b')' => "\\)",
                b'<' => "\\<",
                b'>' => "\\>",
                b'\\' => "\\\\",
                b'&' => "\\&",
                _ => return None,
            }),
            Self::Title => Some(match b {
                b'"' => "\\\"",
                b'\'' => "\\'",
                b'(' => "\\(",
                b')' => "\\)",
                b'\\' => "\\\\",
                b'&' => "\\&",
                b'\n' => "&#10;",
                b'\r' => "&#13;",
                _ => return None,
            }),
            Self::Autolink => Some(match b {
                b' ' => "%20",
                b'\t' => "%09",
                b'\n' => "%0A",
                b'\r' => "%0D",
                b'<' => "%3C",
                b'>' => "%3E",
                _ => return None,
            }),
        }
    }

    // markdownEscapes.escape
    fn escape(
        self,
        value: &[u8],
        mut remaining: i64,
        check: &mut Check<'_>,
    ) -> Result<Vec<u8>, SubstitutionError> {
        let mut result = Vec::new();
        let mut start = 0;
        remaining -= value.len() as i64;
        for (i, &b) in value.iter().enumerate() {
            if i & 1023 == 0 {
                check_context(check)?;
            }
            let Some(escaped) = self.get(b) else {
                continue;
            };
            remaining -= escaped.len() as i64 - 1;
            if remaining < 0 {
                return Err(SubstitutionError::ExpansionLimit);
            }
            result.extend_from_slice(&value[start..i]);
            result.extend_from_slice(escaped.as_bytes());
            start = i + 1;
        }
        if start == 0 {
            return Ok(value.to_vec());
        }
        result.extend_from_slice(&value[start..]);
        Ok(result)
    }
}

#[derive(Default)]
struct State {
    next: BTreeMap<u8, usize>,
    fail: usize,
    output: Option<usize>,
    terminal: Option<(usize, String)>,
}
struct Matcher {
    states: Vec<State>,
}

/// The markdownSubstitutionMatcher fields that depend on the parsed document.
#[derive(Default)]
struct Scope<'r, 'a> {
    resolve: Option<&'r mut Resolve<'a>>,
    source: &'r [u8],
    references: Option<&'r References>,
    aliases: HashSet<Vec<u8>>,
    segment_start: usize,
}

impl Matcher {
    // newMarkdownSubstitutionMatcher: one byte-oriented Aho-Corasick matcher
    // over complete ${key} patterns, since quoted D2 variable names may
    // themselves contain a closing brace.
    fn new(
        variables: &BTreeMap<String, String>,
        check: &mut Check<'_>,
    ) -> Result<Self, SubstitutionError> {
        check_context(check)?;
        let mut states = vec![State::default()];
        for (name, value) in variables {
            check_context(check)?;
            let pattern = format!("${{{name}}}");
            let mut state = 0;
            for (i, b) in pattern.bytes().enumerate() {
                if i & 1023 == 0 {
                    check_context(check)?;
                }
                state = if let Some(next) = states[state].next.get(&b) {
                    *next
                } else {
                    let next = states.len();
                    states[state].next.insert(b, next);
                    states.push(State::default());
                    next
                };
            }
            states[state].terminal = Some((pattern.len(), value.clone()));
        }
        let mut queue: VecDeque<_> = states[0].next.values().copied().collect();
        while let Some(state) = queue.pop_front() {
            check_context(check)?;
            let next: Vec<_> = states[state].next.iter().map(|(b, s)| (*b, *s)).collect();
            for (b, next) in next {
                let mut failure = states[state].fail;
                while failure != 0 && !states[failure].next.contains_key(&b) {
                    failure = states[failure].fail;
                }
                if let Some(candidate) = states[failure].next.get(&b) {
                    states[next].fail = *candidate;
                }
                let failure = states[next].fail;
                states[next].output = if states[failure].terminal.is_some() {
                    Some(failure)
                } else {
                    states[failure].output
                };
                queue.push_back(next);
            }
        }
        Ok(Self { states })
    }

    /// replaceBounded without escapes or a parsed document.
    #[cfg(test)]
    fn replace(
        &self,
        text: &str,
        limit: u64,
        check: &mut Check<'_>,
    ) -> Result<(String, u64), SubstitutionError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        let (value, used) =
            self.replace_bounded(&mut Scope::default(), text.as_bytes(), limit, None, check)?;
        Ok((String::from_utf8_lossy(&value).into_owned(), used as u64))
    }

    // matchesLiteralReference: an unresolved shortcut can become a link to a
    // literal definition after interpolation. Escape brackets only if that
    // produces a defined reference.
    fn matches_literal_reference(
        scope: &Scope<'_, '_>,
        start: usize,
        stop: usize,
        value: &[u8],
        check: &mut Check<'_>,
    ) -> bool {
        let start = start + scope.segment_start;
        let stop = stop + scope.segment_start;
        let Some(references) = scope.references else {
            return false;
        };
        if start == 0
            || stop >= scope.source.len()
            || scope.source[start - 1] != b'['
            || scope.source[stop] != b']'
        {
            return false;
        }
        if value.len() > 999 || !value.iter().any(|b| b"[]\\".contains(b)) {
            return false;
        }
        // CommonMark limits reference labels to 999 characters.
        let Ok(escaped) = Escapes::Reference.escape(value, 999, check) else {
            return false;
        };
        let id = normalize_reference_label(&escaped);
        references.get(&id).is_some() || scope.aliases.contains(&id)
    }

    // replaceBounded
    fn replace_bounded<'s>(
        &self,
        scope: &mut Scope<'_, '_>,
        s: &'s [u8],
        max_expansion: i64,
        escapes: Option<Escapes>,
        check: &mut Check<'_>,
    ) -> Result<(Cow<'s, [u8]>, i64), SubstitutionError> {
        struct Replacement {
            start: usize,
            stop: usize,
            value: Vec<u8>,
        }
        if max_expansion < 0 {
            return Err(SubstitutionError::NegativeLimit);
        }
        check_context(check)?;
        if s.is_empty() {
            return Ok((Cow::Borrowed(s), 0));
        }
        let mut best_at_start = HashMap::<usize, (usize, &str)>::new();
        let mut used: i64 = 0;
        let mut state = 0;
        for (i, &b) in s.iter().enumerate() {
            if i & 1023 == 0 {
                check_context(check)?;
            }
            while state != 0 && !self.states[state].next.contains_key(&b) {
                state = self.states[state].fail;
            }
            state = self.states[state].next.get(&b).copied().unwrap_or(0);
            let mut candidate = Some(state);
            while let Some(index) = candidate {
                let matched = &self.states[index];
                candidate = matched.output;
                let Some((length, value)) = &matched.terminal else {
                    continue;
                };
                if used >= max_expansion {
                    return Err(SubstitutionError::ExpansionLimit);
                }
                used += 1;
                if used & 1023 == 0 {
                    check_context(check)?;
                }
                let Some(start) = (i + 1).checked_sub(*length) else {
                    continue;
                };
                let entry = best_at_start.entry(start).or_insert((0, ""));
                if *length > entry.0 {
                    *entry = (*length, value);
                }
            }
        }

        let mut replacements = Vec::<Replacement>::new();
        let mut next_reference = 0;
        let mut i = 0;
        while i < s.len() {
            if i & 1023 == 0 {
                check_context(check)?;
            }
            let reference_start = s[i..].starts_with(b"${");
            if reference_start && escaped_markdown_dollar(s, i) {
                if matches!(escapes, None | Some(Escapes::Reference)) && i >= next_reference {
                    let (end, next) =
                        markdown_reference_end(s, i + 2, &mut || check_context(check))?;
                    next_reference = next;
                    if end > 0 {
                        if let Some(literal) = escaped_markdown_reference(
                            &s[i + 2..end - 1],
                            max_expansion - used,
                            check,
                        )? {
                            used += literal.len() as i64;
                            replacements.push(Replacement {
                                start: i - 1,
                                stop: end,
                                value: literal,
                            });
                        }
                        i = end;
                        continue;
                    }
                }
                i += 1;
                continue;
            }
            let best = best_at_start.get(&i).copied();
            let mut found = best.map(|(length, value)| (i + length, value.as_bytes().to_vec()));
            let legacy_end = found.as_ref().map_or(0, |(stop, _)| *stop);
            if let Some(resolve) = scope.resolve.as_deref_mut()
                && i >= next_reference
                && reference_start
            {
                let (end, next) = markdown_reference_end(s, i + 2, &mut || check_context(check))?;
                next_reference = next;
                if end > legacy_end
                    && let Some(value) = resolve(&String::from_utf8_lossy(&s[i + 2..end - 1]))
                {
                    if used >= max_expansion {
                        return Err(SubstitutionError::ExpansionLimit);
                    }
                    used += 1;
                    found = Some((end, value.into_bytes()));
                }
            }
            let Some((stop, mut value)) = found else {
                i += 1;
                continue;
            };
            // Exact literal matches already paid their candidate cost above.
            if stop == legacy_end
                && let Some(resolve) = scope.resolve.as_deref_mut()
                && let Some(resolved) = resolve(&String::from_utf8_lossy(&s[i + 2..stop - 1]))
            {
                value = resolved.into_bytes();
            }
            if value.len() as i64 > max_expansion - used {
                return Err(SubstitutionError::ExpansionLimit);
            }
            let mut match_escapes = escapes;
            if match_escapes.is_none()
                && Self::matches_literal_reference(scope, i, stop, &value, check)
            {
                match_escapes = Some(Escapes::Reference);
            }
            if let Some(escapes) = match_escapes
                && value != s[i..stop]
            {
                value = escapes.escape(&value, max_expansion - used, check)?;
            }
            used += value.len() as i64;
            replacements.push(Replacement {
                start: i,
                stop,
                value,
            });
            i = stop;
        }
        if replacements.is_empty() {
            return Ok((Cow::Borrowed(s), 0));
        }

        let mut result_len = s.len();
        for replacement in &replacements {
            result_len = result_len
                .checked_sub(replacement.stop - replacement.start)
                .and_then(|len| len.checked_add(replacement.value.len()))
                .filter(|len| *len <= isize::MAX as usize)
                .ok_or(SubstitutionError::ResultTooLarge)?;
        }
        let mut result = Vec::with_capacity(result_len);
        let mut written = 0;
        for replacement in replacements {
            check_context(check)?;
            result.extend_from_slice(&s[written..replacement.start]);
            result.extend_from_slice(&replacement.value);
            written = replacement.stop;
        }
        result.extend_from_slice(&s[written..]);
        Ok((Cow::Owned(result), used))
    }
}

// escapedMarkdownDollar: an odd run of backslashes before `$` escapes it.
fn escaped_markdown_dollar(s: &[u8], i: usize) -> bool {
    let mut start = i;
    while start > 0 && s[start - 1] == b'\\' {
        start -= 1;
    }
    !(i - start).is_multiple_of(2)
}

// escapedMarkdownReference: keep punctuation in a literal placeholder through
// Markdown rendering and import replay. None keeps a simple name's spelling.
fn escaped_markdown_reference(
    key: &[u8],
    mut remaining: i64,
    check: &mut Check<'_>,
) -> Result<Option<Vec<u8>>, SubstitutionError> {
    if !has_markdown_syntax(key) {
        return Ok(None);
    }
    const PREFIX: &[u8] = b"&#36;{";
    remaining -= PREFIX.len() as i64 + 1;
    if key.len() as i64 > remaining {
        return Err(SubstitutionError::ExpansionLimit);
    }
    let key = Escapes::LiteralKey.escape(key, remaining, check)?;
    let mut literal = PREFIX.to_vec();
    literal.extend_from_slice(&key);
    literal.push(b'}');
    Ok(Some(literal))
}

// util.ReplaceSpaces: a copy-on-write collapse of whitespace runs. A trailing
// run is replaced only when an earlier run already forced the copy.
fn replace_spaces(bytes: &[u8], replacement: u8) -> Vec<u8> {
    let mut copied: Option<Vec<u8>> = None;
    let mut start = None;
    let mut n = 0;
    for (i, &c) in bytes.iter().enumerate() {
        let space = is_space(c);
        let Some(run) = start else {
            if space {
                start = Some(i);
            }
            continue;
        };
        if space {
            continue;
        }
        let out = copied.get_or_insert_with(Vec::new);
        out.extend_from_slice(&bytes[n..run]);
        out.push(replacement);
        n = i;
        start = None;
    }
    match (start, copied.as_mut()) {
        (Some(run), Some(out)) => {
            out.extend_from_slice(&bytes[n..run]);
            out.push(replacement);
        }
        (None, Some(out)) => out.extend_from_slice(&bytes[n..]),
        _ => {}
    }
    copied.unwrap_or_else(|| bytes.to_vec())
}

fn value_span(indices: &[Index]) -> Index {
    Index::new(indices[0].start, indices[indices.len() - 1].stop)
}

fn link_value_indices(value: &LinkValue) -> &[Index] {
    match value {
        LinkValue::Source(ranges) => ranges.indices(),
        LinkValue::Owned(_) => &[],
    }
}

fn single_index(value: &LinkValue) -> Index {
    link_value_indices(value)
        .first()
        .copied()
        .unwrap_or_default()
}

/// markdownReferenceID
#[derive(Default)]
struct ReferenceId {
    source: Vec<u8>,
    alias: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReferenceKind {
    Full,
    Collapsed,
    Shortcut,
}

/// markdownReference: a link or image's destination index and reference.
fn markdown_reference(context: &Context, node: NodeId) -> Option<(Index, ReferenceKind, Index)> {
    let (NodeKind::Link(link) | NodeKind::Image(link)) = &context.arena.node(node).data else {
        return None;
    };
    let reference = link.reference.as_ref()?.borrow();
    let kind = match reference.typ {
        1 => ReferenceKind::Full,
        2 => ReferenceKind::Collapsed,
        _ => ReferenceKind::Shortcut,
    };
    Some((link.destination_index, kind, reference.value_span))
}

fn is_inline(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::RawHtml { .. }
            | NodeKind::AutoLink(_)
            | NodeKind::CodeSpan { .. }
            | NodeKind::Link(_)
            | NodeKind::Image(_)
            | NodeKind::LinkLabel(_)
            | NodeKind::Text(_)
            | NodeKind::Delimiter(_)
            | NodeKind::Emphasis { .. }
            | NodeKind::Strikethrough { .. }
    )
}

fn children(context: &Context, node: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut child = context.arena.node(node).first;
    while let Some(id) = child {
        out.push(id);
        child = context.arena.node(id).next;
    }
    out
}

struct Resolver<'r, 'a, 'c> {
    matcher: Matcher,
    scope: Scope<'r, 'a>,
    check: &'r mut Check<'c>,
}

impl Resolver<'_, '_, '_> {
    fn replace<'s>(
        &mut self,
        segment: &'s [u8],
        limit: i64,
        escapes: Option<Escapes>,
    ) -> Result<(Cow<'s, [u8]>, i64), SubstitutionError> {
        self.matcher
            .replace_bounded(&mut self.scope, segment, limit, escapes, self.check)
    }

    // referenceDefinitions: reserve authored IDs before giving definitions an
    // expanded name. Unbound reference uses can then find a unique alias,
    // even before its declaration.
    fn reference_definitions(
        &mut self,
        context: &Context,
        root: NodeId,
        limit: i64,
    ) -> Result<(HashMap<Index, ReferenceId>, i64), SubstitutionError> {
        let mut ids = HashMap::new();
        let mut used = 0;
        if context.references.is_empty() {
            return Ok((ids, used));
        }
        let mut candidates = HashMap::<Vec<u8>, Option<Index>>::new();
        let source = self.scope.source;
        let mut stack = vec![(root, true)];
        while let Some((node, entering)) = stack.pop() {
            check_context(self.check)?;
            let data = &context.arena.node(node).data;
            if !entering {
                continue;
            }
            stack.push((node, false));
            if is_inline(data) {
                continue;
            }
            for child in children(context, node).into_iter().rev() {
                stack.push((child, true));
            }
            let NodeKind::ReferenceDefinition(definition) = data else {
                continue;
            };
            let raw = match &definition.label {
                LinkValue::Source(ranges) => ranges.bytes(source).into_owned(),
                LinkValue::Owned(bytes) => bytes.bytes().to_vec(),
            };
            let destination = single_index(&definition.destination);
            ids.insert(
                destination,
                ReferenceId {
                    source: replace_spaces(&raw, b' '),
                    alias: Vec::new(),
                },
            );
            if !ids[&destination].source.windows(2).any(|w| w == b"${") {
                continue;
            }
            let (alias, cost) = self.reference_alias(&raw, limit - used)?;
            used += cost;
            if alias != raw && alias.len() <= 999 {
                let key = normalize_reference_label(&alias);
                if !key.is_empty() && context.references.get(&key).is_none() {
                    if let Some(previous) = candidates.get(&key) {
                        if let Some(previous) = previous
                            && let Some(id) = ids.get_mut(previous)
                        {
                            id.alias.clear();
                        }
                        candidates.insert(key, None);
                    } else {
                        ids.get_mut(&destination).expect("inserted").alias = alias;
                        candidates.insert(key, Some(destination));
                    }
                }
            }
        }
        self.scope.aliases = candidates
            .into_iter()
            .filter_map(|(key, id)| id.map(|_| key))
            .collect();
        Ok((ids, used))
    }

    // referenceAlias: interpret a definition's potential fallback name as its
    // users would see it. A shortcut's inline code stays literal even when
    // its prose interpolates.
    fn reference_alias(
        &mut self,
        label: &[u8],
        limit: i64,
    ) -> Result<(Vec<u8>, i64), SubstitutionError> {
        if !label.contains(&b'`') {
            let (alias, used) = self.replace(label, limit, Some(Escapes::Reference))?;
            return Ok((alias.into_owned(), used));
        }
        const PREFIX: &[u8] = b"x "; // Force inline parsing in a paragraph.
        let mut source = PREFIX.to_vec();
        source.extend_from_slice(label);
        let (context, root) = parse_markdown_substitutions(&source, self.check)?;
        let mut start = PREFIX.len();
        let mut out = Vec::new();
        let mut used = 0;
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if let NodeKind::CodeSpan {
                value: super::inline::CodeSpanValue::Source(ranges),
            } = &context.arena.node(node).data
                && !ranges.indices().is_empty()
            {
                let span = value_span(ranges.indices());
                let (prose, cost) = self.replace(
                    &source[start..span.start as usize],
                    limit - used,
                    Some(Escapes::Reference),
                )?;
                out.extend_from_slice(&prose);
                used += cost;
                out.extend_from_slice(&source[span.start as usize..span.stop as usize]);
                start = span.stop as usize;
            }
            for child in children(&context, node).into_iter().rev() {
                stack.push(child);
            }
        }
        let (prose, cost) =
            self.replace(&source[start..], limit - used, Some(Escapes::Reference))?;
        out.extend_from_slice(&prose);
        used += cost;
        Ok((out, used))
    }
}

/// ResolveSubstitutionsMarkdownBounded resolves D2 references in Markdown
/// prose and link destinations and titles. Literal names in variables also
/// match, including historical names with an unquoted closing brace. The
/// longest match wins, and resolve can override its stored value.
pub fn resolve_substitutions_bounded_with_context(
    source: &[u8],
    variables: &BTreeMap<String, String>,
    max_expansion: i64,
    resolve: Option<&mut Resolve<'_>>,
    check: &mut Check<'_>,
) -> Result<(String, u64), SubstitutionError> {
    if max_expansion < 0 {
        return Err(SubstitutionError::NegativeLimit);
    }
    check_context(check)?;
    let unchanged = || Ok((String::from_utf8_lossy(source).into_owned(), 0));
    let contains = |pattern: &[u8]| source.windows(pattern.len()).any(|w| w == pattern);
    if !contains(b"${") || (variables.is_empty() && resolve.is_none() && !contains(b"\\${")) {
        return unchanged();
    }
    let matcher = Matcher::new(variables, check)?;
    let (context, root) = parse_markdown_substitutions(source, check)?;
    let mut resolver = Resolver {
        matcher,
        scope: Scope {
            resolve,
            source,
            references: Some(&context.references),
            aliases: HashSet::new(),
            segment_start: 0,
        },
        check,
    };

    let mut substitutions: Vec<(usize, usize, Vec<u8>)> = Vec::new();
    let mut expansion: i64 = 0;
    let replace = |resolver: &mut Resolver<'_, '_, '_>,
                   substitutions: &mut Vec<(usize, usize, Vec<u8>)>,
                   expansion: &mut i64,
                   segment: Index,
                   escapes: Option<Escapes>|
     -> Result<(), SubstitutionError> {
        // Owned and empty values have no source text to edit.
        if segment.start == segment.stop {
            return Ok(());
        }
        let (start, stop) = (segment.start as usize, segment.stop as usize);
        let original = &source[start..stop];
        resolver.scope.segment_start = start;
        let (value, used) = resolver.replace(original, max_expansion - *expansion, escapes)?;
        *expansion += used;
        if *value != *original {
            substitutions.push((start, stop, value.into_owned()));
        }
        Ok(())
    };
    let replace_link = |resolver: &mut Resolver<'_, '_, '_>,
                        substitutions: &mut Vec<(usize, usize, Vec<u8>)>,
                        expansion: &mut i64,
                        destination: Index,
                        title: &[Index]|
     -> Result<(), SubstitutionError> {
        replace(
            resolver,
            substitutions,
            expansion,
            destination,
            Some(Escapes::Destination),
        )?;
        for &segment in title {
            replace(
                resolver,
                substitutions,
                expansion,
                segment,
                Some(Escapes::Title),
            )?;
        }
        Ok(())
    };

    // Keep authored reference IDs stable. When interpolation changes the
    // visible text of a shortcut or collapsed reference, make its ID explicit.
    // A target's source index identifies its definition, including multiline
    // labels inside lists and block quotes.
    let (definitions, cost) = resolver.reference_definitions(&context, root, max_expansion)?;
    expansion += cost;
    struct ReferenceUse {
        destination: Index,
        kind: ReferenceKind,
        value: Index,
        changed: bool,
    }
    let mut uses = Vec::new();
    let mut shortcut_starts = Vec::new();
    let mut stack = vec![(root, true)];
    while let Some((node, entering)) = stack.pop() {
        check_context(resolver.check)?;
        let reference = markdown_reference(&context, node);
        if let Some((destination, kind, value)) = reference
            && kind != ReferenceKind::Full
        {
            if entering {
                shortcut_starts.push(substitutions.len());
            } else {
                let start = shortcut_starts.pop().expect("balanced shortcut walk");
                uses.push(ReferenceUse {
                    destination,
                    kind,
                    value,
                    changed: substitutions.len() > start,
                });
            }
        }
        if !entering {
            continue;
        }
        stack.push((node, false));
        if let Some((destination, kind @ ReferenceKind::Full, value)) = reference {
            uses.push(ReferenceUse {
                destination,
                kind,
                value,
                changed: false,
            });
        }
        let data = &context.arena.node(node).data;
        if matches!(
            data,
            NodeKind::CodeBlock { .. }
                | NodeKind::CodeSpan { .. }
                | NodeKind::FencedCodeBlock { .. }
        ) {
            continue;
        }
        match data {
            NodeKind::Text(text) => {
                let escapes = (!shortcut_starts.is_empty()).then_some(Escapes::Reference);
                let index = text.index().unwrap_or_default();
                replace(
                    &mut resolver,
                    &mut substitutions,
                    &mut expansion,
                    index,
                    escapes,
                )?;
            }
            NodeKind::AutoLink(link) => {
                if let NodeKind::Text(text) = &context.arena.node(link.value).data {
                    let label = text.segment;
                    let index = Index::new(label.start - 1, label.stop + 1);
                    replace(
                        &mut resolver,
                        &mut substitutions,
                        &mut expansion,
                        index,
                        Some(Escapes::Autolink),
                    )?;
                }
            }
            NodeKind::Link(link) | NodeKind::Image(link) => {
                if link.reference.is_none() {
                    replace_link(
                        &mut resolver,
                        &mut substitutions,
                        &mut expansion,
                        link.destination_index,
                        &link.title_indices,
                    )?;
                }
            }
            NodeKind::ReferenceDefinition(definition) => {
                // Every use shares these source offsets. Edit the definition once.
                let destination = single_index(&definition.destination);
                if let Some(id) = definitions.get(&destination)
                    && !id.alias.is_empty()
                {
                    let span = value_span(link_value_indices(&definition.label));
                    substitutions.push((span.start as usize, span.stop as usize, id.alias.clone()));
                }
                let title = definition
                    .title
                    .as_ref()
                    .map_or(&[][..], link_value_indices);
                replace_link(
                    &mut resolver,
                    &mut substitutions,
                    &mut expansion,
                    destination,
                    title,
                )?;
            }
            _ => {}
        }
        for child in children(&context, node).into_iter().rev() {
            stack.push((child, true));
        }
    }

    for reference in uses {
        check_context(resolver.check)?;
        // Preserve the source spelling of escapes in the key. Whitespace in
        // reference labels is normalized by CommonMark for lookup.
        let Some(id) = definitions.get(&reference.destination) else {
            continue;
        };
        let mut key = id.alias.clone();
        if key.is_empty() {
            if !reference.changed {
                continue;
            }
            key = id.source.clone();
        }
        let mut index = reference.value;
        let shortcut = reference.kind == ReferenceKind::Shortcut;
        let mut cost = key.len() as i64;
        if shortcut {
            cost += 2;
        }
        if cost > max_expansion - expansion {
            return Err(SubstitutionError::ExpansionLimit);
        }
        expansion += cost;
        if shortcut {
            // The explicit key follows the original closing bracket.
            index = Index::new(index.stop + 1, index.stop + 1);
            let mut bracketed = vec![b'['];
            bracketed.extend_from_slice(&key);
            bracketed.push(b']');
            key = bracketed;
        }
        substitutions.push((index.start as usize, index.stop as usize, key));
    }

    if substitutions.is_empty() {
        return Ok((
            String::from_utf8_lossy(source).into_owned(),
            expansion as u64,
        ));
    }
    // Insert a reference ID before replacing adjacent prose.
    substitutions.sort_by_key(|&(start, stop, _)| (start, stop));
    let mut result = Vec::with_capacity(source.len());
    let mut start = 0;
    for (sub_start, sub_stop, value) in substitutions {
        result.extend_from_slice(&source[start..sub_start]);
        result.extend_from_slice(&value);
        start = sub_stop;
    }
    result.extend_from_slice(&source[start..]);
    Ok((
        String::from_utf8_lossy(&result).into_owned(),
        expansion as u64,
    ))
}

/// Replaces D2 variables in visible Markdown text segments.
pub fn replace_substitutions(source: &[u8], variables: &BTreeMap<String, String>) -> String {
    replace_substitutions_bounded(source, variables, i64::MAX as u64)
        .map(|(value, _)| value)
        .unwrap_or_else(|_| String::from_utf8_lossy(source).into_owned())
}

/// Bounded master API. One unit per candidate match and per replacement byte;
/// no replacement output is allocated until all of that text node is reserved.
pub fn replace_substitutions_bounded(
    source: &[u8],
    variables: &BTreeMap<String, String>,
    max_expansion: u64,
) -> Result<(String, u64), &'static str> {
    let limit = i64::try_from(max_expansion).unwrap_or(i64::MAX);
    resolve_substitutions_bounded_with_context(source, variables, limit, None, &mut || None)
        .map_err(|error| match error {
            SubstitutionError::NegativeLimit => "negative Markdown substitution expansion limit",
            SubstitutionError::ExpansionLimit => "Markdown substitution expansion limit exceeded",
            SubstitutionError::ResultTooLarge => "Markdown substitution result is too large",
            SubstitutionError::Context(_) => unreachable!("background context"),
        })
}

/// Master's signed-limit API with cooperative cancellation/deadline checks.
/// The original typed cause is returned before any partial result is published.
pub fn replace_substitutions_bounded_with_context(
    source: &[u8],
    variables: &BTreeMap<String, String>,
    max_expansion: i64,
    check: &mut Check<'_>,
) -> Result<(String, u64), SubstitutionError> {
    resolve_substitutions_bounded_with_context(source, variables, max_expansion, None, check)
}

#[cfg(test)]
mod tests {
    use super::{
        replace_substitutions, replace_substitutions_bounded,
        resolve_substitutions_bounded_with_context,
    };
    use std::collections::BTreeMap;

    fn variables(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
        entries
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    }

    #[test]
    fn replaces_visible_text_and_preserves_markdown_source() {
        assert_eq!(
            replace_substitutions(
                b"**hello ${name}** [link](https://example.com)",
                &variables(&[("name", "world")]),
            ),
            "**hello world** [link](https://example.com)"
        );
    }

    #[test]
    fn skips_inline_and_fenced_code() {
        assert_eq!(
            replace_substitutions(
                b"`ignore ${name}` visible ${name}\n\n```\n${name}\n```",
                &variables(&[("name", "world")]),
            ),
            "`ignore ${name}` visible world\n\n```\n${name}\n```"
        );
    }

    #[test]
    fn skips_indented_code_at_end_of_source() {
        assert_eq!(
            replace_substitutions(
                b"    ignore ${name}\nvisible ${name}",
                &variables(&[("name", "world")])
            ),
            "    ignore ${name}\nvisible world"
        );
    }

    #[test]
    fn bounded_replacements_charge_candidates_and_utf8_bytes_before_output() {
        let vars = variables(&[("x", "é")]);
        assert!(replace_substitutions_bounded(b"${x}${x}", &vars, 5).is_err());
        assert_eq!(
            replace_substitutions_bounded(b"${x}${x}", &vars, 6).unwrap(),
            ("éé".into(), 6)
        );
        assert_eq!(
            replace_substitutions_bounded(b"`${x}`", &vars, 0).unwrap(),
            ("`${x}`".into(), 0)
        );
    }

    #[test]
    fn escaped_references_stay_literal_and_spell_markdown_syntax_as_entities() {
        // escapedMarkdownDollar and escapedMarkdownReference.
        assert_eq!(
            replace_substitutions(b"\\${a_b} \\${x} ${x}", &variables(&[("x", "1")])),
            "&#36;{a&#95;b} \\${x} 1"
        );
    }

    // Expected values in the tests below are v0.10.0
    // ResolveSubstitutionsMarkdownBounded outputs.
    #[test]
    fn link_destinations_titles_and_autolinks_interpolate_with_escapes() {
        // replaceLink with destinationEscapes and titleEscapes. `<${u}>` is
        // prose, since `$` cannot start an autolink scheme.
        let vars = variables(&[("u", "https://e.com/a b"), ("t", "say \"hi\"")]);
        assert_eq!(
            replace_substitutions(b"[x](${u} \"${t}\") <${u}>", &vars),
            "[x](https://e.com/a%20b \"say \\\"hi\\\"\") <https://e.com/a b>"
        );
        let vars = variables(&[("h", "a b")]);
        assert_eq!(
            replace_substitutions(b"<https://${h}/p>", &vars),
            "<https://a%20b/p>"
        );
    }

    #[test]
    fn reference_keys_with_markdown_syntax_stay_whole() {
        // referenceInlineParser keeps ${a*b} in one Text node.
        let vars = variables(&[("a*b", "X")]);
        assert_eq!(replace_substitutions(b"*${a*b}*", &vars), "*X*");
    }

    #[test]
    fn changed_shortcut_labels_name_their_definition() {
        let vars = variables(&[("v", "1")]);
        assert_eq!(
            replace_substitutions(b"[${v}]\n\n[${v}]: /u", &vars),
            "[1][1]\n\n[1]: /u"
        );
    }

    #[test]
    fn resolve_overrides_and_extends_literal_matches() {
        let mut resolve = |key: &str| (key == "a.b").then(|| "R".to_owned());
        assert_eq!(
            resolve_substitutions_bounded_with_context(
                b"${a.b} ${c}",
                &variables(&[("c", "C")]),
                100,
                Some(&mut resolve),
                &mut || None,
            )
            .unwrap(),
            ("R C".into(), 4)
        );
    }

    #[test]
    fn complete_patterns_choose_longest_original_match_without_cascading() {
        let vars = variables(&[("a", "short"), ("a}b", "${z}"), ("z", "expanded")]);
        assert_eq!(
            replace_substitutions_bounded(b"${a}b}", &vars, 6).unwrap(),
            ("${z}".into(), 6)
        );
        assert!(replace_substitutions_bounded(b"${a}b}", &vars, 5).is_err());
    }
}
