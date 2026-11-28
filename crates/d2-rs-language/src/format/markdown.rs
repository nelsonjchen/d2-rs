// SPDX-License-Identifier: MPL-2.0
//! Source-preserving fence edits from d2format/markdown.go.

use crate::{ParseContextError, parse_with_context, parser::ParseError};
use d2_rs_core::{
    CancellationToken,
    ast::{Child, Error, Position, Range, Shared},
};
use d2_rs_text::markdown::{
    arena::{Arena, Node},
    context::NodeKind,
    document::parse_document,
    list::{ListItemType, calc_list_offset, parse_list_item},
};
use std::borrow::Cow;

/// Format the D2 fences in a Markdown document, preserving the rest of the source.
/// A diagnostic or cancellation aborts the entire document.
pub fn format_markdown<'a>(
    path: &str,
    source: &'a [u8],
    cancellation: Option<&CancellationToken>,
) -> Result<Cow<'a, [u8]>, ParseContextError> {
    check_context(cancellation)?;
    let doc = MarkdownSource::new(source);
    let mut output = Vec::new();
    let mut edits = Vec::new();
    let mut copied = 0;
    for fence in doc.fences(cancellation)? {
        if fence.lines.is_empty() {
            continue;
        }
        let body = doc.body(&fence);
        let context = cancellation
            .cloned()
            .map(|token| Box::new(move || token.error()) as crate::parser::ParseContext);
        let parsed = parse_with_context(path, &body, None, context);
        if let Some(error) = parsed.error {
            return Err(doc.remap_error(&fence, error));
        }
        let mut formatted = super::format(&Child::Map(Shared::new(parsed.map)));
        let last_line = fence.opening_line + fence.lines.len();
        if doc.ending(last_line).is_empty() && formatted.last() == Some(&b'\n') {
            formatted.pop();
        }
        if formatted == body {
            continue;
        }
        edits.push((
            output.len() + fence.marker - copied,
            doc.position(fence.marker),
            formatted,
        ));
        let start = doc.starts[fence.opening_line + 1];
        output.extend_from_slice(&source[copied..start]);
        doc.write_body(&mut output, &fence, &edits.last().unwrap().2);
        copied = doc.line_end(last_line);
    }
    if edits.is_empty() {
        return Ok(Cow::Borrowed(source));
    }
    output.extend_from_slice(&source[copied..]);

    // A formatted block string can move a run of fence characters into
    // closing-fence indentation. Reparse the Markdown before publishing edits.
    let updated = MarkdownSource::new(&output);
    let mut parsed = updated.fences(cancellation)?.into_iter().peekable();
    for (marker, original, body) in edits {
        while parsed.peek().is_some_and(|fence| fence.marker < marker) {
            parsed.next();
        }
        if !parsed
            .next()
            .is_some_and(|fence| fence.marker == marker && updated.body(&fence) == body)
        {
            let range = Range {
                path: path.into(),
                start: original,
                end: original,
            };
            return Err(ParseContextError::Parse(ParseError {
                errors: Some(vec![Error {
                    message: format!(
                        "{range}: formatting would change the Markdown fence; try a longer enclosing fence"
                    ),
                    range,
                }]),
                ..Default::default()
            }));
        }
    }
    Ok(Cow::Owned(output))
}

fn check_context(cancellation: Option<&CancellationToken>) -> Result<(), ParseContextError> {
    cancellation
        .and_then(CancellationToken::error)
        .map_or(Ok(()), |error| Err(ParseContextError::Context(error)))
}

struct MarkdownSource<'a> {
    raw: &'a [u8],
    input: Cow<'a, [u8]>,
    starts: Vec<usize>,
}

impl<'a> MarkdownSource<'a> {
    fn new(raw: &'a [u8]) -> Self {
        let mut input = Cow::Borrowed(raw);
        let mut starts = vec![0];
        for (i, &byte) in raw.iter().enumerate() {
            if byte == b'\n' {
                starts.push(i + 1);
            } else if byte == b'\r' && raw.get(i + 1) != Some(&b'\n') {
                // Convert standalone CR for the Markdown parser without shifting offsets.
                input.to_mut()[i] = b'\n';
                starts.push(i + 1);
            }
        }
        Self { raw, input, starts }
    }

    fn line_at(&self, offset: usize) -> usize {
        self.starts.partition_point(|&start| start <= offset) - 1
    }

    fn line_end(&self, line: usize) -> usize {
        self.starts.get(line + 1).copied().unwrap_or(self.raw.len())
    }

