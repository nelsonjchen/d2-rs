// SPDX-License-Identifier: MPL-2.0
//! `d2 lint --motion` and the MCP `lint_motion` tool, with witnesses captured
//! from the Go D2 v0.10.1 CLI (d2cli/motion_review.go, d2cli/mcp_motion.go,
//! d2lint/motion.go).

use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};

const SOURCE: &str = "redis; a; b
steps: {
  hit: {
    latency: 2 ms
    a -> b: hit
  }
  clear: {
    latency: null
    (a -> b)[0]: null
  }
  read: {
    redis.style.opacity: 0
    annotation: |md Read [the cache](redis). |
  }
}
";

fn d2() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
    for (key, _) in std::env::vars_os() {
        if key.to_string_lossy().starts_with("D2_") {
            command.env_remove(key);
        }
    }
    command
}

fn workspace(name: &str) -> std::path::PathBuf {
    let directory =
        std::env::temp_dir().join(format!("d2-rs-motion-lint-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).unwrap();
    std::fs::write(directory.join("cache.d2"), SOURCE).unwrap();
    directory
}

#[test]
fn lint_motion_reports_go_findings_and_exit_code() {
    let directory = workspace("cli");
    let output = d2()
        .current_dir(&directory)
        .args(["lint", "--motion", "--animate-interval=250", "cache.d2"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "cache.d2:1:1  root  [short-label] \"redis\" is visible for 0.75 s. Allow about 0.99 s to read it.\n\
         cache.d2:4:5  steps.hit  [short-label] \"2 ms\" is visible for 0.25 s. Allow about 0.93 s to read it.\n\
         cache.d2:5:5  steps.hit  [short-label] \"hit\" is visible for 0.25 s. Allow about 0.87 s to read it.\n\
         cache.d2:13:5  steps.read  [hidden-cue] The caption names redis while it is hidden. Reveal it while the caption is on screen.\n"
    );
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        "err: motion lint reported warnings\n"
    );

    // A clean timeline prints nothing and exits zero.
    std::fs::write(directory.join("clean.d2"), "a -> b\n").unwrap();
    let output = d2()
        .current_dir(&directory)
        .args(["lint", "--motion", "clean.d2"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        output.stdout.is_empty() && output.stderr.is_empty(),
        "{output:?}"
    );

    // motionReviewArgs: lint needs --motion and exactly one input.
    let output = d2()
        .current_dir(&directory)
        .args(["lint", "cache.d2"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("usage: d2 lint --motion file.d2|-")
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn mcp_lint_motion_returns_go_text_and_diagnostics() {
    let directory = workspace("mcp");
    let mut child = d2()
        .current_dir(&directory)
        .args(["mcp", "--root", "."])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    let call = |id: i32, arguments: Value| {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"lint_motion","arguments":arguments}})
    };
    for message in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
            "protocolVersion":"2025-06-18","capabilities":{},
            "clientInfo":{"name":"test","version":"0"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        call(2, json!({"source": SOURCE})),
        call(3, json!({"path": "cache.d2", "animate_interval": 250})),
        call(4, json!({"source": "a -> b"})),
        call(5, json!({"source": "a", "animate_interval": -1})),
    ] {
        writeln!(input, "{message}").unwrap();
    }
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let replies: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let reply = |id: i64| {
        &replies
            .iter()
            .find(|reply| reply["id"] == id)
            .unwrap_or_else(|| panic!("no reply {id}"))["result"]
    };

    let inline = reply(2);
    assert_eq!(
        inline["content"][0]["text"],
        "1 motion warning:\ninline.d2:13:5  steps.read  [hidden-cue] The caption names redis while it is hidden. Reveal it while the caption is on screen."
    );
    let diagnostic = &inline["structuredContent"]["diagnostics"][0];
    assert_eq!(
        diagnostic.as_object().unwrap().keys().collect::<Vec<_>>(),
        [
            "code",
            "board",
            "object",
            "file",
            "line",
            "column",
            "end_line",
            "end_column",
            "message",
            "severity"
        ]
    );
    assert_eq!(diagnostic["code"], "hidden-cue");
    assert_eq!(diagnostic["board"], "steps.read");
    assert_eq!(diagnostic["object"], "redis");
    assert_eq!(diagnostic["severity"], "warning");
    assert_eq!(
        (&diagnostic["line"], &diagnostic["column"]),
        (&json!(13), &json!(5))
    );
    assert_eq!(inline["structuredContent"]["ok"], true);
    assert!(inline.get("isError").is_none());

    let file = reply(3);
    assert!(file["content"][0]["text"].as_str().unwrap().starts_with(
        "4 motion warnings:\ncache.d2:1:1  root  [short-label] \"redis\" is visible for 0.75 s."
    ));
    let diagnostics = file["structuredContent"]["diagnostics"].as_array().unwrap();
    assert_eq!(
        diagnostics
            .iter()
            .map(|diagnostic| diagnostic["object"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["redis", "latency", "(a -> b)[0]", "redis"]
    );

    assert_eq!(reply(4)["content"][0]["text"], "No motion warnings.");
    assert_eq!(
        reply(4)["structuredContent"],
        json!({"ok":true,"diagnostics":[],"warnings":[]})
    );
    assert_eq!(reply(5)["isError"], true);
    std::fs::remove_dir_all(directory).unwrap();
}
