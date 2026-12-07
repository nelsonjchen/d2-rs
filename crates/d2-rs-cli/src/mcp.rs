// SPDX-License-Identifier: MPL-2.0
//! Native D2 v0.10.1 MCP entry point (d2cli/mcp.go and mcp_transport.go).
use super::{CommandError, command_line};
use d2_rs_core::CancellationToken;
use d2_rs_lib::{D2Error, prepare_go_json_input};
use d2_rs_scenebuild::ImageLocalFiles;
use serde::de::IgnoredAny;
use serde_json::{Value, json, value::RawValue};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

mod guide;
mod input;
mod motion;
mod render;

const MAX_LINE: usize = 16 << 20;
const DECODER_INITIAL_CAPACITY: usize = 64;
const DECODER_MAX_STREAM_CAPACITY: usize = 4 << 10;
const VIEWER_URI: &str = "ui://d2/viewer";
const VIEWER_MIME: &str = "text/html;profile=mcp-app";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const NO_BATCH_SINCE: &str = "2025-06-18";
const VERSIONS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    NO_BATCH_SINCE,
    "2025-03-26",
    "2024-11-05",
];
const INSTRUCTIONS: &str = r#"D2 turns text into diagrams: software architecture, sequence, entity-relationship and class diagrams. It is not for charts, Gantt charts or mind maps.
Workflow: call guide once per conversation, write D2, call render, look at the image, fix and render again. Use check for source errors and advisory warnings. For animated diagrams, use storyboard to see the timeline in one image and lint_motion to find pacing and continuity issues.
Use plain identifiers for names and quoted strings for labels, for example api: "API gateway".
Pass layout "tala" for architecture diagrams with nested containers."#;

struct Server {
    ui: bool,
    files: ImageLocalFiles,
    timeout: Duration,
    tools: Value,
}

pub(super) fn run(args: &[String]) -> Result<Vec<u8>, CommandError> {
    let flags = match command_line::mcp_flags(args)? {
        Ok(flags) => flags,
        Err(help) => return Ok(help),
    };
    let mut tools: Value =
        serde_json::from_str(include_str!("mcp/tools.json")).expect("valid MCP tool definitions");
    if !flags.no_ui {
        // mcp.Tool marshals _meta first.
        if let Some(render) = tools[3].as_object_mut() {
            let mut ordered = serde_json::Map::new();
            ordered.insert("_meta".to_owned(), json!({"ui":{"resourceUri":VIEWER_URI}}));
            ordered.append(render);
            *render = ordered;
        }
    }
    let server = Arc::new(Server {
        ui: !flags.no_ui,
        files: input::root_policy(&flags.root)?,
        timeout: Duration::from_secs(flags.timeout as u64),
        tools,
    });
    super::http_asset::set_allow_private_network(false);
    ctrlc::set_handler(|| {
        eprintln!("warn: received signal interrupt: shutting down...");
        std::process::exit(1);
    })
    .map_err(|error| error.to_string())?;
    serve(server).map_err(|error| {
        let message = error.to_string();
        super::cli_log::mcp_session_error(&message);
        message
    })?;
    Ok(Vec::new())
}

struct Job {
    id: Value,
    modern: bool,
    name: String,
    arguments: Value,
    token: CancellationToken,
    received: Instant,
}

enum Event {
    Input(io::Result<Option<Value>>),
    Response(Value, Value),
}

