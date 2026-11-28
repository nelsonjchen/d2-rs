// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Block strings and comments with exact, overlapping delimiters.
use super::*;
use d2_rs_core::ast::{BlockComment, BlockString, ByteString};
impl<R: RuneReader> Parser<R> {
    /// The three opening quotes must already have been consumed.
    pub fn parse_block_comment(&mut self) -> BlockComment {
        let start = (0..3).fold(self.position, |p, _| p.subtract('"', self.utf16_positions));
        let mut comment = BlockComment {
            range: Range {
                path: self.path.clone(),
                start,
                ..Default::default()
            },
            ..Default::default()
        };
        self.depth += 1;
        let closed = if self.skip_block_whitespace().is_some() {
            let (value, closed) = self.read_block_body(String::new(), "\"\"\"");
            comment.value = value;
            closed
        } else {
            false
        };
        if !closed {
            self.error(
                start,
                self.reader_position,
                "block comments must be terminated with \"\"\"",
            );
        }
        self.depth -= 1;
        comment.range.end = self.position;
        comment
    }

    pub fn parse_block_string(&mut self) -> BlockString {
        let mut block = BlockString {
            range: Range {
                path: self.path.clone(),
                start: self.position.subtract('|', self.utf16_positions),
                ..Default::default()
            },
            ..Default::default()
        };
        self.depth += 1;
        if !self.parse_block_contents(&mut block) {
            self.error(
                block.range.start,
                self.reader_position,
                &format!("block string must be terminated with {}|", block.quote),
            );
        }
        self.depth -= 1;
        block.range.end = self.position;
        block
    }

    fn parse_block_contents(&mut self, block: &mut BlockString) -> bool {
        loop {
            let Some(r) = self.peek() else {
                return false;
            };
            if is_space(r) {
                self.rewind();
                break;
            }
            self.commit();
            if block.tag.is_empty() && !unicode::is_letter_or_digit(r) && r != '_' {
                block.quote.push(r);
            } else {
                block.tag.push(r);
            }
        }
        if block.tag.is_empty() {
            block.tag = "md".into();
        }
        let Some(on_next_line) = self.skip_block_whitespace() else {
            return false;
        };
        let indent = if on_next_line {
            String::new()
        } else {
            // Inline content has the same implicit indent as a nested block.
            " ".repeat(self.depth * 2)
        };
        let (value, closed) = self.read_block_body(indent, &format!("{}|", block.quote));
        block.value = value;
        closed
    }

    /// Skip through the first newline or leave the first non-space rune unread.
    fn skip_block_whitespace(&mut self) -> Option<bool> {
        loop {
            let r = self.peek()?;
            if !is_space(r) {
                self.rewind();
                return Some(false);
            }
            self.commit();
            if r == '\n' {
                return Some(true);
            }
        }
    }

    /// The prefix table lets partial delimiter matches overlap without rereading.
    fn read_block_body(&mut self, mut body: String, delimiter: &str) -> (ByteString, bool) {
        let end: Vec<_> = delimiter.chars().collect();
        let mut prefix = vec![0; end.len()];
        let advance = |prefix: &[usize], mut matched: usize, rune| {
            while matched > 0 && rune != end[matched] {
                matched = prefix[matched - 1];
            }
            matched + usize::from(rune == end[matched])
        };
        for i in 1..end.len() {
            prefix[i] = advance(&prefix, prefix[i - 1], end[i]);
        }
        let mut matched = 0;
        while matched < end.len() {
            let Some(rune) = self.read() else { break };
            body.push(rune);
            matched = advance(&prefix, matched, rune);
        }
        let closed = matched == end.len();
        if closed {
            body.truncate(body.len() - delimiter.len());
        }
        let value =
            indent::trim_common_indent(&indent::trim_space_after_last_newline(body.as_bytes()));
        (value.into(), closed)
    }
}
