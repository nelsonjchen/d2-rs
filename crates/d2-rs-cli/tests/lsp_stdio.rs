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

// D2 v0.10.0 TestL74_ColorPresentation and TestTransparentColorPresentation.
#[test]
fn lsp_color_presentation_returns_d2_literals_and_preserves_the_edit_range() {
    let uri = "untitled:colors";
    let range = json!({"start":{"line":0,"character":17},"end":{"line":0,"character":20}});
    let presentation = |id, red, green, blue, alpha| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/colorPresentation","params":{
            "textDocument":{"uri":uri},"range":range,
            "color":{"red":red,"green":green,"blue":blue,"alpha":alpha}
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
        let mut send = |body: &str| {
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        };
        for message in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"version":1,"text":"\"😀\".style.fill: red\nb: {"}
            }}),
            presentation(2, 1.0, 0.0, 0.0, 0.5),
            presentation(3, -0.1, 0.5, 1.1, 1.0),
            presentation(4, 1.0, 0.0, 0.0, -0.0),
            json!({"jsonrpc":"2.0","id":7,"method":"textDocument/colorPresentation","params":{
                "textDocument":{"uri":uri},"range":range,"color":{"blue":[]}
            }}),
        ] {
            send(&message.to_string());
        }
        // Keep the JSON token spellings and duplicate keys that Value discards.
        for (id, fields) in [
            (8, r#""RANGE":{"start":{"LINE":2E00}}"#),
            (9, r#""color":{"blue":-1e400}"#),
            (
                10,
                concat!(
                    r#""position":{"line":-0},"color":{"alpha":1,"blue":0.5},"color":{"red":1},"#,
                    r#""range":{"end":{"line":2}},"range":{"end":{"character":4}}"#,
                ),
            ),
            (11, r#""color":{"red":[]},"color":{"red":1}"#),
            (12, r#""position":{"line":4e-0}"#),
        ] {
            send(&format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"textDocument/colorPresentation","params":{{"textDocument":{{"uri":"{uri}"}},{fields}}}}}"#
            ));
        }
        send(&format!(
            r#"{{"jsonrpc":"2.0","id":13,"params":{{"textDocument":{{"uri":"{uri}"}},"range":{{"end":{{"character":1e400}}}}}},"method":"textDocument/colorPresentation"}}"#
        ));
        for message in [
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":{"uri":uri}}}),
            presentation(5, 0.0, 0.0, 1.0, 1.0),
            json!({"jsonrpc":"2.0","id":6,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"exit"}),
        ] {
            send(&message.to_string());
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
    assert_eq!(replies.len(), 13);
    for (id, label) in [(2, "\"#ff0000\""), (3, "\"#0080ff\""), (4, "transparent")] {
        assert_eq!(
            replies[&id]["result"],
            json!([{"label":label,"textEdit":{"range":range,"newText":label}}])
        );
    }
    assert_eq!(
        replies[&5]["error"],
        json!({"code":-32602,"message":"document is not open"})
    );
    assert_eq!(replies[&6]["result"], Value::Null);
    assert_eq!(
        replies[&7]["error"],
        json!({"code":-32602,"message":
            "json: cannot unmarshal array into Go struct field colorPresentationParams.color.blue of type float64"})
    );
    for (id, error) in [
        (
            8,
            "number 2E00 into Go struct field colorPresentationParams.RANGE.start.LINE of type int",
        ),
        (
            9,
            "number -1e400 into Go struct field colorPresentationParams.color.blue of type float64",
        ),
        (
            11,
            "array into Go struct field colorPresentationParams.color.red of type float64",
        ),
        (
            12,
            "number 4e-0 into Go struct field textDocumentPositionParams.position.line of type int",
        ),
        (
            13,
            "number 1e400 into Go struct field colorPresentationParams.range.end.character of type int",
        ),
    ] {
        assert_eq!(
            replies[&id]["error"],
            json!({"code":-32602,"message":format!("json: cannot unmarshal {error}")})
        );
    }
    assert_eq!(
        replies[&10]["result"],
        json!([{"label":"\"#ff0080\"","textEdit":{
            "range":{"start":{"line":0,"character":0},"end":{"line":2,"character":4}},
            "newText":"\"#ff0080\""
        }}])
    );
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
    let definition = |id, line| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/definition",
            "params":{"textDocument":{"uri":main.as_str()},
                       "position":{"line":line,"character":5}}})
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
            definition(6, 0),
            definition(7, 1),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":{"uri":overlay.as_str()}}}),
            links(3),
            definition(8, 1),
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
    assert_eq!(replies.len(), 8);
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
    assert_eq!(
        replies[&1]["result"]["capabilities"]["definitionProvider"],
        true
    );
    // D2 v0.10.0 TestImportedDefinitions/L50_Import opens the imported
    // document at the origin. It also accepts an unsaved open buffer.
    let location = |uri: &str| {
        json!({"uri":uri, "range":{
            "start":{"line":0,"character":0},"end":{"line":0,"character":0}
        }})
    };
    assert_eq!(
        replies[&6]["result"],
        location(&format!("{base}/on%20disk%20%5Bx%5D%21.d2"))
    );
    assert_eq!(replies[&7]["result"], location(overlay.as_str()));
    assert_eq!(replies[&8]["result"], Value::Null);
}

