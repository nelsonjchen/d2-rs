// SPDX-License-Identifier: MPL-2.0
//! Native stdio transport and lifecycle from d2cli/lsp.go and d2lsp/lspserver.

use super::{CommandError, command_line};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::borrow::Cow;
use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::sync::mpsc;

mod documents;
use documents::Documents;

const MAX_HEADER: usize = 4 << 10;
const MAX_MESSAGE: usize = 16 << 20;

pub(super) fn run(args: &[String]) -> Result<Vec<u8>, CommandError> {
    if wants_help(args)? {
        return Ok(format!(
            "Usage:\n  {} lsp [--stdio]\n\nRuns a Language Server Protocol server on stdin and stdout.\n",
            command_line::program()
        )
        .into_bytes());
    }

    // The process owns both streams. Interrupt must exit even if the client
    // keeps a pipe open while the reader or writer is blocked.
    ctrlc::set_handler(|| {
        let _ = writeln!(
            io::stderr().lock(),
            "warn: received signal interrupt: shutting down..."
        );
        std::process::exit(1);
    })
    .map_err(|err| err.to_string())?;

    let (send, receive) = mpsc::sync_channel(0);
    std::thread::spawn(move || {
        let mut input = io::stdin().lock();
        loop {
            let frame = read_frame(&mut input);
            let done = !matches!(frame, Ok(Some(_)));
            if send.send(frame).is_err() || done {
                break;
            }
        }
    });

    let mut output = io::stdout().lock();
    match serve(&receive, &mut output) {
        Ok(true) => return Ok(Vec::new()),
        Ok(false) => {}
        Err(err) => eprintln!("d2 lsp: {err}"),
    }
    Err(CommandError::Exit {
        context: "lsp",
        code: 1,
        message: "language server exited before completing shutdown".into(),
    })
}

fn wants_help(args: &[String]) -> Result<bool, String> {
    let mut positional = false;
    for (index, arg) in args.iter().enumerate() {
        if arg == "--" {
            positional |= index + 1 < args.len();
            break;
        }
        if arg.starts_with("-h") || arg == "--help" || arg.starts_with("--help=") {
            return Ok(true);
        }
        if arg.starts_with("-test.") {
            continue;
        }
        if arg == "--stdio" {
            continue;
        }
        let error =
            |detail: String| command_line::usage(format!("failed to parse flags: {detail}"));
        if let Some(value) = arg.strip_prefix("--stdio=") {
            command_line::validate_lsp_stdio(value)?;
        } else if let Some(name) = arg.strip_prefix("--") {
            if name.starts_with(['-', '=']) {
                return Err(error(format!("bad flag syntax: {arg}")));
            }
            let (name, _) = name.split_once('=').unwrap_or((name, ""));
            return Err(error(format!("unknown flag: --{name}")));
        } else if let Some(shorthand) = arg.strip_prefix('-').filter(|s| !s.is_empty()) {
            return Err(error(format!(
                "unknown shorthand flag: {} in -{shorthand}",
                command_line::quote_shorthand(shorthand),
            )));
        } else {
            positional = true;
        }
    }
    if positional {
        return Err(command_line::usage("lsp takes no arguments"));
    }
    Ok(false)
}

fn malformed(text: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, text.into())
}

fn read_frame(input: &mut impl BufRead) -> io::Result<Option<Vec<u8>>> {
    let mut length = None;
    let mut remaining = MAX_HEADER;
    let mut line = Vec::new();
    loop {
        // BufRead::read_until alone lets an unterminated header grow without bound.
        line.clear();
        let count = (&mut *input)
            .take(remaining as u64 + 1)
            .read_until(b'\n', &mut line)?;
        if count > remaining {
            return Err(malformed(format!(
                "headers exceed the {MAX_HEADER} byte limit"
            )));
        }
        if !line.ends_with(b"\n") {
            return Ok(None);
        }
        remaining -= count;
        let line = String::from_utf8_lossy(&line);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(|| {
            malformed(format!(
                "malformed header {}",
                d2_rs_core::quote_go_bytes(line.as_bytes())
            ))
        })?;
        if name.trim().eq_ignore_ascii_case("Content-Length") {
            let parsed = value.trim().parse::<i64>().ok().filter(|n| *n >= 0);
            length = Some(parsed.ok_or_else(|| {
                malformed(format!(
                    "bad Content-Length {}",
                    d2_rs_core::quote_go_bytes(value.as_bytes())
                ))
            })?);
        }
    }
    let length = length.ok_or_else(|| malformed("missing Content-Length"))?;
    if length > MAX_MESSAGE as i64 {
        return Err(malformed(format!(
            "message of {length} bytes exceeds the {MAX_MESSAGE} byte limit"
        )));
    }
    let mut body = Vec::with_capacity(length as usize);
    let count = input.take(length as u64).read_to_end(&mut body)?;
    if count == 0 && length != 0 {
        return Ok(None);
    }
    if count < length as usize {
        return Err(malformed("unexpected EOF"));
    }
    Ok(Some(body))
}

