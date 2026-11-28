// SPDX-License-Identifier: MPL-2.0

use serde_json::{Value, json};
use std::fs;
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

// D2 v0.10.0 d2lsp/lspserver/ast_test.go, TestDocumentLinks and
// TestInterpolatedAttributes, plus the release's URI escaping and UTF-16 ranges.
#[test]
fn lsp_links_follow_open_imports_and_literal_urls() {
    let root = std::env::temp_dir().join(format!("d2-lsp-links-{}", std::process::id()));
    fs::create_dir_all(root.join("directory.d2")).unwrap();
    fs::write(root.join("on disk [x]!.d2"), "x").unwrap();
    let main = reqwest::Url::from_file_path(root.join("main.d2")).unwrap();
    let overlay = reqwest::Url::from_file_path(root.join("new.d2")).unwrap();
    let open = |uri: &str, text: &str| {
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument":{"uri":uri,"languageId":"d2","version":1,"text":text}
        }})
    };
    let links = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/documentLink",
            "params":{"textDocument":{"uri":main.as_str()}}})
    };
    let mut child = d2()
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for message in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
            open(overlay.as_str(), "x"),
            open(
                main.as_str(),
                concat!(
                    "a: @\"on disk [x]!.d2\"\nb: @new\nc: @directory\nd: @missing\n",
                    "\"😀\".LiNK: \"https://example.org/😀\"\n",
                    "(a -> b)[0].link: \"http://example.org\"\n",
                    "e.\"icon\": https://example.org/fake.svg\n",
                    "f.icon: \"https://example.org/${x}\"\ng.link: layers.y",
                ),
            ),
            links(2),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":{"uri":overlay.as_str()}}}),
            links(3),
            json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
                "textDocument":{"uri":main.as_str(),"version":2},
                "contentChanges":[{"text":"a.link: https://example.org/updated"}]
            }}),
            links(4),
            json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ] {
            let body = message.to_string();
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut reader = Cursor::new(output.stdout.as_slice());
    let mut replies = std::collections::BTreeMap::new();
    while !reader.fill_buf().unwrap().is_empty() {
        let message = read_frame(&mut reader);
        if let Some(id) = message["id"].as_u64() {
            assert!(replies.insert(id, message).is_none());
        }
    }
    assert_eq!(replies.len(), 5);
    assert_eq!(
        replies[&1]["result"]["capabilities"]["documentLinkProvider"],
        json!({"resolveProvider":false})
    );
    let link = |line, start, end, target: &str| {
        json!({"range":{
            "start":{"line":line,"character":start},
            "end":{"line":line,"character":end}
        },"target":target})
    };
    let base = main.as_str().strip_suffix("/main.d2").unwrap();
    let mut expected = vec![
        link(0, 3, 21, &format!("{base}/on%20disk%20%5Bx%5D%21.d2")),
        link(1, 3, 7, overlay.as_str()),
        link(4, 11, 35, "https://example.org/😀"),
        link(5, 18, 38, "http://example.org"),
    ];
    assert_eq!(replies[&2]["result"], json!(expected));
    expected.remove(1);
    assert_eq!(replies[&3]["result"], json!(expected));
    assert_eq!(
        replies[&4]["result"],
        json!([link(0, 8, 35, "https://example.org/updated")])
    );
    assert_eq!(replies[&5]["result"], Value::Null);
}

#[test]
fn lsp_document_symbols_merge_declarations_and_follow_document_versions() {
    let uri = "untitled:outline";
    let document = json!({"uri": uri});
    let symbols = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/documentSymbol",
            "params":{"textDocument":document}})
    };
    let change = |version, text| {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange","params":{
            "textDocument":{"uri":uri,"version":version},"contentChanges":[{"text":text}]
        }})
    };
    let mut child = d2()
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for message in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"version":1,"text":
                    "x.shape: circle\nx: Server {a: {one}}\nX: {a: {two}; b}\na -> c: calls"}
            }}),
            symbols(2),
            change(2, "\"😀\""),
            symbols(3),
            change(1, "stale"),
            symbols(4),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":document}}),
            symbols(5),
            json!({"jsonrpc":"2.0","id":6,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ] {
            let body = message.to_string();
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    let mut reader = Cursor::new(output.stdout);
    let mut replies = std::collections::BTreeMap::new();
    while !reader.fill_buf().unwrap().is_empty() {
        let message = read_frame(&mut reader);
        if let Some(id) = message["id"].as_u64() {
            assert!(replies.insert(id, message).is_none());
        }
    }
    assert_eq!(replies.len(), 6);
    assert_eq!(
        replies[&1]["result"]["capabilities"]["documentSymbolProvider"],
        true
    );
    // D2 v0.10.0 d2lsp/lspserver/ast_test.go TestDocumentSymbols, with
    // release ranges for the implicit declaration, repeated maps and edit.
    let range =
        |a, b, c, d| json!({"start":{"line":a,"character":b},"end":{"line":c,"character":d}});
    let leaf = |name, line, start, end| {
        let range = range(line, start, line, end);
        json!({"name":name,"kind":19,"range":range,"selectionRange":range})
    };
    assert_eq!(
        replies[&2]["result"],
        json!([
            {"name":"x","detail":"Server","kind":19,
                "range":range(1, 0, 2, 16),"selectionRange":range(1, 0, 1, 1),
                "children":[
                    {"name":"a","kind":19,"range":range(1, 11, 2, 12),
                        "selectionRange":range(1, 11, 1, 12),
                        "children":[leaf("one", 1, 15, 18), leaf("two", 2, 8, 11)]},
                    leaf("b", 2, 14, 15)
                ]},
            {"name":"a -> c","detail":"calls","kind":25,
                "range":range(3, 0, 3, 13),"selectionRange":range(3, 0, 3, 6)}
        ])
    );
    assert_eq!(replies[&3]["result"], json!([leaf("\"😀\"", 0, 0, 4)]));
    assert_eq!(replies[&3]["result"], replies[&4]["result"]);
    assert_eq!(
        replies[&5]["error"],
        json!({"code":-32602,"message":"document is not open"})
    );
    assert_eq!(replies[&6]["result"], Value::Null);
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
