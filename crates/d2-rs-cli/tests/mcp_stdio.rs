// SPDX-License-Identifier: MPL-2.0
//! Native CLI witnesses from Go D2 v0.10.0 e2etests-cli/mcp_test.go
//! and d2cli/mcp_{path,transport,render}_test.go.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn d2() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
    for key in ["D2_MCP_ROOT", "D2_MCP_NO_UI", "D2_MCP_TIMEOUT"] {
        command.env_remove(key);
    }
    command
}

fn request(id: i32, method: &str, params: Value) -> Value {
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

fn call(id: i32, tool: &str, arguments: Value) -> Value {
    request(id, "tools/call", json!({"name":tool,"arguments":arguments}))
}

fn initialize() -> [Value; 2] {
    [
        request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-06-18","capabilities":{},
                "clientInfo":{"name":"test","version":"0"}}),
        ),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
    ]
}

fn transcript(command: Command, messages: impl IntoIterator<Item = Value>) -> BTreeMap<i64, Value> {
    let (replies, stderr) = transcript_with_stderr(command, messages);
    assert!(stderr.is_empty(), "{stderr}");
    replies
}

fn transcript_with_stderr(
    mut command: Command,
    messages: impl IntoIterator<Item = Value>,
) -> (BTreeMap<i64, Value>, String) {
    let mut child = command
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    for message in messages {
        writeln!(input, "{message}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let mut replies = BTreeMap::new();
    for line in output.stdout.as_slice().lines() {
        let reply: Value = serde_json::from_str(&line.unwrap()).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        let id = reply["id"].as_i64().unwrap();
        assert!(replies.insert(id, reply).is_none());
    }
    (replies, String::from_utf8(output.stderr).unwrap())
}

#[test]
fn mcp_flushes_pipeline_checks_after_stdin_closes() {
    let messages = initialize().into_iter().chain([
        request(2, "tools/list", json!({})),
        call(3, "check", json!({"source":"a->b","fmt":true})),
        call(
            4,
            "check",
            json!({"source":"éé.shape: database","fmt":true}),
        ),
        call(5, "check", json!({"source":"a: {","fmt":true})),
        call(6, "unavailable", json!({})),
    ]);
    let replies = transcript(d2(), messages);
    assert_eq!(replies.len(), 6);
    let init = &replies[&1]["result"];
    assert_eq!(init["serverInfo"]["name"], "d2");
    assert_eq!(init["protocolVersion"], "2025-06-18");
    assert_eq!(init["capabilities"], json!({"tools":{},"resources":{}}));
    let tools = replies[&2]["result"]["tools"].as_array().unwrap();
    assert_eq!(
        tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["guide", "check", "lint_motion", "render", "storyboard"]
    );
    assert_eq!(tools[3]["_meta"]["ui"]["resourceUri"], "ui://d2/viewer");
    assert_eq!(
        replies[&3]["result"]["structuredContent"],
        json!({
            "ok":true,"diagnostics":[],"warnings":[],"shapes":2,"connections":1,
            "formatted":"a -> b\n","changed":true,
        })
    );
    let invalid = &replies[&4]["result"];
    assert_eq!(invalid["isError"], true);
    assert_eq!(
        invalid["structuredContent"]["diagnostics"],
        json!([{
            "file":"inline.d2","line":1,"column":13,"end_line":1,"end_column":21,
            "message":"unknown shape \"database\"","severity":"error",
        }])
    );
    assert_eq!(
        invalid["structuredContent"]["formatted"],
        "éé.shape: database\n"
    );
    assert_eq!(replies[&5]["result"]["isError"], true);
    assert!(
        replies[&5]["result"]["structuredContent"]
            .get("formatted")
            .is_none()
    );
    assert_eq!(
        replies[&6]["error"],
        json!({"code":-32602,"message":"unknown tool \"unavailable\""})
    );
}

#[test]
fn mcp_discovers_on_an_open_stdio_connection() {
    let mut child = d2()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"test","version":"0"},
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    for message in [
        request(1, "server/discover", json!({"_meta":meta})),
        request(2, "resources/list", json!({"_meta":meta})),
        request(
            3,
            "resources/read",
            json!({"_meta":meta,"uri":"ui://d2/viewer"}),
        ),
    ] {
        writeln!(input, "{message}").unwrap();
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], message["id"]);
        let result = &reply["result"];
        assert_eq!(result["resultType"], "complete");
        assert_eq!(
            result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "d2"
        );
        match message["id"].as_i64().unwrap() {
            1 => assert!(
                result["supportedVersions"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("2025-06-18"))
            ),
            2 => assert_eq!(result["resources"][0]["uri"], "ui://d2/viewer"),
            3 => assert!(
                result["contents"][0]["text"]
                    .as_str()
                    .unwrap()
                    .contains("<html")
            ),
            _ => unreachable!(),
        }
    }
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn mcp_reads_multiline_objects_and_legacy_batches_before_eof() {
    let mut child = d2()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut receive = || -> Value {
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        serde_json::from_str(&line).unwrap()
    };

    let [mut init, initialized] = initialize();
    init["params"]["protocolVersion"] = json!("2025-03-26");
    let pretty = serde_json::to_string_pretty(&init)
        .unwrap()
        .replace('\n', "\r\n");
    write!(input, "\r\n{pretty}\r\n").unwrap();
    assert_eq!(receive()["result"]["protocolVersion"], "2025-03-26");

    let batch = json!([request(3, "ping", json!({})), request(2, "ping", json!({}))]);
    writeln!(input, "{initialized}\n{batch:#}").unwrap();
    assert_eq!(
        receive(),
        json!([
            {"jsonrpc":"2.0","id":3,"result":{}},
            {"jsonrpc":"2.0","id":2,"result":{}},
        ])
    );

    writeln!(input, "{}", request(4, "ping", json!({}))).unwrap();
    assert_eq!(receive(), json!({"jsonrpc":"2.0","id":4,"result":{}}));
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn mcp_keeps_frames_after_carriage_returns_on_the_same_input_line() {
    let mut child = d2()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let first = request(1, "ping", json!({}));
    let surrogate = r#"{"jsonrpc":"2.0","method":"ping","id":"\ud800"}"#;
    let multiline = request(3, "ping", json!({}));
    let next = request(4, "ping", json!({}));
    let last = request(5, "ping", json!({}));
    // The following physical line also makes the test fail promptly if the
    // reader drops a buffered frame while stdin stays open.
    write!(
        input,
        "{first}\r\t{surrogate}\r{multiline:#}\r{next}\r\n{last}\n"
    )
    .unwrap();
    let mut seen = BTreeSet::new();
    loop {
        let mut line = String::new();
        assert!(output.read_line(&mut line).unwrap() > 0);
        let reply: Value = serde_json::from_str(&line).unwrap();
        let id = &reply["id"];
        assert_eq!(reply, json!({"jsonrpc":"2.0","id":id,"result":{}}),);
        assert!(seen.insert(id.to_string()));
        if *id == 5 {
            break;
        }
    }
    assert_eq!(
        seen,
        [json!(1), json!("�"), json!(3), json!(4), json!(5)]
            .into_iter()
            .map(|id| id.to_string())
            .collect(),
    );
    drop(input);
    assert!(child.wait().unwrap().success());
}

#[test]
fn mcp_checks_trailing_data_only_inside_the_sdk_decoder_buffer() {
    // Go 1.27's decoder grows its buffer to fit a long frame. After a short
    // physical line, the retained newline takes up the first byte.
    for (preamble, frame_len) in [(false, 512), (true, 511)] {
        let mut child = d2()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let mut receive = || {
            let mut line = String::new();
            assert!(output.read_line(&mut line).unwrap() > 0);
            serde_json::from_str::<Value>(&line).unwrap()
        };

        if preamble {
            writeln!(input, "{}", request(1, "ping", json!({}))).unwrap();
            assert_eq!(receive(), json!({"jsonrpc":"2.0","id":1,"result":{}}));
        }
        let mut frame = request(2, "ping", json!({"padding":""}));
        frame["params"]["padding"] = json!("x".repeat(frame_len - frame.to_string().len()));
        let next = request(3, "ping", json!({}));
        writeln!(input, "{frame} {next}").unwrap();
        for id in [2, 3] {
            assert_eq!(receive(), json!({"jsonrpc":"2.0","id":id,"result":{}}));
        }
        drop(input);
        assert!(child.wait().unwrap().success());
    }
}

#[test]
fn mcp_reports_transport_failures_on_stderr() {
    // go-sdk mcp/transport.go rejects malformed frames before dispatch and
    // d2cli/mcp.go sends the session error to the text logger on stderr.
    for (input, message) in [
        ("{", "unexpected EOF"),
        ("{\n  \"jsonrpc\":\"2.0\",\n  \"id\":", "unexpected EOF"),
        (
            "{x}\n",
            "invalid character 'x' looking for beginning of object key string",
        ),
        (
            "{\n\"jsonrpc\":\"2.0\",\n\"id\":?\n}\n",
            "invalid character '?' looking for beginning of value",
        ),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"} \n",
            "invalid trailing data at the end of stream",
        ),
        ("[]\n", "empty batch"),
        (
            "{\"jsonrpc\":\"2.0\",\"id\":true,\"method\":\"ping\"}\n",
            "parse error: invalid ID type bool",
        ),
        (
            "[{\"jsonrpc\":\"2.0\",\"id\":\"same\",\"method\":\"ping\"},{\"jsonrpc\":\"2.0\",\"id\":\"same\",\"method\":\"ping\"}]\n",
            "duplicate message ID {\"same\"}",
        ),
    ] {
        let mut child = d2()
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1), "{input:?}");
        assert!(output.stdout.is_empty(), "{input:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        let (event, fatal) = stderr.split_once('\n').unwrap();
        let (timestamp, record) = event.split_once(' ').unwrap();
        assert!(timestamp.starts_with("time="));
        let quoted = serde_json::to_string(message).unwrap();
        assert_eq!(
            record,
            format!("level=ERROR msg=\"server session ended with error\" error={quoted}"),
        );
        assert_eq!(fatal, format!("err: {message}\n"));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn mcp_root_checks_requested_and_opened_file_types() {
    use std::{fs, os::unix::fs::symlink};
    let dir = std::env::temp_dir().join(format!("d2-rs-mcp-root-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("example.D2"), "x->y").unwrap();
    fs::write(dir.join("notes.txt"), "must not be compiled").unwrap();
    symlink("example.D2", dir.join("alias.d2")).unwrap();
    symlink("notes.txt", dir.join("notes.d2")).unwrap();
    symlink("../outside.d2", dir.join("escape.d2")).unwrap();
    let utf16 = "éé.shape: database"
        .encode_utf16()
        .flat_map(u16::to_le_bytes);
    fs::write(
        dir.join("child.d2"),
        [0xff, 0xfe].into_iter().chain(utf16).collect::<Vec<_>>(),
    )
    .unwrap();
    fs::write(dir.join("entry.d2"), "...@child\n").unwrap();

    let mut command = d2();
    command
        .env("D2_MCP_ROOT", &dir)
        .env("D2_MCP_NO_UI", "true")
        .env("D2_MCP_TIMEOUT", "600");
    let replies = transcript(
        command,
        initialize().into_iter().chain([
            request(2, "tools/list", json!({})),
            call(3, "check", json!({"path":"alias.d2","fmt":true})),
            call(4, "check", json!({"path":"notes.d2"})),
            call(5, "check", json!({"source":"a: @notes"})),
            call(6, "check", json!({"path":"escape.d2"})),
            call(7, "check", json!({"path":"entry.d2"})),
        ]),
    );
    fs::remove_dir_all(dir).unwrap();

    assert_eq!(replies[&1]["result"]["capabilities"], json!({"tools":{}}));
    assert!(replies[&2]["result"]["tools"][3].get("_meta").is_none());
    assert_eq!(
        replies[&3]["result"]["structuredContent"]["formatted"],
        "x -> y\n"
    );
    for id in [4, 5] {
        assert!(
            replies[&id]["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("expected a .d2 file")
        );
    }
    assert_eq!(replies[&6]["result"]["isError"], true);
    let error = &replies[&7]["result"]["structuredContent"]["diagnostics"][0];
    assert!(
        error["file"].as_str().unwrap().ends_with("child.d2"),
        "{error}"
    );
    assert_eq!(error["column"], 13);
    assert_eq!(error["end_column"], 21);
}

#[test]
fn mcp_text_bounds_dense_canvas_and_inserted_label_rows() {
    let multiline_label = "\\n".repeat(63);
    let expanded = format!(
        "box: \"\"; box.width: 12000; box.height: 13500\n\
         seq: {{shape: sequence_diagram; a -> b: \"initializing...{multiline_label}reply\"}}"
    );
    let (replies, stderr) = transcript_with_stderr(
        d2(),
        initialize().into_iter().chain([
            call(
                2,
                "render",
                json!({"source":"a: {width: 20000; height: 20000}","format":"txt"}),
            ),
            call(3, "render", json!({"source":expanded,"format":"txt"})),
            call(4, "render", json!({"source":"a -> b","format":"txt"})),
        ]),
    );
    for id in [2, 3] {
        assert_eq!(
            replies[&id]["result"],
            json!({
                "isError": true,
                "content": [{"type":"text","text":"text canvas exceeds limit of 1048576 cells"}],
                "structuredContent": {"ok":false,"diagnostics":[],"warnings":[]},
            })
        );
    }
    assert_eq!(replies[&4]["result"]["structuredContent"]["ok"], true);
    assert!(
        replies[&4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("┌")
    );
    // d2lib.Compile logs the legacy shape before the text canvas fails.
    assert_eq!(
        stderr,
        "warn: inline.d2:2:14: shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".\n"
    );
}

#[test]
fn mcp_render_returns_the_requested_media_and_correct_board() {
    use base64::Engine as _;
    let replies = transcript(
        d2(),
        initialize().into_iter().chain([
            call(2, "render", json!({"source":"a -> b","format":"txt"})),
            call(3, "render", json!({"source":"a -> b","max_dimension":256})),
            call(
                4,
                "render",
                json!({"source":"layers: {api: {a -> b}}","target":"api","format":"svg"}),
            ),
            call(
                5,
                "render",
                json!({"source":"layers: {api: {x}}","target":"missing"}),
            ),
        ]),
    );
    let art = &replies[&2]["result"];
    assert_eq!(art["structuredContent"]["layout"], "elk");
    assert!(art["content"][0]["text"].as_str().unwrap().contains("┌"));
    let image = &replies[&3]["result"];
    let encoded = image["content"][0]["data"].as_str().unwrap();
    let png = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .unwrap();
    assert_eq!(image["content"][0]["mimeType"], "image/png");
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let dimensions: Vec<_> = png[16..24]
        .chunks_exact(4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        .collect();
    assert_eq!(dimensions.iter().copied().max(), Some(256));
    assert_eq!(image["structuredContent"]["image_width"], dimensions[0]);
    assert_eq!(image["structuredContent"]["image_height"], dimensions[1]);
    let svg = &replies[&4]["result"];
    assert_eq!(svg["structuredContent"]["board"], "api");
    assert_eq!(svg["structuredContent"]["boards"], json!([]));
    assert_eq!(svg["content"][0]["text"], svg["_meta"]["com.d2lang/svg"]);
    assert!(
        svg["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("data-d2-version=\"v0.10.1\"")
    );
    assert_eq!(
        replies[&5]["result"]["content"][0]["text"],
        "board \"missing\" not found. Boards: layers.api"
    );
}

#[test]
fn mcp_render_replays_the_predecessor_step_layout() {
    // d2cli/mcp_render.go compileForRender sets LayoutReuse: a step whose
    // layout inputs equal its predecessor's keeps that geometry, although
    // ELK alone would move this self-loop label clear of the rounder bend.
    let source = "a -> a: a fairly long loop label text\nb\nsteps: {\n  s1: {(a -> a)[0].style.border-radius: 0}\n  s2: {(a -> a)[0].style.border-radius: 20}\n}\n";
    let replies = transcript(
        d2(),
        initialize().into_iter().chain([
            call(
                2,
                "render",
                json!({"source":source,"format":"svg","layout":"elk"}),
            ),
            call(
                3,
                "render",
                json!({"source":source,"format":"svg","layout":"elk","target":"steps.s2"}),
            ),
        ]),
    );
    let label = |id: i64| {
        let svg = replies[&id]["result"]["content"][0]["text"]
            .as_str()
            .unwrap();
        let end = svg.find(">a fairly long loop label text<").unwrap();
        let start = svg[..end].rfind("<text").unwrap();
        svg[start..end].split(" class=").next().unwrap().to_owned()
    };
    assert_eq!(label(3), label(2));
}

#[test]
fn mcp_check_advertises_v0_10_1_warnings_and_the_guide_uses_source_spellings() {
    let replies = transcript(
        d2(),
        initialize().into_iter().chain([
            request(2, "tools/list", json!({})),
            call(3, "guide", json!({"topic": "reference"})),
            call(4, "guide", json!({})),
            call(
                5,
                "check",
                json!({"source":"x -> y","layout":"tala","warn":["unmatched-glob","overwritten-style"]}),
            ),
            call(6, "check", json!({"source":"x -> y","warn":["nope"]})),
            call(7, "check", json!({"source":"x -> y","layout":"nope"})),
            call(8, "check", json!({"source":"x -> y","warn":[1]})),
        ]),
    );
    let instructions = replies[&1]["result"]["instructions"].as_str().unwrap();
    assert!(instructions.contains(
        "Use check for source errors and advisory warnings. For animated diagrams, use storyboard to see the timeline in one image and lint_motion to find pacing and continuity issues."
    ));
    let check = replies[&2]["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tool| tool["name"] == "check")
        .unwrap();
    assert_eq!(
        check["description"],
        "Check D2 source without rendering. Returns errors and advisory warnings with source positions. Warnings include a rule code. Set fmt to true to also get the canonically formatted source."
    );
    assert_eq!(
        check["inputSchema"]["properties"]["warn"]["items"]["enum"],
        json!(["unmatched-glob", "overwritten-style"])
    );
    assert_eq!(
        check["outputSchema"]["required"],
        json!(["ok", "diagnostics", "warnings"])
    );
    assert!(
        check["outputSchema"]["properties"]["diagnostics"]["items"]["description"]
            .as_str()
            .unwrap()
            .contains("UTF-8 byte columns")
    );
    let reference = replies[&3]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(reference.contains(
        "sql-table, image, sequence_diagram, sequence-diagram, sequence-diagram-checkpoint, edge-group, actor-group, actor, hierarchy"
    ));
    assert!(reference.contains("animated, annotation, bold"));
    assert!(reference.contains("Set with `vars.d2-config.theme` or the render tool's `theme`."));
    assert!(reference.contains(
        "layout-engine, theme, dark-theme, sketch, pad, center, scale, animate-interval, animate-duration, animate-progress, animate-progress-color, force-appendix, theme-overrides, dark-theme-overrides, data"
    ));
    assert!(reference.contains(
        "animated: `true` or `false`. Makes a shape float or animates the dashes on a connection"
    ));
    let core = replies[&4]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(core.contains("Call `check` to validate source without rendering."));
    assert!(core.contains("{shape: stored-data}"));
    assert!(core.contains("shape: sequence-diagram"));
    assert!(core.contains("icon.style.animated: 2/s"));
    assert!(core.contains("constraint: primary-key"));
    let checked = &replies[&5]["result"];
    assert_ne!(checked["isError"], true);
    assert_eq!(checked["structuredContent"]["ok"], true);
    assert_eq!(checked["structuredContent"]["warnings"], json!([]));
    assert_eq!(checked["structuredContent"]["shapes"], 2);
    assert_eq!(checked["structuredContent"]["connections"], 1);
    assert_eq!(
        replies[&6]["result"]["content"][0]["text"],
        "validating \"arguments\": validating root: validating /properties/warn: validating /properties/warn/items: enum: nope does not equal any of: [unmatched-glob overwritten-style]"
    );
    assert_eq!(
        replies[&7]["result"]["content"][0]["text"],
        "validating \"arguments\": validating root: validating /properties/layout: enum: nope does not equal any of: [dagre elk tala]"
    );
    assert_eq!(
        replies[&8]["result"]["content"][0]["text"],
        "validating \"arguments\": validating root: validating /properties/warn: validating /properties/warn/items: type: 1 has type \"integer\", want \"string\""
    );
}

#[test]
fn mcp_check_reports_and_render_logs_source_warnings() {
    // v0.10.1 mcp_check.go compiles with CheckSourceWarnings and returns each
    // handled warning. compileForRender uses d2lib.Compile, which logs the
    // same warning to stderr without its code. Expected text is pinned Go's.
    let mut child = d2()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let source = "a: {shape: stored_data}\nb: {shape: sequence_diagram}\n";
    for message in initialize().into_iter().chain([
        call(2, "check", json!({"source": source})),
        call(
            3,
            "render",
            json!({"source": "a: {shape: stored_data}", "format": "txt"}),
        ),
    ]) {
        writeln!(input, "{message}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let replies = output
        .stdout
        .as_slice()
        .lines()
        .map(|line| serde_json::from_str::<Value>(&line.unwrap()).unwrap())
        .map(|reply| (reply["id"].as_i64().unwrap(), reply))
        .collect::<BTreeMap<_, _>>();
    let shape = "shape \"stored_data\" is deprecated and will be removed in D2 1.0. Use \"stored-data\" instead.";
    let sequence = "shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".";
    let lines = [
        format!("inline.d2:1:12: [deprecated-shape-name] {shape}"),
        format!("inline.d2:2:12: [deprecated-sequence-diagram] {sequence}"),
    ];
    let checked = &replies[&2]["result"];
    assert_eq!(
        checked["content"],
        json!([{"type": "text", "text": format!(
            "No errors. 2 shapes, 0 connections. 2 warnings:\n{}\n{}",
            lines[0], lines[1]
        )}])
    );
    assert_eq!(checked["structuredContent"]["ok"], true);
    assert_eq!(checked["structuredContent"]["warnings"], json!(lines));
    assert_eq!(
        checked["structuredContent"]["diagnostics"],
        json!([
            {"code": "deprecated-shape-name", "file": "inline.d2", "line": 1, "column": 12,
             "end_line": 1, "end_column": 23, "message": shape, "severity": "warning"},
            {"code": "deprecated-sequence-diagram", "file": "inline.d2", "line": 2, "column": 12,
             "end_line": 2, "end_column": 28, "message": sequence, "severity": "warning"},
        ])
    );
    assert_ne!(replies[&3]["result"]["isError"], true);
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!("warn: inline.d2:1:12: {shape}\n")
    );
}