    fn ending(&self, line: usize) -> &[u8] {
        let Some(&end) = self.starts.get(line + 1) else {
            return b"";
        };
        if self.raw[..end].ends_with(b"\r\n") {
            b"\r\n"
        } else {
            &self.raw[end - 1..end]
        }
    }

    fn position(&self, offset: usize) -> Position {
        let line = self.line_at(offset);
        Position {
            line: line as i64,
            column: (offset - self.starts[line]) as i64,
            byte: offset as i64,
        }
    }

    fn fences(
        &self,
        cancellation: Option<&CancellationToken>,
    ) -> Result<Vec<Fence<'a>>, ParseContextError> {
        check_context(cancellation)?;
        let (context, _) = parse_document(&self.input);
        let arena = &context.arena;
        let mut candidates = Vec::new();
        for node in arena.nodes() {
            check_context(cancellation)?;
            if let Some((marker, is_d2)) = self.marker(arena, node) {
                candidates.push((marker, is_d2, containers(arena, node)));
            } else if let NodeKind::Paragraph(paragraph) = &node.data
                && paragraph.lines.iter().skip(1).any(|line| {
                    line.start >= 0
                        && self.raw.get(line.start as usize..).is_some_and(|rest| {
                            rest.starts_with(b"```") || rest.starts_with(b"~~~")
                        })
                })
            {
                let containers = containers(arena, node);
                if containers
                    .iter()
                    .any(|container| matches!(container, Container::Quote))
                {
                    // The shared parser can group an interrupting fence with
                    // the preceding quote paragraph. Parse its dequoted source
                    // as a document to recover the block boundaries.
                    self.quote_paragraph_fences(paragraph, &containers, &mut candidates);
                }
            }
        }
        candidates.sort_by_key(|candidate| candidate.0);