fn serve(server: Arc<Server>) -> io::Result<()> {
    let (events, incoming) = mpsc::sync_channel(16);
    let read_events = events.clone();
    std::thread::spawn(move || {
        let mut input = MessageReader::new(io::stdin().lock());
        loop {
            let message = input.read_message();
            let end = !matches!(message, Ok(Some(_)));
            if read_events.send(Event::Input(message)).is_err() || end {
                break;
            }
        }
    });

    let (jobs, pending_jobs) = mpsc::channel::<Job>();
    let pending_jobs = Arc::new(Mutex::new(pending_jobs));
    for _ in 0..2 {
        let (server, pending_jobs, events) = (
            Arc::clone(&server),
            Arc::clone(&pending_jobs),
            events.clone(),
        );
        std::thread::spawn(move || {
            loop {
                let job = pending_jobs.lock().unwrap().recv();
                let Ok(job) = job else { break };
                let result = server.execute(&job);
                if events.send(Event::Response(job.id, result)).is_err() {
                    break;
                }
            }
        });
    }
    drop(events);

    let mut session = Session::default();
    let mut output = io::stdout().lock();
    let mut eof = false;
    let result = loop {
        if eof && session.pending.is_empty() {
            break Ok(());
        }
        match incoming.recv() {
            Ok(Event::Response(id, result)) => {
                session.pending.remove(&id.to_string());
                if let Err(error) = write_response(&mut output, reply(&id, Ok(result))) {
                    break Err(error);
                }
            }
            Ok(Event::Input(Ok(Some(value)))) => {
                let response = match value {
                    Value::Array(batch) => match session.batch(&server, &batch) {
                        Ok(response) => response,
                        Err(error) => break Err(error),
                    },
                    request => session.receive(&server, request, Some(&jobs)),
                };
                if let Some(response) = response
                    && let Err(error) = write_response(&mut output, response)
                {
                    break Err(error);
                }
            }
            Ok(Event::Input(Ok(None))) => eof = true,
            Ok(Event::Input(Err(error))) => break Err(error),
            Err(_) => break Ok(()),
        }
    };
    for token in session.pending.values() {
        token.cancel();
    }
    result
}

fn write_response(out: &mut impl Write, mut response: Value) -> io::Result<()> {
    // The Go SDK marshals result structs in field order: Meta first, the
    // list-result cache fields, InitializeResult's fields, then
    // CallToolResult's content, structuredContent and isError.
    const RESULT_ORDER: [&str; 10] = [
        "_meta",
        "ttlMs",
        "cacheScope",
        "capabilities",
        "instructions",
        "protocolVersion",
        "serverInfo",
        "content",
        "structuredContent",
        "isError",
    ];
    if let Some(result) = response.get_mut("result").and_then(Value::as_object_mut) {
        let mut entries: Vec<(String, Value)> = std::mem::take(result).into_iter().collect();
        entries.sort_by_key(|(key, _)| {
            RESULT_ORDER
                .iter()
                .position(|known| known == key)
                .unwrap_or(RESULT_ORDER.len())
        });
        result.extend(entries);
    }
    // encoding/json escapes HTML-significant characters and the JavaScript
    // line separators; they only occur inside strings.
    let escape = |json: String| {
        let mut escaped = String::with_capacity(json.len());
        for character in json.chars() {
            match character {
                '<' => escaped.push_str("\\u003c"),
                '>' => escaped.push_str("\\u003e"),
                '&' => escaped.push_str("\\u0026"),
                '\u{2028}' => escaped.push_str("\\u2028"),
                '\u{2029}' => escaped.push_str("\\u2029"),
                other => escaped.push(other),
            }
        }
        escaped
    };
    let mut encoded = escape(serde_json::to_string(&response)?);
    // The request id is echoed as the client's raw JSON.
    if let Some(id) = response.get("id").filter(|id| id.is_string()) {
        let raw = serde_json::to_string(id)?;
        let escaped = escape(raw.clone());
        if raw != escaped {
            encoded = encoded.replacen(&format!("\"id\":{escaped}"), &format!("\"id\":{raw}"), 1);
        }
    }
    out.write_all(encoded.as_bytes())?;
    out.write_all(b"\n")?;
    out.flush()
}

struct MessageReader<R> {
    input: R,
    bytes: Vec<u8>,
    buffer_start: usize,
    start: usize,
    // bytes[end..] is still in D2's line reader, beyond the SDK decoder's buffer.
    end: usize,
    capacity: usize,
    budget: usize,
    consumed: u64,
}

impl<R: BufRead> MessageReader<R> {
    fn new(input: R) -> Self {
        Self {
            input,
            bytes: Vec::new(),
            buffer_start: 0,
            start: 0,
            end: 0,
            capacity: DECODER_INITIAL_CAPACITY,
            budget: MAX_LINE,
            consumed: 0,
        }
    }

    fn buffered(&self) -> &[u8] {
        &self.bytes[self.start..self.end]
    }