fn write_frame(output: &mut impl Write, value: &impl Serialize) -> io::Result<()> {
    let body = serde_json::to_vec(value)?;
    write!(output, "Content-Length: {}\r\n\r\n", body.len())?;
    output.write_all(&body)?;
    output.flush()
}

struct Incoming<'a> {
    jsonrpc: String,
    id: Option<Value>,
    method: Option<String>,
    params: Params<'a>,
}

enum Params<'a> {
    Json(Value),
    Raw(Option<&'a RawValue>),
}

impl<'de> Deserialize<'de> for Incoming<'de> {
    fn deserialize<D: serde::Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(field_identifier, rename_all = "lowercase")]
        enum Field {
            JsonRpc,
            Id,
            Method,
            Params,
            #[serde(other)]
            Unknown,
        }

        struct Message;
        impl<'de> Visitor<'de> for Message {
            type Value = Incoming<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON-RPC object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Self::Value, M::Error> {
                let (mut jsonrpc, mut id, mut params) = (None, None, None);
                let mut method: Option<Option<String>> = None;
                while let Some(field) = map.next_key()? {
                    match field {
                        Field::JsonRpc => read_field(&mut map, &mut jsonrpc, "jsonrpc")?,
                        Field::Id => read_field(&mut map, &mut id, "id")?,
                        Field::Method => read_field(&mut map, &mut method, "method")?,
                        Field::Params => {
                            if params.is_some() {
                                return Err(de::Error::duplicate_field("params"));
                            }
                            // Requests decode their parameters as Go's encoding/json
                            // does, which needs the original number tokens and key order.
                            params = Some(Params::Raw(Some(map.next_value()?)));
                        }
                        Field::Unknown => {
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                let jsonrpc = jsonrpc.ok_or_else(|| de::Error::missing_field("jsonrpc"))?;
                let method = method.flatten();
                let request = id.is_some();
                let params = match params {
                    Some(Params::Raw(Some(raw))) if !request => {
                        Params::Json(serde_json::from_str(raw.get()).map_err(de::Error::custom)?)
                    }
                    Some(params) => params,
                    None if request => Params::Raw(None),
                    None => Params::Json(Value::Null),
                };
                Ok(Incoming {
                    jsonrpc,
                    id,
                    method,
                    params,
                })
            }
        }
        decoder.deserialize_map(Message)
    }
}

fn read_field<'de, T: Deserialize<'de>, M: MapAccess<'de>>(
    map: &mut M,
    slot: &mut Option<T>,
    name: &'static str,
) -> Result<(), M::Error> {
    if slot.is_some() {
        return Err(de::Error::duplicate_field(name));
    }
    *slot = Some(map.next_value()?);
    Ok(())
}

impl Incoming<'_> {
    fn valid(&self) -> bool {
        self.jsonrpc == "2.0"
            && if self.method.as_deref().is_none_or(str::is_empty) {
                self.id.is_some()
            } else {
                self.id
                    .as_ref()
                    .is_none_or(|id| id.is_string() || id.is_i64())
            }
    }
}

#[derive(Serialize)]
struct RpcError {
    code: i32,
    message: Cow<'static, str>,
}

#[derive(Serialize)]
struct Success<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    result: Value,
}

#[derive(Serialize)]
struct Failure<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    error: RpcError,
}

