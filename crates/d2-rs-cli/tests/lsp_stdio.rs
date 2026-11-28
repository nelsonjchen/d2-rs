// SPDX-License-Identifier: MPL-2.0

use serde_json::{Value, json};
use std::io::{BufRead, Cursor, Read, Write};
use std::process::{Command, Stdio};

fn d2() -> Command {
    Command::new(env!("CARGO_BIN_EXE_d2-rs"))
}

fn read_frame(reader: &mut impl BufRead) -> Value {
    let mut header = String::new();
    reader.read_line(&mut header).unwrap();
    let length: usize = header
        .strip_prefix("Content-Length: ")
        .and_then(|header| header.strip_suffix("\r\n"))
        .unwrap()
        .parse()
        .unwrap();
    header.clear();
    reader.read_line(&mut header).unwrap();
    assert_eq!(header, "\r\n");
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// The upstream TestLSPStdio exercises both spellings and consumes all stdout.
#[test]
fn lsp_only_writes_framed_responses_and_completes_shutdown() {
    for args in [&["lsp"][..], &["lsp", "--stdio"]] {
        let mut child = d2()
            .args(args)
            .env("D2_TIMEOUT", "invalid")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut input = child.stdin.take().unwrap();
            for body in [
                r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}"#,
                r#"{"jsonrpc":"2.0","method":"initialized","params":{}}"#,
                r#"{"jsonrpc":"2.0","id":"shutdown","method":"shutdown"}"#,
                r#"{"jsonrpc":"2.0","method":"exit"}"#,
            ] {
                write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        }
        let result = child.wait_with_output().unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        let mut stdout = Cursor::new(result.stdout);
        let initialize = read_frame(&mut stdout);
        assert_eq!(initialize["jsonrpc"], "2.0");
        assert_eq!(initialize["id"], 1);
        assert_eq!(
            initialize["result"]["serverInfo"],
            json!({"name": "d2", "version": "v0.10.0"})
        );
        assert_eq!(
            read_frame(&mut stdout),
            json!({"jsonrpc": "2.0", "id": "shutdown", "result": null})
        );
        assert_eq!(stdout.read(&mut [0]).unwrap(), 0);
    }
}

#[test]
fn lsp_rejects_premature_exit_and_oversized_frames() {
    for (input, diagnostic) in [
        (
            "",
            &b"err: language server exited before completing shutdown\n"[..],
        ),
        (
            "Content-Length: 16777217\r\n\r\n",
            &b"d2 lsp: message of 16777217 bytes exceeds the 16777216 byte limit\nerr: language server exited before completing shutdown\n"[..],
        ),
    ] {
        let mut child = d2()
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(result.stderr, diagnostic);
    }
}