    fn refill(&mut self) -> io::Result<bool> {
        if self.budget == 0 {
            return Err(frame_too_large());
        }
        // Go 1.27's encoding/json.Decoder uses jsontext. Its fetch grows for
        // streams based on the absolute read offset, and for large values when
        // the buffer still starts at the pending frame and is at least 75% full.
        if (self.capacity <= DECODER_MAX_STREAM_CAPACITY / 2
            && (self.capacity as u64) < self.consumed / 2)
            || (self.buffer_start == self.start
                && self.end - self.buffer_start >= 3 * self.capacity / 4)
        {
            self.capacity *= 2;
        }
        let buffered = self.end - self.start;
        if self.end == self.bytes.len() {
            if self.start != 0 {
                self.bytes.copy_within(self.start.., 0);
            }
            self.start = 0;
            self.end = buffered;
            self.bytes.truncate(buffered);
            if !read_line(&mut self.input, &mut self.bytes)? {
                return Ok(false);
            }
        }
        self.buffer_start = self.start;
        let count = (self.bytes.len() - self.end)
            .min(self.capacity - buffered)
            .min(self.budget);
        self.end += count;
        self.budget -= count;
        Ok(true)
    }

    fn read_message(&mut self) -> io::Result<Option<Value>> {
        // The SDK resets the read budget after each frame. Bytes already in
        // the decoder stay buffered and are outside the next frame's budget.
        self.budget = MAX_LINE;
        let mut inspected = 0;
        loop {
            let next = &self.buffered()[inspected..];
            if let Some(first) = next
                .iter()
                .find(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
            {
                let number = matches!(first, b'-' | b'0'..=b'9');
                // The rest of this physical line can be parsed in one slice.
                // Advance the decoder's cursor separately before checking the
                // delimiter, so later bytes in the line remain invisible.
                let available = self.bytes.len().min(self.end + self.budget);
                let frame = match parse_frame(&self.bytes[self.start..available]) {
                    Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => self.read_frame(),
                    result => result,
                }?;
                // Only numbers require a byte of lookahead in jsontext.
                let scan_end = frame.end + usize::from(number);
                while self.buffered().len() < scan_end && self.refill()? {}
                let end = frame.end;
                let value = frame.decode(self.buffered())?;
                self.start += end;
                self.consumed += end as u64;
                return Ok(Some(value));
            }
            inspected += next.len();
            if !self.refill()? {
                return Ok(None);
            }
        }
    }

    fn read_frame(&mut self) -> io::Result<ParsedFrame> {
        // Continue across buffer refills without reparsing the accumulated
        // prefix. Keep the bytes for the envelope and syntax diagnostics.
        let reader = FrameReader {
            messages: self,
            offset: 0,
        };
        let parsed = serde_json::Deserializer::from_reader(reader)
            .into_iter::<IgnoredAny>()
            .next();
        if let Some(Err(error)) = parsed
            && error.is_io()
        {
            return Err(error.into());
        }
        parse_frame(self.buffered())
    }
}

// D2's mcpDrain feeds one Scanner token at a time to the SDK, with CRLF
// normalized and a newline appended even to the final unterminated line.
fn read_line(input: &mut impl BufRead, bytes: &mut Vec<u8>) -> io::Result<bool> {
    let start = bytes.len();
    let count = input.take(MAX_LINE as u64 + 1).read_until(b'\n', bytes)?;
    if count == 0 {
        return Ok(false);
    }
    if bytes.ends_with(b"\n") {
        bytes.pop();
    } else if count > MAX_LINE {
        return Err(invalid_frame("bufio.Scanner: token too long"));
    }
    if bytes.len() > start && bytes.ends_with(b"\r") {
        bytes.pop();
    }
    bytes.push(b'\n');
    Ok(true)
}

fn frame_too_large() -> io::Error {
    invalid_frame("inbound JSON-RPC frame exceeded the configured maximum line length")
}

struct FrameReader<'a, R> {
    messages: &'a mut MessageReader<R>,
    offset: usize,
}

impl<R: BufRead> Read for FrameReader<'_, R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if output.is_empty() {
            return Ok(0);
        }
        if self.offset == self.messages.buffered().len() && !self.messages.refill()? {
            return Ok(0);
        }
        let mut remaining = &self.messages.buffered()[self.offset..];
        let read = remaining.read(output)?;
        self.offset += read;
        Ok(read)
    }
}