fn rpc_error(code: i32, message: impl Into<Cow<'static, str>>) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

#[derive(Serialize)]
struct Notification<'a> {
    jsonrpc: &'static str,
    method: &'a str,
    params: Value,
}

fn serve(
    receive: &mpsc::Receiver<io::Result<Option<Vec<u8>>>>,
    output: &mut impl Write,
) -> io::Result<bool> {
    let mut server = Server::default();
    loop {
        let frame = if let Some(delay) = server.documents.next_diagnostic() {
            match receive.recv_timeout(delay) {
                Ok(frame) => frame,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    server.documents.publish_due(output)?;
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
            }
        } else {
            let Ok(frame) = receive.recv() else {
                return Ok(false);
            };
            frame
        };
        let Some(body) = frame? else { return Ok(false) };
        let Some(message) = serde_json::from_slice::<Incoming>(&body)
            .ok()
            .filter(Incoming::valid)
        else {
            let error = if serde_json::from_slice::<serde::de::IgnoredAny>(&body).is_ok() {
                rpc_error(-32600, "invalid request")
            } else {
                rpc_error(-32700, "parse error")
            };
            write_frame(
                output,
                &Failure {
                    jsonrpc: "2.0",
                    id: &Value::Null,
                    error,
                },
            )?;
            continue;
        };
        let Some(method) = message.method.filter(|method| !method.is_empty()) else {
            continue;
        };
        if let Some(id) = message.id {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                server.request(&method, message.params)
            }))
            .unwrap_or_else(|_| Err(rpc_error(-32603, "internal error")));
            match result {
                Ok(result) => write_frame(
                    output,
                    &Success {
                        jsonrpc: "2.0",
                        id: &id,
                        result,
                    },
                )?,
                Err(error) => write_frame(
                    output,
                    &Failure {
                        jsonrpc: "2.0",
                        id: &id,
                        error,
                    },
                )?,
            }
        } else if method == "exit" {
            return Ok(server.shutdown);
        } else if let Params::Json(params) = message.params {
            server.notify(&method, params, output)?;
        }
    }
}

/// The initialize payload server.go decodes, with encoding/json's
/// case-insensitive field match and type errors.
#[derive(Default)]
struct ClientCapabilities {
    document_changes: bool,
    dynamic_registration: bool,
    hover_formats: Option<Vec<String>>,
}

const EDIT_TYPE: &str = "struct { DocumentChanges bool }";
const WATCH_TYPE: &str = "struct { DynamicRegistration bool }";
const HOVER_TYPE: &str = "struct { ContentFormat []string }";
/// server.go's anonymous InitializationOptions, including the json tags
/// encoding/json prints in an unmarshal error.
const INIT_TYPE: &str =
    r#"struct { Warn []string "json:\"warn\""; Layout *string "json:\"layout\"" }"#;

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::Null => "null",
    }
}

fn unmarshal_error(value: &Value, path: &[&str], kind: &str) -> String {
    let input = json_kind(value);
    if path.is_empty() {
        format!("json: cannot unmarshal {input} into Go value of type {kind}")
    } else {
        format!(
            "json: cannot unmarshal {input} into Go struct field .{} of type {kind}",
            path.join(".")
        )
    }
}

/// The fields of a JSON object as a Go struct sees them; null leaves it unset.
fn go_struct<'a>(
    value: &'a Value,
    path: &[&str],
    kind: &str,
) -> Result<Vec<(&'a String, &'a Value)>, String> {
    match value {
        Value::Null => Ok(Vec::new()),
        Value::Object(fields) => Ok(fields.iter().collect()),
        _ => Err(unmarshal_error(value, path, kind)),
    }
}

fn go_bool(value: &Value, path: &[&str], slot: &mut bool) -> Result<(), String> {
    match value {
        Value::Null => Ok(()),
        Value::Bool(value) => {
            *slot = *value;
            Ok(())
        }
        _ => Err(unmarshal_error(value, path, "bool")),
    }
}

fn field_is(name: &str, field: &str) -> bool {
    d2_rs_core::ir::equal_fold(name.as_bytes(), field.as_bytes())
}

