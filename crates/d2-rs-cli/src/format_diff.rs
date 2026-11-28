// SPDX-License-Identifier: MPL-2.0
// Copyright 2019 The Go Authors. All rights reserved.
// Unified hunk formatting follows go-udiff v0.4.2 unified.go.
// The upstream BSD-3-Clause license is reproduced in THIRD_PARTY_NOTICES.md.

mod lines;

use std::io::Write;
use std::path::Path;

const CONTEXT: usize = 3;

pub(super) fn unified(path: &str, input: &[u8], formatted: &[u8]) -> Vec<u8> {
    let before: Vec<_> = input.split_inclusive(|&byte| byte == b'\n').collect();
    let after: Vec<_> = formatted.split_inclusive(|&byte| byte == b'\n').collect();
    let edits = lines::edits(&before, &after);
    if edits.is_empty() {
        return Vec::new();
    }

    let path = if path == "-" {
        "stdin".to_owned()
    } else if let Ok(directory) = std::env::current_dir() {
        super::human_path_from(Path::new(path), &directory, None)
    } else {
        path.to_owned()
    };
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    let label = |side: char| {
        let name = format!("{side}/{path}");
        if path.contains(['\t', '\r', '\n', '"', '\\']) {
            d2_rs_core::quote_go_bytes(name.as_bytes())
        } else {
            name
        }
    };
    let mut output = Vec::new();
    writeln!(output, "--- {}\n+++ {}", label('a'), label('b')).unwrap();

    for hunk in edits.chunk_by(|left, right| right.before.start - left.before.end <= 2 * CONTEXT) {
        let first = &hunk[0];
        let last = hunk.last().unwrap();
        let leading = first.before.start.min(CONTEXT);
        let trailing = (before.len() - last.before.end).min(CONTEXT);
        let start_before = first.before.start - leading;
        let start_after = first.after.start - leading;
        let end_before = last.before.end + trailing;
        let end_after = last.after.end + trailing;
        write!(output, "@@").unwrap();
        write_range(&mut output, '-', start_before, end_before);
        write_range(&mut output, '+', start_after, end_after);
        writeln!(output, " @@").unwrap();

        let mut unchanged = start_before;
        for edit in hunk {
            write_lines(&mut output, b' ', &before[unchanged..edit.before.start]);
            write_lines(&mut output, b'-', &before[edit.before.clone()]);
            write_lines(&mut output, b'+', &after[edit.after.clone()]);
            unchanged = edit.before.end;
        }
        write_lines(&mut output, b' ', &before[unchanged..end_before]);
    }
    output
}

fn write_range(output: &mut Vec<u8>, side: char, start: usize, end: usize) {
    match end - start {
        0 if start == 0 => write!(output, " {side}0,0").unwrap(),
        0 | 1 => write!(output, " {side}{}", start + 1).unwrap(),
        count => write!(output, " {side}{},{count}", start + 1).unwrap(),
    }
}

fn write_lines(output: &mut Vec<u8>, sign: u8, lines: &[&[u8]]) {
    for line in lines {
        output.push(sign);
        output.extend_from_slice(line);
        if !line.ends_with(b"\n") {
            output.extend_from_slice(b"\n\\ No newline at end of file\n");
        }
    }
}