fn invalid_frame(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

struct ParsedFrame {
    value: Value,
    end: usize,
    normalized: Option<Vec<u8>>,
}

impl ParsedFrame {
    fn decode(self, bytes: &[u8]) -> io::Result<Value> {
        let Self {
            mut value,
            end,
            normalized,
        } = self;
        // The SDK checks the first buffered byte before decoding the envelope.
        // Buffered() borrows that byte, leaving it for the next decoder call.
        if let Some(delimiter) = bytes.get(end)
            && !matches!(delimiter, b'\n' | b'\r')
        {
            return Err(invalid_frame("invalid trailing data at the end of stream"));
        }
        let raw = normalized
            .as_deref()
            .unwrap_or(&bytes[..end])
            .trim_ascii_start();
        match &mut value {
            Value::Null => return Err(invalid_frame("empty batch")),
            Value::Array(batch) => decode_batch(batch, raw)?,
            message => decode_envelope(message, raw)?,
        }
        Ok(value)
    }
}

fn parse_frame(line: &[u8]) -> io::Result<ParsedFrame> {
    let mut values = serde_json::Deserializer::from_slice(line).into_iter::<Value>();
    let Some(result) = values.next() else {
        unreachable!("blank lines are removed before decoding")
    };
    let mut normalized = None;
    let (value, end) = match result {
        Ok(value) => (value, values.byte_offset()),
        Err(error) if error.is_eof() => {
            return Err(unexpected_eof());
        }
        Err(error) => {
            // Ignore string contents to find the end in the original bytes.
            // Unicode replacement can change the byte length of this frame.
            let mut frames = serde_json::Deserializer::from_slice(line).into_iter::<IgnoredAny>();
            let end = if matches!(frames.next(), Some(Ok(_))) {
                frames.byte_offset()
            } else {
                line.len()
            };
            let raw = &line[..end];
            match prepare_go_json_input(raw) {
                Err(D2Error::GoGraphConversion(message))
                    if message == "unexpected end of JSON input" =>
                {
                    return Err(unexpected_eof());
                }
                Err(D2Error::GoGraphConversion(message)) => return Err(invalid_frame(message)),
                Ok(prepared) if prepared.as_ref() != raw => {
                    let value = serde_json::from_slice(&prepared)?;
                    normalized = Some(prepared.into_owned());
                    (value, end)
                }
                _ => return Err(error.into()),
            }
        }
    };
    Ok(ParsedFrame {
        value,
        end,
        normalized,
    })
}

fn unexpected_eof() -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected EOF")
}

fn decode_batch(batch: &mut [Value], raw: &[u8]) -> io::Result<()> {
    if batch.is_empty() {
        return Err(invalid_frame("empty batch"));
    }
    let raw: Vec<&RawValue> = serde_json::from_slice(raw)?;
    for (message, raw) in batch.iter_mut().zip(raw) {
        decode_envelope(message, raw.get().as_bytes())?;
    }
    Ok(())
}

fn check_batch_ids(batch: &[Value]) -> io::Result<()> {
    let mut ids = BTreeSet::new();
    for message in batch.iter().filter(|msg| msg.get("method").is_some()) {
        let id = &message["id"];
        if !ids.insert(id.to_string()) {
            let quoted = if let Some(n) = id.as_i64() {
                let rune = u32::try_from(n)
                    .ok()
                    .and_then(char::from_u32)
                    .unwrap_or('�');
                match rune {
                    '\'' => "'\\\''".into(),
                    '"' => "'\"'".into(),
                    _ => {
                        let quoted = quote(rune.encode_utf8(&mut [0; 4]));
                        format!("'{}'", &quoted[1..quoted.len() - 1])
                    }
                }
            } else if let Some(text) = id.as_str() {
                quote(text)
            } else {
                "<nil>".into()
            };
            return Err(invalid_frame(format!("duplicate message ID {{{quoted}}}")));
        }
    }
    Ok(())
}

