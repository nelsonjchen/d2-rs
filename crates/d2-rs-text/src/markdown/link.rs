// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/link.go parseLinkDestination and parseLinkTitle.
use super::{
    block_reader::BlockReader,
    bytes::Bytes,
    closure::find_closure,
    text::{Index, SourceRanges, is_space},
};
use serde::{Deserialize, Serialize};

const MAX_LINK_DESTINATION_NEST: i32 = 32;

/// Parse on the block reader used by inline links and reference definitions.
pub fn parse_link_destination(block: &mut BlockReader<'_>) -> (Option<Bytes>, bool) {
    let value = parse_link_destination_range(block);
    (
        value.map(|range| {
            block
                .source()
                .slice(range.start as usize, range.stop as usize)
        }),
        value.is_some(),
    )
}

/// The destination's byte range in the original Markdown source.
pub fn parse_link_destination_range(block: &mut BlockReader<'_>) -> Option<Index> {
    block.skip_spaces();
    let (line, segment) = block.peek_line();
    if block.peek() == b'<' {
        let line = line.expect("missing angle destination line");
        let bytes = line.bytes();
        let mut i = 1;
        while i < bytes.len() {
            let byte = bytes[i];
            if byte == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
                i += 2;
                continue;
            }
            if byte == b'<' {
                return None;
            }
            if byte == b'>' {
                block.advance(i as isize + 1);
                return Some(Index::new(segment.start + 1, segment.start + i as isize));
            }
            i += 1;
        }
        return None;
    }
    let Some(line) = line else {
        block.advance(0);
        return None;
    };
    let bytes = line.bytes();
    let mut opened = 0;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        if byte == b'\\' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_punctuation() {
            i += 2;
            continue;
        }
        if byte == b'(' {
            opened += 1;
            if opened > MAX_LINK_DESTINATION_NEST {
                return None;
            }
        } else if byte == b')' {
            opened -= 1;
            if opened < 0 {
                break;
            }
        } else if is_space(byte) {
            break;
        }
        i += 1;
    }
    block.advance(i as isize);
    (i != 0).then(|| Index::new(segment.start, segment.start + i as isize))
}

pub fn parse_link_title(block: &mut BlockReader<'_>) -> (Option<Vec<u8>>, bool) {
    let value = parse_link_title_ranges(block);
    let ok = value.is_some();
    (
        value.map(|value| value.bytes(&block.source().bytes()).into_owned()),
        ok,
    )
}

/// The title's source ranges, excluding delimiters and reader-only padding.
pub fn parse_link_title_ranges(block: &mut BlockReader<'_>) -> Option<SourceRanges> {
    block.skip_spaces();
    let opener = block.peek();
    if !matches!(opener, b'"' | b'\'' | b'(') {
        return None;
    }
    let closer = if opener == b'(' { b')' } else { opener };
    block.advance(1);
    find_closure(block, opener, closer)
}

#[derive(Debug)]
pub struct LinkReferenceRanges {
    pub label: SourceRanges,
    pub destination: Index,
    pub title: Option<SourceRanges>,
}

/// A link field backed by the Markdown source or replaced with owned bytes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum LinkValue {
    Source(SourceRanges),
    Owned(Bytes),
}

impl LinkValue {
    pub fn byte_slice(&self, source: &Bytes) -> Bytes {
        match self {
            Self::Source(ranges) => match ranges.indices() {
                [range] => source.slice(range.start as usize, range.stop as usize),
                _ => Bytes::new(&ranges.bytes(&source.bytes())),
            },
            Self::Owned(bytes) => bytes.clone(),
        }
    }
}

/// Goldmark parser/link_ref.go's definition parser. The caller registers a
/// successful reference and extracts its paragraph lines. Failure deliberately
/// retains the source reader's partially consumed position.
pub fn parse_link_reference_ranges(
    block: &mut BlockReader<'_>,
) -> (Option<LinkReferenceRanges>, isize, isize) {
    let failed = || (None, -1, -1);
    block.skip_spaces();
    let (line, _) = block.peek_line();
    let Some(line) = line else { return failed() };
    let start_line = block.position().0;
    let (mut width, mut pos) = (0, 0);
    for &byte in line.bytes().iter() {
        match byte {
            b' ' => width += 1,
            b'\t' => width += 4 - width % 4,
            _ => break,
        }
        pos += 1;
    }
    if width > 3 {
        return failed();
    }
    if width != 0 {
        pos += 1;
    }
    if line.bytes()[pos] != b'[' {
        return failed();
    }
    block.advance(pos as isize + 1);
    let Some(label) = find_closure(block, b'[', b']') else {
        return failed();
    };
    if label
        .bytes(&block.source().bytes())
        .iter()
        .all(|&b| is_space(b))
        || block.peek() != b':'
    {
        return failed();
    }
    block.advance(1);
    block.skip_spaces();
    let Some(destination) = parse_link_destination_range(block) else {
        return failed();
    };
    let (line, _) = block.peek_line();
    let is_newline = line.is_none_or(|v| v.bytes().iter().all(|&b| is_space(b)));
    let end_line = block.position().0;
    let (_, spaces, _) = block.skip_spaces();
    let opener = block.peek();
    let make = |title| {
        Some(LinkReferenceRanges {
            label,
            destination,
            title,
        })
    };
    if !matches!(opener, b'"' | b'\'' | b'(') {
        return if is_newline {
            (make(None), start_line, end_line + 1)
        } else {
            failed()
        };
    }
    if spaces == 0 {
        return failed();
    }
    let saved = block.position();
    block.advance(1);
    let closer = if opener == b'(' { b')' } else { opener };
    let Some(title) = find_closure(block, opener, closer) else {
        if !is_newline {
            return failed();
        }
        block.set_position(saved.0, saved.1);
        return (make(None), start_line, end_line + 1);
    };
    let (line, _) = block.peek_line();
    if line.is_some_and(|v| !v.bytes().iter().all(|&b| is_space(b))) {
        return if is_newline {
            block.set_position(saved.0, saved.1);
            (make(None), start_line, end_line + 1)
        } else {
            failed()
        };
    }
    (make(Some(title)), start_line, block.position().0 + 1)
}

/// Goldmark's byte-preserving full case folding, followed by reference-label
/// whitespace normalization. Invalid UTF-8 remains byte-for-byte intact.
pub fn normalize_reference_label(value: &[u8]) -> Vec<u8> {
    let start = value
        .iter()
        .position(|&b| !matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .unwrap_or(value.len());
    let end = value
        .iter()
        .rposition(|&b| !matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'))
        .map_or(start, |i| i + 1);
    let value = &value[start..end];
    let mut folded = Vec::new();
    let mut i = 0;
    while i < value.len() {
        let byte = value[i];
        if byte.is_ascii_uppercase() {
            folded.push(byte + 32);
            i += 1;
            continue;
        }
        if byte >= 0xb5 && byte & 0xc0 != 0x80 {
            let (r, n) = super::reader::decode_rune(&value[i..]);
            if r != '\u{fffd}'
                && let Ok(index) =
                    super::case_folding::FOLDINGS.binary_search_by_key(&(r as u32), |&(key, _)| key)
            {
                folded.extend_from_slice(super::case_folding::FOLDINGS[index].1);
                i += n;
                continue;
            }
        }
        folded.push(byte);
        i += 1;
    }
    let mut result = Vec::new();
    let mut in_space = false;
    for byte in folded {
        if is_space(byte) {
            if !in_space {
                result.push(b' ');
            }
            in_space = true;
        } else {
            result.push(byte);
            in_space = false;
        }
    }
    result
}