        let mut fences = Vec::new();
        let mut covered = 0;
        for (marker, is_d2, containers) in candidates {
            check_context(cancellation)?;
            let opening_line = self.line_at(marker);
            if opening_line < covered {
                continue;
            }
            let open_start = self.starts[opening_line];
            let opening = &self.raw[open_start..self.line_end(opening_line)];
            let Some(container) = container_prefix(opening, &containers, true) else {
                continue;
            };
            let Some(indent) = (marker - open_start + container.padding).checked_sub(container.end)
            else {
                continue;
            };
            let character = self.raw[marker];
            let length = self.raw[marker..]
                .iter()
                .take_while(|&&b| b == character)
                .count();
            let mut lines = Vec::new();
            covered = opening_line + 1;
            for line in opening_line + 1..self.starts.len() {
                check_context(cancellation)?;
                let start = self.starts[line];
                if start == self.raw.len() {
                    break;
                }
                let stop = self.line_end(line) - self.ending(line).len();
                let raw_line = &self.raw[start..stop];
                let Some(container) = container_prefix(raw_line, &containers, false) else {
                    break;
                };
                covered = line + 1;
                let mut content = container;
                content.consume_indent(raw_line, usize::MAX);
                if content.column() - container.column() < 4 {
                    let rest = &raw_line[content.end..];
                    let count = rest.iter().take_while(|&&b| b == character).count();
                    if count >= length && is_blank(&rest[count..]) {
                        break;
                    }
                }
                if is_d2 {
                    lines.push(fence_line(raw_line, start, stop, container, indent));
                }
            }
            if is_d2 {
                fences.push(Fence {
                    marker,
                    opening_line,
                    lines,
                });
            }
        }
        Ok(fences)
    }

    fn marker(&self, arena: &Arena<NodeKind>, node: &Node<NodeKind>) -> Option<(usize, bool)> {
        let NodeKind::FencedCodeBlock { info, .. } = &node.data else {
            return None;
        };
        let mut marker = usize::try_from(node.position?).ok()?;
        let mut is_d2 = false;
        if let Some(info) = info
            && let NodeKind::Text(text) = &arena.node(*info).data
            && let (Ok(start), Ok(stop)) = (
                usize::try_from(text.segment.start),
                usize::try_from(text.segment.stop),
            )
            && let Some(info) = self.raw.get(start..stop)
        {
            is_d2 = info
                .split(|byte| byte.is_ascii_whitespace() || *byte == b'\x0b')
                .find(|word| !word.is_empty())
                == Some(b"d2");
            // The AST position can include virtual spaces from a consumed tab.
            let before = &self.raw[self.starts[self.line_at(start)]..start];
            let spaces = before.iter().rev().take_while(|b| is_indent(**b)).count();
            let before = &before[..before.len() - spaces];
            if let Some(&byte @ (b'`' | b'~')) = before.last() {
                marker = start - spaces - before.iter().rev().take_while(|&&b| b == byte).count();
            }
        }
        self.raw
            .get(marker)
            .is_some_and(|byte| matches!(byte, b'`' | b'~'))
            .then_some((marker, is_d2))
    }

    fn quote_paragraph_fences(
        &self,
        paragraph: &d2_rs_text::markdown::paragraph::Paragraph,
        containers: &[Container],
        candidates: &mut Vec<(usize, bool, Vec<Container>)>,
    ) {
        let mut source = Vec::new();
        let mut offsets = Vec::new();
        for segment in &paragraph.lines {
            let line = self.line_at(segment.start as usize);
            let start = self.starts[line];
            let original = &self.input[start..self.line_end(line)];
            let prefix = container_prefix(original, containers, false).unwrap_or_default();
            offsets.push((start + prefix.end, prefix.padding));
            source.resize(source.len() + prefix.padding, b' ');
            source.extend_from_slice(&original[prefix.end..]);
        }
        let doc = MarkdownSource::new(&source);
        let (context, _) = parse_document(&doc.input);
        for node in context.arena.nodes() {
            if let Some((marker, is_d2)) = doc.marker(&context.arena, node) {
                let line = doc.line_at(marker);
                let (start, padding) = offsets[line];
                let marker = start + marker - doc.starts[line] - padding;
                let mut scope = containers.to_vec();
                scope.extend(self::containers(&context.arena, node));
                candidates.push((marker, is_d2, scope));
            }
        }
    }

    fn body(&self, fence: &Fence<'_>) -> Vec<u8> {
        let mut body = Vec::new();
        for (index, line) in fence.lines.iter().enumerate() {
            body.resize(body.len() + line.padding, b' ');
            body.extend_from_slice(&self.raw[line.start..line.stop]);
            if !self.ending(fence.opening_line + 1 + index).is_empty() {
                body.push(b'\n');
            }
        }
        body
    }

    fn write_body(&self, output: &mut Vec<u8>, fence: &Fence<'_>, body: &[u8]) {
        let mut prefix = fence
            .lines
            .iter()
            .find_map(|line| line.prefix.as_deref())
            .unwrap_or_default();
        for (index, line) in body.split_inclusive(|&b| b == b'\n').enumerate() {
            let mut ending = self.ending(fence.opening_line);
            if let Some(original) = fence.lines.get(index) {
                let line_index = fence.opening_line + 1 + index;
                if line == b"\n" && original.padding == 0 && original.start == original.stop {
                    output.extend_from_slice(
                        &self.raw[self.starts[line_index]..self.line_end(line_index)],
                    );
                    continue;
                }
                if let Some(original_prefix) = &original.prefix {
                    prefix = original_prefix;
                }
                if !self.ending(line_index).is_empty() {
                    ending = self.ending(line_index);
                }
            }
            output.extend_from_slice(prefix);
            if let Some(content) = line.strip_suffix(b"\n") {
                output.extend_from_slice(content);
                output.extend_from_slice(ending);
            } else {
                output.extend_from_slice(line);
            }
        }
    }

    fn remap_error(&self, fence: &Fence<'_>, mut error: ParseContextError) -> ParseContextError {
        let ParseContextError::Parse(parsed) = &mut error else {
            return error;
        };
        let remap = |position: Position| {
            let offset = fence.lines.get(position.line as usize).map_or_else(
                || self.line_end(fence.opening_line + fence.lines.len()),
                |segment| {
                    let line = fence.opening_line + 1 + position.line as usize;
                    let column = (position.column - segment.padding as i64).max(0) as usize;
                    (segment.start + column).min(self.line_end(line))
                },
            );
            self.position(offset)
        };
        for problem in parsed.errors.iter_mut().flatten() {
            let message = problem
                .message
                .strip_prefix(&format!("{}: ", problem.range))
                .unwrap_or(&problem.message);
            problem.range.start = remap(problem.range.start);
            problem.range.end = remap(problem.range.end);
            problem.message = format!("{}: {message}", problem.range);
        }
        error
    }
}

struct Fence<'a> {
    marker: usize,
    opening_line: usize,
    lines: Vec<FenceLine<'a>>,
}

struct FenceLine<'a> {
    start: usize,
    stop: usize,
    padding: usize,
    prefix: Option<Cow<'a, [u8]>>,
}

fn is_indent(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t')
}