fn decode_envelope(message: &mut Value, raw: &[u8]) -> io::Result<()> {
    // go-sdk internal/jsonrpc2/messages.go validates the envelope before
    // handing a request to the D2 session, including converting numeric IDs.
    if !message.is_null() && !message.is_object() {
        return Err(unmarshal_error(raw, "Go value of type jsonrpc2.wireDecode"));
    }
    let field_source = |key| -> io::Result<&[u8]> {
        let fields: BTreeMap<String, &RawValue> = serde_json::from_slice(raw)?;
        Ok(fields[key].get().as_bytes())
    };
    if !message["jsonrpc"].is_null() && !message["jsonrpc"].is_string() {
        let source = field_source("jsonrpc")?;
        // Segmentio's struct-field error quotes the suffix from the field's
        // first byte. RawValue borrows that token from the original object.
        let offset = source.as_ptr().addr() - raw.as_ptr().addr();
        return Err(unmarshal_error(
            &raw[offset..],
            "Go struct field jsonrpc2.wireDecode.jsonrpc of type string",
        ));
    }
    let version = message["jsonrpc"].as_str().unwrap_or_default();
    if version != "2.0" {
        return Err(invalid_frame(format!(
            "invalid message version tag {}; expected \"2.0\"",
            quote(version),
        )));
    }
    if let Some(id) = message.get_mut("id") {
        let invalid_type = match id {
            Value::Null | Value::String(_) => None,
            Value::Number(number) => {
                let number = number.as_f64().expect("JSON number fits f64");
                // Go's amd64 conversion returns the integer indefinite value
                // when the floating-point ID is outside the signed range.
                let integer = if cfg!(target_arch = "x86_64") && number >= -(i64::MIN as f64) {
                    i64::MIN
                } else {
                    number as i64
                };
                *id = json!(integer);
                None
            }
            Value::Bool(_) => Some("bool"),
            Value::Array(_) => Some("[]interface {}"),
            Value::Object(_) => Some("map[string]interface {}"),
        };
        if let Some(kind) = invalid_type {
            return Err(invalid_frame(format!(
                "parse error: invalid ID type {kind}"
            )));
        }
    }
    let has_id = !message["id"].is_null();
    match message.get_mut("method") {
        Some(method @ Value::Null) => *method = Value::String(String::new()),
        Some(Value::String(_)) => {}
        Some(_) => {
            return Err(unmarshal_error(
                field_source("method")?,
                "Go value of type string",
            ));
        }
        None if !has_id => return Err(invalid_frame("invalid request")),
        None => {}
    }
    Ok(())
}

fn unmarshal_error(source: &[u8], target: &str) -> io::Error {
    let snippet = if source.len() >= 32 {
        [&source[..32], b"..."].concat()
    } else {
        source.to_vec()
    };
    invalid_frame(format!(
        "unmarshaling jsonrpc message: json: cannot unmarshal {} into {target}",
        d2_rs_core::quote_go_bytes(&snippet),
    ))
}

#[derive(Default)]
struct Session {
    initialized: bool,
    negotiated_version: Option<&'static str>,
    pending: BTreeMap<String, CancellationToken>,
}

impl Session {
    fn batch(&mut self, server: &Server, batch: &[Value]) -> io::Result<Option<Value>> {
        if let Some(version) = self.negotiated_version.filter(|v| *v >= NO_BATCH_SINCE) {
            return Err(invalid_frame(format!(
                "JSON-RPC batching is not supported in {NO_BATCH_SINCE} and later (request version: {version})"
            )));
        }
        check_batch_ids(batch)?;
        // Legacy SDK batches containing notifications do not produce a batch
        // response. Notifications still take effect within the session.
        let has_notification = batch
            .iter()
            .any(|request| request["id"].is_null() && request["method"].is_string());
        let responses: Vec<_> = batch
            .iter()
            .filter_map(|request| self.receive(server, request.clone(), None))
            .collect();
        Ok((!has_notification && !responses.is_empty()).then(|| json!(responses)))
    }

