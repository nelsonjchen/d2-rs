// SPDX-License-Identifier: MPL-2.0 AND MIT
// Copyright (c) 2019 Yusuke Inuzuka
// Rust translation Copyright 2026 Nelson Chen.
// Goldmark v2.1.16 parser/link.go findClosure. MIT terms in notices.
use super::{
    reader_api::ReaderCursor,
    text::{Index, SourceRanges},
};

/// Reads a link label or title through its closing marker. A failed scan
/// restores the reader's position, even after crossing several lines.
pub fn find_closure(
    reader: &mut impl ReaderCursor,
    opener: u8,
    closer: u8,
) -> Option<SourceRanges> {
    let original = reader.position();
    let mut value = SourceRanges::default();
    'lines: loop {
        let (bytes, segment) = reader.peek_line();
        let Some(bytes) = bytes else {
            break;
        };
        let bytes = bytes.bytes();
        let mut i = 0;
        while i < bytes.len() {
            let byte = bytes[i];
            if byte == b'\\' && bytes.get(i + 1).is_some_and(u8::is_ascii_punctuation) {
                i += 2;
                continue;
            }
            if byte == closer {
                value.push(Index::new(
                    segment.start,
                    segment.start + i as isize - segment.padding,
                ));
                reader.advance(i as isize + 1);
                return Some(value);
            }
            if byte == opener {
                break 'lines;
            }
            i += 1;
        }
        reader.advance_line();
        value.push(segment.index());
    }
    reader.set_position(original.0, original.1);
    None
}
