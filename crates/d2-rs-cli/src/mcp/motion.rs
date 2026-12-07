// SPDX-License-Identifier: MPL-2.0
//! d2cli/mcp_motion.go: the lint_motion and storyboard tools.

use super::super as cli;
use super::{Server, failure, input, plural, status, text};
use d2_rs_core::{ast::Shared, theme};
use d2_rs_language::compiler;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::path::Path;

/// mcpServer.compileMotion: validate the arguments, report source errors in
/// the tool's structured form, then sample the playback timeline.
fn compile_motion(
    server: &Server,
    args: &Value,
    tool: &str,
) -> Result<(Option<cli::motion_review::Capture>, String), Value> {
    if let Some(id) = args["theme"].as_i64()
        && theme::find(id).is_none()
    {
        return Err(failure(format!(
            "unknown theme {id}; call guide with topic \"reference\" for the list"
        )));
    }
    if let Some(duration) = args["animate_duration"].as_i64()
        && !(0..=compiler::MAX_TWEEN_DURATION_MS).contains(&duration)
    {
        return Err(failure(format!(
            "animate_duration must be between 0 and {} milliseconds",
            compiler::MAX_TWEEN_DURATION_MS
        )));
    }
    let source = input::resolve(&server.files, args).map_err(failure)?;
    // The rooted compile reports diagnostics and admits every import under
    // the server's file policy before the timeline compile reads them again.
    if let Err(error) =
        input::parse_source(&source).and_then(|ast| input::compile(&server.files, Shared::new(ast)))
    {
        // mcpDiagnostic field order: the file precedes the range.
        let mut response = error.response(tool, status(false));
        if let Some(diagnostics) = response["structuredContent"]["diagnostics"].as_array_mut() {
            for diagnostic in diagnostics {
                if let Some(fields) = diagnostic.as_object_mut()
                    && let Some(file) = fields.shift_remove("file")
                {
                    fields.shift_insert(0, "file".to_owned(), file);
                }
            }
        }
        return Err(response);
    }
    let mut document = Vec::new();
    for (flag, name) in [
        ("layout", "layout"),
        ("theme", "theme"),
        ("sketch", "sketch"),
        ("animate-interval", "animate_interval"),
        ("animate-duration", "animate_duration"),
    ] {
        match &args[name] {
            Value::Null => {}
            Value::String(value) => document.push(format!("--{flag}={value}")),
            value => document.push(format!("--{flag}={value}")),
        }
    }
    let path = source.path.clone();
    document.push(source.path.clone());
    document.push("-".to_owned());
    let _files = cli::LocalFilesScope::with_policy(server.files.clone());
    let _input = cli::motion_review::InputOverride::set(source.bytes);
    let capture = cli::compile_motion_review(&document).map_err(failure)?;
    Ok((capture, path))
}

pub(super) fn lint_motion(server: &Server, args: &Value) -> Value {
    let (capture, source_path) = match compile_motion(server, args, "lint_motion") {
        Ok(compiled) => compiled,
        Err(result) => return result,
    };
    // Without a root the inline source keeps its relative name, as the
    // compiler's ranges do in Go.
    let absolute_source = (!Path::new(&source_path).is_absolute())
        .then(|| std::env::current_dir().ok())
        .flatten()
        .map(|directory| directory.join(&source_path));
    let reported = |path: &str| {
        if absolute_source.as_deref() == Some(Path::new(path)) {
            source_path.clone()
        } else {
            path.to_owned()
        }
    };
    let findings = match capture {
        Some(capture) => match d2_rs_render::target::motion_lint::motion(
            &capture.diagram,
            &capture.boards,
            capture.interval_ms,
        ) {
            Ok(findings) => findings,
            Err(error) => return failure(error),
        },
        None => Vec::new(),
    };
    let mut summary = if findings.is_empty() {
        "No motion warnings.".to_owned()
    } else {
        format!("{}:", plural(findings.len(), "motion warning"))
    };
    let diagnostics = findings
        .iter()
        .map(|finding| {
            // mcpDiagnostic field order.
            let mut diagnostic = serde_json::Map::new();
            let mut set = |name: &str, value: Value| {
                diagnostic.insert(name.to_owned(), value);
            };
            set("code", json!(finding.code));
            set("board", json!(finding.board));
            if !finding.object.is_empty() {
                set("object", json!(finding.object));
            }
            if !finding.path.is_empty() {
                set("file", json!(reported(&finding.path)));
            }
            set("line", json!(finding.line));
            set("column", json!(finding.column));
            set("end_line", json!(finding.line));
            set("end_column", json!(finding.column));
            set("message", json!(finding.message));
            set("severity", json!("warning"));
            let file = Path::new(&finding.path)
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let _ = write!(
                summary,
                "\n{file}:{}:{}  {}  [{}] {}",
                finding.line, finding.column, finding.board, finding.code, finding.message
            );
            Value::Object(diagnostic)
        })
        .collect::<Vec<_>>();
    let mut info = status(true);
    info["diagnostics"] = json!(diagnostics);
    json!({"content":[text(summary)],"structuredContent":info})
}

/// mcpServer.storyboard through compileMotion. planStoryboard and
/// renderStoryboard (the PNG contact sheet) are not ported.
pub(super) fn storyboard(server: &Server, args: &Value) -> Value {
    match compile_motion(server, args, "storyboard") {
        Err(result) => result,
        Ok((capture, _)) => match d2_rs_render::target::motion_lint::storyboard_board_limits(
            capture.as_ref().map(|capture| &capture.diagram),
        ) {
            Err(error) => failure(error),
            Ok(()) => failure(
                "storyboard is not available in this build: the contact-sheet renderer is not ported. Use lint_motion, or render each board.",
            ),
        },
    }
}