// D2 v0.10.0 TestKeywordHover, with a recovering parse and a UTF-16 key range.
#[test]
fn lsp_keyword_hover_follows_document_versions_and_client_markup() {
    let uri = "untitled:hover";
    let hover = |id| {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/hover",
            "params":{"textDocument":{"uri":uri}, "position":{"line":0,"character":7}}})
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
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "capabilities":{"textDocument":{"hover":{"contentFormat":["plaintext"]}}}
            }}),
            json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument":{"uri":uri,"version":1,"text":"\"😀\".SHApe: circle\nb: {"}
            }}),
            hover(2),
            change(2, "\"😀\".LiNK: layers.example\nb: {"),
            hover(3),
            change(1, "a"),
            hover(4),
            change(3, "\"😀\".\"link\": layers.example\nb: {"),
            hover(5),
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
    assert_eq!(replies[&1]["result"]["capabilities"]["hoverProvider"], true);
    let plaintext = |value, end| {
        json!({"contents":{"kind":"plaintext","value":value},"range":{
            "start":{"line":0,"character":5}, "end":{"line":0,"character":end}
        }})
    };
    assert_eq!(
        replies[&2]["result"],
        plaintext(
            "shape (attribute)\n\nWhat the node looks like, such as `cylinder`, `person`, `queue`, `sql_table`, `class` or `sequence_diagram`. Default `rectangle`.",
            10
        )
    );
    assert_eq!(
        replies[&3]["result"],
        plaintext(
            "link (attribute)\n\nURL to open when the shape is clicked, or a board path such as `layers.detail`.",
            9
        )
    );
    assert_eq!(replies[&3]["result"], replies[&4]["result"]);
    assert_eq!(replies[&5]["result"], Value::Null);
    assert_eq!(replies[&6]["result"], Value::Null);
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