    fn receive(
        &mut self,
        server: &Server,
        request: Value,
        jobs: Option<&mpsc::Sender<Job>>,
    ) -> Option<Value> {
        let id = &request["id"];
        let method = request["method"].as_str()?;
        let params = &request["params"];
        if method == "notifications/cancelled" {
            if let Some(token) = self.pending.get(&params["requestId"].to_string()) {
                token.cancel();
            }
            return None;
        }
        if id.is_null() {
            return None;
        }
        let modern = params["_meta"][PROTOCOL]
            .as_str()
            .is_some_and(|v| v >= VERSIONS[0]);
        let result = if modern
            && params["_meta"][PROTOCOL]
                .as_str()
                .is_some_and(|v| !VERSIONS.contains(&v))
        {
            Err(
                json!({"code":-32022,"message":"unsupported protocol version",
                "data":{"supported":VERSIONS,"requested":params["_meta"][PROTOCOL]}}),
            )
        } else if modern
            && matches!(
                method,
                "initialize"
                    | "ping"
                    | "logging/setLevel"
                    | "resources/subscribe"
                    | "resources/unsubscribe"
            )
        {
            super::cli_log::mcp_error("method removed in the new protocol", "method", method);
            Err(error(
                -32601,
                format!("{} is not supported in the new protocol", quote(method)),
            ))
        } else if !self.initialized
            && !modern
            && !matches!(method, "initialize" | "ping" | "server/discover")
        {
            // go-sdk mcp/server.go:1990 logs the call before rejecting it.
            super::cli_log::mcp_error("method invalid during initialization", "method", method);
            Err(error(
                0,
                format!(
                    "method {} is invalid during session initialization",
                    quote(method)
                ),
            ))
        } else {
            match method {
                "initialize" if self.initialized => {
                    Err(error(0, "duplicate \"initialize\" received"))
                }
                "initialize" if params.is_null() => Err(error(
                    -32602,
                    "invalid params: \"params\" must be be provided",
                )),
                "initialize" => {
                    self.initialized = true;
                    let version = params["protocolVersion"]
                        .as_str()
                        .and_then(|requested| {
                            VERSIONS[1..].iter().copied().find(|v| *v == requested)
                        })
                        .unwrap_or(VERSIONS[1]);
                    self.negotiated_version = Some(version);
                    Ok(json!({"protocolVersion":version,"serverInfo":server_info(),
                        "capabilities":server.capabilities(),"instructions":INSTRUCTIONS}))
                }
                "server/discover" if modern => {
                    self.initialized = true;
                    Ok(identify(
                        json!({"ttlMs":0,"cacheScope":"public","supportedVersions":VERSIONS,
                        "capabilities":server.capabilities(),"instructions":INSTRUCTIONS}),
                        true,
                    ))
                }
                "ping" | "logging/setLevel" => Ok(json!({})),
                "subscriptions/listen" if modern => return None,
                "tools/list" | "resources/list" | "resources/templates/list" | "prompts/list"
                    if params["cursor"]
                        .as_str()
                        .is_some_and(|cursor| !cursor.is_empty()) =>
                {
                    Err(error(-32602, "invalid params"))
                }
                "tools/list" => Ok(identify(
                    json!({"ttlMs":0,"cacheScope":"public","tools":server.tools}),
                    modern,
                )),
                "resources/list" => {
                    let resources = if server.ui {
                        json!([{"uri":VIEWER_URI,"mimeType":VIEWER_MIME,"name":"d2_viewer",
                            "title":"D2 diagram viewer","description":"Displays the diagram returned by the render tool."}])
                    } else {
                        json!([])
                    };
                    Ok(identify(
                        json!({"resources":resources,"ttlMs":0,"cacheScope":"public"}),
                        modern,
                    ))
                }
                "resources/templates/list" => Ok(identify(
                    json!({"resourceTemplates":[],"ttlMs":0,"cacheScope":"public"}),
                    modern,
                )),
                "prompts/list" => Ok(identify(
                    json!({"prompts":[],"ttlMs":0,"cacheScope":"public"}),
                    modern,
                )),
                "resources/read" => {
                    let uri = params["uri"].as_str().unwrap_or_default();
                    if server.ui && uri == VIEWER_URI {
                        Ok(identify(
                            json!({"contents":[{"uri":uri,"mimeType":VIEWER_MIME,
                            "text":include_str!("mcp/viewer.html"),"_meta":{"ui":{"prefersBorder":true}}}],
                            "ttlMs":0,"cacheScope":"public"}),
                            modern,
                        ))
                    } else {
                        Err(
                            json!({"code":-32602,"message":"Resource not found","data":{"uri":uri}}),
                        )
                    }
                }
                "tools/call" => {
                    let name = params["name"].as_str().unwrap_or_default();
                    if server.tool(name).is_none() {
                        Err(error(-32602, format!("unknown tool {}", quote(name))))
                    } else {
                        let job = Job {
                            id: id.clone(),
                            modern,
                            name: name.into(),
                            arguments: params
                                .get("arguments")
                                .cloned()
                                .unwrap_or_else(|| json!({})),
                            token: CancellationToken::new(),
                            received: Instant::now(),
                        };
                        if let Some(jobs) = jobs.filter(|_| name != "guide") {
                            let key = id.to_string();
                            if self.pending.contains_key(&key) {
                                return Some(reply(id, Err(error(-32600, "duplicate request ID"))));
                            }
                            self.pending.insert(key, job.token.clone());
                            if jobs.send(job).is_ok() {
                                return None;
                            }
                            self.pending.remove(&id.to_string());
                            Err(error(-32603, "tool worker stopped"))
                        } else {
                            Ok(server.execute(&job))
                        }
                    }
                }
                _ => Err(error(
                    -32601,
                    format!("method not found: {}", quote(method)),
                )),
            }
        };
        Some(reply(id, result))
    }
}