/// encoding/json's slice-element error omits "Go struct field".
fn unmarshal_element_error(value: &Value, path: &[&str], index: usize, kind: &str) -> String {
    format!(
        "json: cannot unmarshal {} into .{}.{index} of type {kind}",
        json_kind(value),
        path.join(".")
    )
}

fn decode_warn_names(value: &Value, path: &[&str], out: &mut Vec<String>) -> Result<(), String> {
    match value {
        Value::Null => Ok(()),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                match item {
                    // A null element unmarshals as the string zero value.
                    Value::Null => out.push(String::new()),
                    Value::String(text) => out.push(text.clone()),
                    other => return Err(unmarshal_element_error(other, path, index, "string")),
                }
            }
            Ok(())
        }
        other => Err(unmarshal_error(other, path, "[]string")),
    }
}

fn decode_layout_name(
    value: &Value,
    path: &[&str],
    out: &mut Option<String>,
) -> Result<(), String> {
    match value {
        Value::Null => Ok(()),
        Value::String(text) => {
            *out = Some(text.clone());
            Ok(())
        }
        // The pointer's element type is what the error names.
        other => Err(unmarshal_error(other, path, "string")),
    }
}

/// EnableWarning, then the layout switch. The prefix is the Go source
/// spelling, not the key the client sent.
fn reject_unknown_warning_request(names: &[String], layout: Option<&str>) -> Result<(), String> {
    for name in names {
        if !matches!(name.as_str(), "unmatched-glob" | "overwritten-style") {
            return Err(format!(
                "initializationOptions.warn: unknown opt-in warning {} (choose unmatched-glob or overwritten-style)",
                d2_rs_core::quote_go_bytes(name.as_bytes())
            ));
        }
    }
    if let Some(layout) = layout {
        if !matches!(layout, "dagre" | "elk" | "tala") {
            return Err("initializationOptions.layout must be dagre, elk, or tala".into());
        }
    }
    // CheckSourceWarnings is not on this compiler. A valid request is
    // accepted and diagnostics stay unchanged. Do not reimplement the catalog.
    Ok(())
}

impl ClientCapabilities {
    fn decode(params: &Value) -> Result<Self, String> {
        let workspace_type =
            format!("struct {{ WorkspaceEdit {EDIT_TYPE}; DidChangeWatchedFiles {WATCH_TYPE} }}");
        let document_type = format!("struct {{ Hover {HOVER_TYPE} }}");
        let capabilities_type =
            format!("struct {{ Workspace {workspace_type}; TextDocument {document_type} }}");
        let root_type = format!(
            "struct {{ InitializationOptions {INIT_TYPE}; Capabilities {capabilities_type} }}"
        );
        let mut out = Self::default();
        let mut warn_names = Vec::new();
        let mut layout = None;
        for (name, value) in go_struct(params, &[], &root_type)? {
            if field_is(name, "initializationOptions") {
                let path = [name.as_str()];
                for (key, value) in go_struct(value, &path, INIT_TYPE)? {
                    let path = [path[0], key.as_str()];
                    if field_is(key, "warn") {
                        decode_warn_names(value, &path, &mut warn_names)?;
                    } else if field_is(key, "layout") {
                        decode_layout_name(value, &path, &mut layout)?;
                    }
                }
                continue;
            }
            if !field_is(name, "capabilities") {
                continue;
            }
            let path = [name.as_str()];
            for (section, value) in go_struct(value, &path, &capabilities_type)? {
                let path = [name.as_str(), section];
                if field_is(section, "workspace") {
                    for (group, value) in go_struct(value, &path, &workspace_type)? {
                        let path = [path[0], path[1], group];
                        if field_is(group, "workspaceEdit") {
                            for (key, value) in go_struct(value, &path, EDIT_TYPE)? {
                                if field_is(key, "documentChanges") {
                                    go_bool(
                                        value,
                                        &[path[0], path[1], path[2], key],
                                        &mut out.document_changes,
                                    )?;
                                }
                            }
                        } else if field_is(group, "didChangeWatchedFiles") {
                            for (key, value) in go_struct(value, &path, WATCH_TYPE)? {
                                if field_is(key, "dynamicRegistration") {
                                    go_bool(
                                        value,
                                        &[path[0], path[1], path[2], key],
                                        &mut out.dynamic_registration,
                                    )?;
                                }
                            }
                        }
                    }
                } else if field_is(section, "textDocument") {
                    for (group, value) in go_struct(value, &path, &document_type)? {
                        if !field_is(group, "hover") {
                            continue;
                        }
                        let path = [path[0], path[1], group];
                        for (key, value) in go_struct(value, &path, HOVER_TYPE)? {
                            if !field_is(key, "contentFormat") {
                                continue;
                            }
                            let path = [path[0], path[1], path[2], key];
                            out.hover_formats = match value {
                                Value::Null => None,
                                Value::Array(items) => Some(
                                    items
                                        .iter()
                                        .map(|item| match item {
                                            Value::Null => Ok(String::new()),
                                            Value::String(text) => Ok(text.clone()),
                                            _ => Err(unmarshal_error(item, &path, "string")),
                                        })
                                        .collect::<Result<_, _>>()?,
                                ),
                                _ => return Err(unmarshal_error(value, &path, "[]string")),
                            };
                        }
                    }
                }
            }
        }
        reject_unknown_warning_request(&warn_names, layout.as_deref())?;
        Ok(out)
    }
}

