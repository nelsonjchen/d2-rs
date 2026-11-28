// SPDX-License-Identifier: MPL-2.0
//! Native stdio transport and lifecycle from d2cli/lsp.go and d2lsp/lspserver.

use super::{CommandError, command_line};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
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

#[derive(Deserialize)]
struct Incoming {
    jsonrpc: String,
    #[serde(default, deserialize_with = "read_id")]
    id: Option<Value>,
    method: Option<String>,
    #[serde(default)]
    params: Value,
}

fn read_id<'de, D: serde::Deserializer<'de>>(decoder: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(decoder).map(Some)
}

impl Incoming {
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
    message: &'static str,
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

fn rpc_error(code: i32, message: &'static str) -> RpcError {
    RpcError { code, message }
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
        let is_object = body.iter().find(|byte| !byte.is_ascii_whitespace()) == Some(&b'{');
        let message = is_object
            .then(|| serde_json::from_slice::<Incoming>(&body).ok())
            .flatten()
            .filter(Incoming::valid);
        let Some(message) = message else {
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
        } else {
            server.notify(&method, message.params, output)?;
        }
    }
}

#[derive(Default)]
struct Server {
    documents: Documents,
    initialized: bool,
    shutdown: bool,
    watch_dynamic: bool,
}

impl Server {
    fn request(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            _ if self.shutdown => Err(rpc_error(-32600, "server has shut down")),
            "initialize" if self.initialized => {
                Err(rpc_error(-32600, "server already initialized"))
            }
            "initialize" => {
                if !params.is_null() && !params.is_object() {
                    return Err(rpc_error(-32602, "invalid initialize parameters"));
                }
                self.initialized = true;
                self.watch_dynamic = params
                    .pointer("/capabilities/workspace/didChangeWatchedFiles/dynamicRegistration")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(json!({
                    "capabilities": {
                        "positionEncoding": "utf-16",
                        "documentFormattingProvider": true,
                        "foldingRangeProvider": true,
                        "documentLinkProvider": { "resolveProvider": false },
                        "documentSymbolProvider": true,
                        "completionProvider": { "triggerCharacters": [".", ":"] },
                        "textDocumentSync": { "openClose": true, "change": 1, "save": { "includeText": false } },
                    },
                    "serverInfo": { "name": "d2", "version": command_line::CLI_VERSION.trim_end() },
                }))
            }
            _ if !self.initialized => Err(rpc_error(-32002, "server not initialized")),
            "shutdown" => {
                self.shutdown = true;
                self.documents = Documents::default();
                Ok(Value::Null)
            }
            _ => self.documents.request(method, params),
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