impl Server {
    fn capabilities(&self) -> Value {
        if self.ui {
            json!({"tools":{},"resources":{}})
        } else {
            json!({"tools":{}})
        }
    }

    fn tool(&self, name: &str) -> Option<&Value> {
        self.tools
            .as_array()?
            .iter()
            .find(|tool| tool["name"] == name)
    }

    fn execute(&self, job: &Job) -> Value {
        let queue_time = job.received.elapsed();
        let work = || {
            let _parent = super::watch::track_cancellation(job.token.clone());
            let _deadline = super::deadline::Scope::document(Some(self.timeout - queue_time));
            let args = &job.arguments;
            let schema = &self.tool(&job.name).unwrap()["inputSchema"];
            let result = if let Err(message) = validate_args(args, schema) {
                failure(message)
            } else {
                match job.name.as_str() {
                    "guide" => guide::guide(args),
                    "check" => input::check(&self.files, args),
                    "render" => render::render(self, args),
                    "storyboard" => motion::storyboard(self, args),
                    "lint_motion" => motion::lint_motion(self, args),
                    _ => unreachable!("registered tool"),
                }
            };
            if result["isError"] == true && job.received.elapsed() >= self.timeout {
                timed_out(self.timeout)
            } else {
                result
            }
        };
        let result = if queue_time >= self.timeout {
            timed_out(self.timeout)
        } else if job.token.is_cancelled() {
            failure("context canceled")
        } else {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(work))
                .unwrap_or_else(|_| failure("internal error"))
        };
        let result = if job.token.is_cancelled() {
            failure("context canceled")
        } else {
            result
        };
        identify(result, job.modern)
    }
}

fn timed_out(timeout: Duration) -> Value {
    let seconds = timeout.as_secs();
    let duration = if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m{}s", seconds / 60, seconds % 60)
    };
    failure(format!("timed out after {duration}"))
}