fn is_blank(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .all(|&b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

#[derive(Clone, Copy, Default)]
struct Prefix {
    end: usize,
    /// Physical column at the end of the source prefix, before subtracting padding.
    columns: usize,
    padding: usize,
}

impl Prefix {
    fn column(self) -> usize {
        self.columns - self.padding
    }

    fn consume_indent(&mut self, line: &[u8], width: usize) -> bool {
        let initial = self.column();
        self.padding = self.padding.saturating_sub(width);
        while self.column() - initial < width && line.get(self.end).is_some_and(|&b| is_indent(b)) {
            self.columns += if line[self.end] == b'\t' {
                4 - self.columns % 4
            } else {
                1
            };
            self.end += 1;
        }
        let consumed = self.column() - initial;
        self.padding += consumed.saturating_sub(width);
        consumed >= width
    }
}

#[derive(Clone, Copy)]
enum Container {
    Quote,
    List(usize),
}

fn containers(arena: &Arena<NodeKind>, node: &Node<NodeKind>) -> Vec<Container> {
    let mut containers = Vec::new();
    let mut parent = node.parent;
    while let Some(id) = parent {
        let node = arena.node(id);
        match node.data {
            NodeKind::Blockquote => containers.push(Container::Quote),
            NodeKind::ListItem { offset, .. } => containers.push(Container::List(offset as usize)),
            _ => {}
        }
        parent = node.parent;
    }
    containers.reverse();
    containers
}

// Recover the source boundary consumed by Markdown containers. The AST's
// code segments alone cannot distinguish container padding from D2 indentation.
fn container_prefix(line: &[u8], containers: &[Container], opening: bool) -> Option<Prefix> {
    let mut prefix = Prefix::default();
    for container in containers {
        match *container {
            Container::Quote => {
                let initial = prefix.column();
                prefix.consume_indent(line, usize::MAX);
                if prefix.column() - initial > 3 || line.get(prefix.end) != Some(&b'>') {
                    return None;
                }
                prefix.end += 1;
                prefix.columns += 1;
                prefix.consume_indent(line, 1);
            }
            Container::List(width) => {
                let mut continued = prefix;
                if continued.consume_indent(line, width) {
                    prefix = continued;
                    continue;
                }
                if opening {
                    let mut rest = vec![b' '; prefix.padding];
                    rest.extend_from_slice(&line[prefix.end..]);
                    let (parts, kind) = parse_list_item(&rest);
                    if kind != ListItemType::NotList && parts[3] as usize >= prefix.padding {
                        let marker_end = parts[3] as usize;
                        let mut local = Prefix {
                            end: marker_end,
                            columns: marker_end,
                            padding: 0,
                        };
                        local.consume_indent(&rest, calc_list_offset(&rest, parts) as usize);
                        for &byte in &rest[prefix.padding..local.end] {
                            prefix.columns += if byte == b'\t' {
                                4 - prefix.columns % 4
                            } else {
                                1
                            };
                        }
                        prefix.end += local.end - prefix.padding;
                        prefix.padding = local.padding;
                        continue;
                    }
                } else if is_blank(&line[prefix.end..]) {
                    prefix = continued;
                    continue;
                }
                return None;
            }
        }
    }
    Some(prefix)
}

fn fence_line(
    line: &[u8],
    start: usize,
    stop: usize,
    container: Prefix,
    indent: usize,
) -> FenceLine<'_> {
    let mut content = container;
    if !content.consume_indent(line, indent) {
        // Under-indented content loses its available leading spaces. An empty
        // segment retains the blank line's original source spelling.
        if is_blank(&line[container.end..]) {
            content = container;
        }
        content.padding = 0;
    }
    let prefix = if is_blank(&line[content.end..]) {
        None
    } else if content.padding == 0 && content.end - container.end + container.padding >= indent {
        Some(Cow::Borrowed(&line[..content.end]))
    } else {
        let mut bytes = line[..container.end].to_vec();
        if container.padding > 0 && bytes.last() == Some(&b'\t') {
            bytes.pop();
            let columns = bytes.iter().fold(0usize, |column, &byte| {
                column + if byte == b'\t' { 4 - column % 4 } else { 1 }
            });
            bytes.resize(
                bytes.len() + (4 - columns % 4).saturating_sub(container.padding),
                b' ',
            );
        }
        bytes.resize(bytes.len() + indent, b' ');
        Some(Cow::Owned(bytes))
    };
    FenceLine {
        start: start + content.end,
        stop,
        padding: content.padding,
        prefix,
    }
}
