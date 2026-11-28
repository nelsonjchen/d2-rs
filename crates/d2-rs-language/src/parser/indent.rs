// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! Pinned d2parser indentation measured in columns.
use super::{decode_rune, is_space};
use std::borrow::Cow;

/// Remove up to the requested columns. A partially removed tab leaves a space.
pub fn split_leading_indent(s: &[u8], limit: usize) -> (usize, Cow<'_, [u8]>) {
    let mut columns = 0;
    let mut byte_offset = 0;
    while columns < limit && byte_offset < s.len() {
        let (r, width) = decode_rune(&s[byte_offset..]);
        if !is_space(r) {
            break;
        }
        byte_offset += width;
        columns += 1;
        if r == '\t' {
            if columns == limit {
                return (columns, [b" ", &s[byte_offset..]].concat().into());
            }
            columns += 1;
        }
    }
    (columns, Cow::Borrowed(&s[byte_offset..]))
}

pub fn trim_indent(s: &[u8], columns: usize) -> Vec<u8> {
    let mut result = Vec::with_capacity(s.len());
    for (index, line) in s.split(|b| *b == b'\n').enumerate() {
        if index > 0 {
            result.push(b'\n');
        }
        let (_, rest) = split_leading_indent(line, columns);
        result.extend_from_slice(&rest);
    }
    result
}

pub fn trim_common_indent(s: &[u8]) -> Vec<u8> {
    let mut common = usize::MAX;
    for line in s.split(|b| *b == b'\n') {
        let (columns, remainder) = split_leading_indent(line, usize::MAX);
        if remainder.is_empty() {
            continue;
        }
        if columns == 0 {
            return s.to_vec();
        }
        common = common.min(columns);
    }
    if common == usize::MAX {
        s.to_vec()
    } else {
        trim_indent(s, common)
    }
}

fn trim_right_space(mut s: &[u8]) -> &[u8] {
    while !s.is_empty() {
        let mut last = ('\u{fffd}', 1);
        for width in 1..=s.len().min(4) {
            let tail = &s[s.len() - width..];
            if let Ok(text) = std::str::from_utf8(tail) {
                let mut chars = text.chars();
                let r = chars.next().unwrap();
                if chars.next().is_none() {
                    last = (r, width);
                    break;
                }
            }
        }
        if !is_space(last.0) {
            break;
        }
        s = &s[..s.len() - last.1];
    }
    s
}

pub fn trim_space_after_last_newline(s: &[u8]) -> Vec<u8> {
    let Some(last) = s.iter().rposition(|b| *b == b'\n') else {
        return trim_right_space(s).to_vec();
    };
    let tail = trim_right_space(&s[last + 1..]);
    if tail.is_empty() {
        s[..last].to_vec()
    } else {
        [&s[..last + 1], tail].concat()
    }
}

#[cfg(test)]
#[cfg(feature = "oracle-fixtures")]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }
    #[test]
    fn pinned_go_indentation_bytes() {
        let report: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/indent.json"
        ))
        .unwrap();
        let requests = report["requests"].as_array().unwrap();
        let expected = report["reference"].as_array().unwrap();
        assert_eq!(requests.len(), expected.len());
        for (index, (r, expected)) in requests.iter().zip(expected).enumerate() {
            let bytes: Vec<u8> = r["hex"]
                .as_str()
                .unwrap()
                .as_bytes()
                .as_chunks::<2>()
                .0
                .iter()
                .map(|h| u8::from_str_radix(std::str::from_utf8(h).unwrap(), 16).unwrap())
                .collect();
            let maximum = r["max"].as_i64().unwrap();
            let (columns, rest) =
                split_leading_indent(&bytes, usize::try_from(maximum).unwrap_or(usize::MAX));
            let actual = json!({"indent":hex(&vec![b' '; columns]),"remainder":hex(&rest),
                "trim":hex(&trim_indent(&bytes,(maximum+1) as usize)),
                "common":hex(&trim_common_indent(&bytes)),"last":hex(&trim_space_after_last_newline(&bytes))});
            assert_eq!(&actual, expected, "case {index}: {r}");
        }
    }
}