fn validate_args(args: &Value, schema: &Value) -> Result<(), String> {
    let Some(args) = args.as_object() else {
        return Err(if args.is_null() {
            "internal error: runtime error: invalid memory address or nil pointer dereference"
                .into()
        } else {
            format!(
                "validating \"arguments\": unmarshaling arguments: json: cannot unmarshal {} into Go value of type map[string]interface {{}}",
                quote(&args.to_string())
            )
        });
    };
    let prefix = "validating \"arguments\": validating root:";
    let properties = schema["properties"].as_object().unwrap();
    for (name, shape) in properties {
        let Some(value) = args.get(name) else {
            continue;
        };
        let actual = match value {
            Value::Null => "null",
            Value::Bool(_) => "boolean",
            Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
            Value::Number(n) if n.as_f64().is_some_and(|value| value.fract() == 0.) => "integer",
            Value::Number(_) => "number",
            Value::String(_) => "string",
            Value::Array(_) => "array",
            Value::Object(_) => "object",
        };
        let want = shape["type"].as_str().unwrap();
        if actual != want {
            let display = if value.is_null() {
                "<invalid reflect.Value>".into()
            } else {
                value
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| value.to_string())
            };
            return Err(format!(
                "{prefix} validating /properties/{name}: type: {display} has type \"{actual}\", want \"{want}\""
            ));
        }
        // jsonschema-go prints the instance as a big.Rat and the bound as %f.
        if let (Some(minimum), Some(number)) = (shape["minimum"].as_f64(), value.as_i64())
            && (number as f64) < minimum
        {
            return Err(format!(
                "{prefix} validating /properties/{name}: minimum: {number}/1 is less than {minimum:.6}"
            ));
        }
        if let Some(options) = shape["enum"].as_array()
            && !options.contains(value)
        {
            let options = options
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ");
            let value = value.as_str().unwrap();
            return Err(format!(
                "{prefix} validating /properties/{name}: enum: {value} does not equal any of: [{options}]"
            ));
        }
        if actual == "array" {
            if let Some(items) = shape.get("items") {
                let want = items["type"].as_str().unwrap();
                for item in value.as_array().unwrap() {
                    let item_type = match item {
                        Value::Null => "null",
                        Value::Bool(_) => "boolean",
                        Value::Number(n) if n.is_i64() || n.is_u64() => "integer",
                        Value::Number(n) if n.as_f64().is_some_and(|value| value.fract() == 0.) => {
                            "integer"
                        }
                        Value::Number(_) => "number",
                        Value::String(_) => "string",
                        Value::Array(_) => "array",
                        Value::Object(_) => "object",
                    };
                    if item_type != want {
                        let display = if item.is_null() {
                            "<invalid reflect.Value>".into()
                        } else {
                            item.as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| item.to_string())
                        };
                        return Err(format!(
                            "{prefix} validating /properties/{name}: validating /properties/{name}/items: type: {display} has type \"{item_type}\", want \"{want}\""
                        ));
                    }
                    if let Some(options) = items["enum"].as_array()
                        && !options.contains(item)
                    {
                        let options = options
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(" ");
                        let shown = item.as_str().unwrap();
                        return Err(format!(
                            "{prefix} validating /properties/{name}: validating /properties/{name}/items: enum: {shown} does not equal any of: [{options}]"
                        ));
                    }
                }
            }
        }
    }
    let extra = args
        .keys()
        .filter(|key| !properties.contains_key(*key))
        .map(|key| quote(key))
        .collect::<Vec<_>>();
    if !extra.is_empty() {
        return Err(format!(
            "{prefix} unexpected additional properties [{}]",
            extra.join(" ")
        ));
    }
    Ok(())
}

fn server_info() -> Value {
    json!({"name":"d2","title":"D2","version":d2_rs_render::D2_VERSION,"websiteUrl":"https://d2lang.com"})
}

fn identify(mut result: Value, modern: bool) -> Value {
    if modern {
        result["resultType"] = json!("complete");
        result["_meta"][SERVER_INFO] = server_info();
    }
    result
}

fn reply(id: &Value, result: Result<Value, Value>) -> Value {
    match result {
        Ok(result) => json!({"jsonrpc":"2.0","id":id,"result":result}),
        Err(error) => json!({"jsonrpc":"2.0","id":id,"error":error}),
    }
}

fn error(code: i32, message: impl AsRef<str>) -> Value {
    json!({"code":code,"message":message.as_ref()})
}

fn quote(text: &str) -> String {
    d2_rs_core::quote_go_bytes(text.as_bytes())
}

fn text(text: impl AsRef<str>) -> Value {
    json!({"type":"text","text":text.as_ref()})
}

fn status(ok: bool) -> Value {
    json!({"ok":ok,"diagnostics":[],"warnings":[]})
}

fn failure(message: impl AsRef<str>) -> Value {
    json!({"isError":true,"content":[text(message)],
        "structuredContent":status(false)})
}

fn plural(count: usize, word: &str) -> String {
    let suffix = if count == 1 { "" } else { "s" };
    format!("{count} {word}{suffix}")
}