fn lsp_session(messages: &[Value]) -> std::collections::BTreeMap<u64, Value> {
    let mut child = d2()
        .arg("lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for message in messages {
            let body = message.to_string();
            write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut reader = Cursor::new(output.stdout);
    let mut replies = std::collections::BTreeMap::new();
    while !reader.fill_buf().unwrap().is_empty() {
        let message = read_frame(&mut reader);
        if let Some(id) = message["id"].as_u64() {
            replies.insert(id, message);
        }
    }
    replies
}

fn lsp_range(line: u32, start: u32, end: u32) -> Value {
    json!({"start":{"line":line,"character":start},"end":{"line":line,"character":end}})
}

// D2 v0.10.0 navigation_test.go (L46, L52, L55, L56), rename_test.go and
// colors_test.go: the IR reference index behind definition, references,
// symbol hover, prepareRename, rename and documentColor.
#[test]
fn lsp_reference_index_navigates_and_renames_shapes() {
    let uri = "untitled:refs";
    let text = "vars: {env: prod}\nx: X {style.fill: ${env}}\nx.a\na.x\nx -> y\ny.style.stroke: \"#ff0000\"\n";
    let td = json!({"uri": uri});
    let at = |id: u64, method: &str, line: u32, character: u32, extra: Value| {
        let mut params =
            json!({"textDocument": td, "position": {"line": line, "character": character}});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
    };
    let replies = lsp_session(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{
            "workspace":{"workspaceEdit":{"documentChanges":true}}}}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"d2","version":3,"text":text}}}),
        at(2, "textDocument/definition", 4, 0, json!({})),
        at(3, "textDocument/definition", 1, 21, json!({})),
        at(
            4,
            "textDocument/references",
            1,
            0,
            json!({"context":{"includeDeclaration":true}}),
        ),
        at(
            5,
            "textDocument/references",
            1,
            0,
            json!({"context":{"includeDeclaration":false}}),
        ),
        at(6, "textDocument/hover", 4, 0, json!({})),
        at(7, "textDocument/prepareRename", 4, 0, json!({})),
        at(8, "textDocument/prepareRename", 1, 7, json!({})),
        at(9, "textDocument/rename", 4, 0, json!({"newName":"z"})),
        at(10, "textDocument/rename", 4, 0, json!({"newName":"y"})),
        at(11, "textDocument/rename", 1, 7, json!({"newName":"z"})),
        json!({"jsonrpc":"2.0","id":12,"method":"textDocument/documentColor","params":{"textDocument":td}}),
        json!({"jsonrpc":"2.0","id":13,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let caps = &replies[&1]["result"]["capabilities"];
    assert_eq!(caps["referencesProvider"], true);
    assert_eq!(caps["colorProvider"], true);
    assert_eq!(caps["renameProvider"], json!({"prepareProvider": true}));
    let location = |range| json!({"uri": uri, "range": range});
    assert_eq!(replies[&2]["result"], location(lsp_range(1, 0, 1)));
    assert_eq!(replies[&3]["result"], location(lsp_range(0, 7, 10)));
    let x = [lsp_range(1, 0, 1), lsp_range(2, 0, 1), lsp_range(4, 0, 1)].map(location);
    assert_eq!(replies[&4]["result"], json!(x));
    assert_eq!(replies[&5]["result"], json!(x[1..]));
    assert_eq!(
        replies[&6]["result"],
        json!({"contents":{"kind":"markdown","value":"**x** (shape)\n\nlabel: X\n3 references"},
            "range": lsp_range(4, 0, 1)})
    );
    assert_eq!(
        replies[&7]["result"],
        json!({"range": lsp_range(4, 0, 1), "placeholder": "x"})
    );
    assert_eq!(replies[&8]["result"], Value::Null);
    let edits = [lsp_range(1, 0, 1), lsp_range(2, 0, 1), lsp_range(4, 0, 1)]
        .map(|range| json!({"range": range, "newText": "z"}));
    assert_eq!(
        replies[&9]["result"],
        json!({"documentChanges":[{"textDocument":{"uri":uri,"version":3},"edits":edits}]})
    );
    assert_eq!(
        replies[&10]["error"],
        json!({"code":-32803,"message":"\"y\" already exists in this container"})
    );
    assert_eq!(
        replies[&11]["error"],
        json!({"code":-32803,"message":"only shapes can be renamed"})
    );
    assert_eq!(
        replies[&12]["result"],
        json!([{"range": lsp_range(5, 16, 25), "color": {"red":1,"green":0,"blue":0,"alpha":1}}])
    );
}

// Go decodes request parameters with encoding/json: type errors keep its
// message, root struct name and the field spelling the client sent.
#[test]
fn lsp_parameter_errors_use_go_json_messages() {
    let uri = "untitled:params";
    let td = json!({"uri": uri});
    let request = |id: u64, method: &str, params: Value| json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
    let replies = lsp_session(&[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}),
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri":uri,"languageId":"d2","version":1,"text":"x -> y\n"}}}),
        request(2, "textDocument/hover", json!("notanobject")),
        request(
            3,
            "textDocument/hover",
            json!({"textDocument": td, "Position": {"Line": "a"}}),
        ),
        request(
            4,
            "textDocument/references",
            json!({"textDocument": td,
            "position": {"line": 0, "character": 0}, "context": {"includeDeclaration": "yes"}}),
        ),
        request(
            5,
            "textDocument/rename",
            json!({"textDocument": td,
            "position": {"line": 0, "character": 0}, "newName": 3}),
        ),
        request(
            6,
            "textDocument/rename",
            json!({"textDocument": td,
            "position": {"line": 0, "character": 0}, "newName": "q"}),
        ),
        json!({"jsonrpc":"2.0","id":7,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let error = |id: u64| {
        replies[&id]["error"]["message"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(
        error(2),
        "json: cannot unmarshal string into Go value of type lspserver.textDocumentPositionParams"
    );
    assert_eq!(
        error(3),
        "json: cannot unmarshal string into Go struct field textDocumentPositionParams.Position.Line of type int"
    );
    assert_eq!(
        error(4),
        "json: cannot unmarshal string into Go struct field referenceParams.context.includeDeclaration of type bool"
    );
    assert_eq!(
        error(5),
        "json: cannot unmarshal number into Go struct field renameParams.newName of type string"
    );
    // Without documentChanges support the edit is a plain changes map.
    let edits = [lsp_range(0, 0, 1)].map(|range| json!({"range": range, "newText": "q"}));
    assert_eq!(replies[&6]["result"], json!({"changes": {uri: edits}}));
}

// server.go initialize decodes its anonymous capabilities struct with
// encoding/json; a type error leaves the server uninitialized.
#[test]
fn lsp_initialize_rejects_mistyped_capabilities_like_go() {
    let initialize = |id: u64, params: Value| json!({"jsonrpc":"2.0","id":id,"method":"initialize","params":params});
    let replies = lsp_session(&[
        initialize(1, json!({"capabilities": 3})),
        initialize(
            2,
            json!({"capabilities": {"textDocument": {"hover": {"contentFormat": "markdown"}}}}),
        ),
        initialize(
            3,
            json!({"Capabilities": {"Workspace": {"WorkspaceEdit": {"DocumentChanges": "y"}}}}),
        ),
        initialize(4, json!({})),
        json!({"jsonrpc":"2.0","id":5,"method":"shutdown"}),
        json!({"jsonrpc":"2.0","method":"exit"}),
    ]);
    let workspace = "struct { WorkspaceEdit struct { DocumentChanges bool }; DidChangeWatchedFiles struct { DynamicRegistration bool } }";
    let document = "struct { Hover struct { ContentFormat []string } }";
    assert_eq!(
        replies[&1]["error"],
        json!({"code": -32602, "message": format!(
            "json: cannot unmarshal number into Go struct field .capabilities of type struct {{ Workspace {workspace}; TextDocument {document} }}"
        )})
    );
    assert_eq!(
        replies[&2]["error"]["message"],
        "json: cannot unmarshal string into Go struct field .capabilities.textDocument.hover.contentFormat of type []string"
    );
    assert_eq!(
        replies[&3]["error"]["message"],
        "json: cannot unmarshal string into Go struct field .Capabilities.Workspace.WorkspaceEdit.DocumentChanges of type bool"
    );
    assert_eq!(
        replies[&4]["result"]["capabilities"]["referencesProvider"],
        true
    );
}