#[derive(Default)]
struct Server {
    documents: Documents,
    initialized: bool,
    shutdown: bool,
    watch_dynamic: bool,
    hover_markdown: bool,
    document_changes: bool,
}

impl Server {
    fn request(&mut self, method: &str, params: Params<'_>) -> Result<Value, RpcError> {
        match (method, params) {
            _ if self.shutdown => Err(rpc_error(-32600, "server has shut down")),
            ("initialize", _) if self.initialized => {
                Err(rpc_error(-32600, "server already initialized"))
            }
            ("initialize", params) => {
                let params = match params {
                    Params::Json(params) => params,
                    Params::Raw(None) => Value::Null,
                    Params::Raw(Some(raw)) => serde_json::from_str(raw.get())
                        .map_err(|_| rpc_error(-32602, "invalid initialize parameters"))?,
                };
                let client = ClientCapabilities::decode(&params)
                    .map_err(|message| rpc_error(-32602, message))?;
                self.initialized = true;
                self.document_changes = client.document_changes;
                self.watch_dynamic = client.dynamic_registration;
                self.hover_markdown = client
                    .hover_formats
                    .is_none_or(|formats| formats.iter().any(|format| format == "markdown"));
                Ok(json!({
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "documentFormattingProvider": true,
                        "documentSymbolProvider": true,
                        "definitionProvider": true,
                        "renameProvider": { "prepareProvider": true },
                        "colorProvider": true,
                        "referencesProvider": true,
                        "hoverProvider": true,
                        "foldingRangeProvider": true,
                        "documentLinkProvider": { "resolveProvider": false },
                        "completionProvider": { "triggerCharacters": [".", ":"] },
                        "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": false } },
                    },
                    "serverInfo": { "name": "d2", "version": command_line::CLI_VERSION.trim_end() },
                }))
            }
            _ if !self.initialized => Err(rpc_error(-32002, "server not initialized")),
            ("shutdown", _) => {
                self.shutdown = true;
                self.documents = Documents::default();
                Ok(Value::Null)
            }
            (_, Params::Raw(params)) => {
                self.documents
                    .request(method, params, self.hover_markdown, self.document_changes)
            }
            (_, Params::Json(_)) => Err(rpc_error(-32603, "internal error")),
        }
    }

    fn notify(&mut self, method: &str, params: Value, output: &mut impl Write) -> io::Result<()> {
        if !self.initialized || self.shutdown {
            return Ok(());
        }
        if method == "initialized" && std::mem::take(&mut self.watch_dynamic) {
            return write_frame(
                output,
                &json!({
                    "jsonrpc": "2.0",
                    "id": "d2-watch-1",
                    "method": "client/registerCapability",
                    "params": { "registrations": [{
                        "id": "d2-watch-d2-files",
                        "method": "workspace/didChangeWatchedFiles",
                        "registerOptions": { "watchers": [{ "globPattern": "**/*.d2" }] },
                    }] },
                }),
            );
        }
        self.documents.notify(method, params, output)
    }
}
