// SPDX-License-Identifier: MPL-2.0
//! Native D2 v0.10.0 MCP entry point (d2cli/mcp.go and mcp_transport.go).
use super::{CommandError, command_line};
use d2_rs_core::CancellationToken;
use d2_rs_scenebuild::ImageLocalFiles;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{self, BufRead, Read, Write};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

mod guide;
mod input;
mod render;

const MAX_LINE: usize = 16 << 20;
const VIEWER_URI: &str = "ui://d2/viewer";
const VIEWER_MIME: &str = "text/html;profile=mcp-app";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
const PROTOCOL: &str = "io.modelcontextprotocol/protocolVersion";
const VERSIONS: [&str; 5] = [
    "2026-07-28",
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];
const INSTRUCTIONS: &str = r#"D2 turns text into diagrams: software architecture, sequence, entity-relationship and class diagrams. It is not for charts, Gantt charts or mind maps.
Workflow: call guide once per conversation, write D2, call render, look at the image, fix and render again.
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
        tools[2]["_meta"] = json!({"ui":{"resourceUri":VIEWER_URI}});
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
    serve(server).map_err(|error| error.to_string())?;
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
        let mut input = io::stdin().lock();
        loop {
            let line = read_message(&mut input);
            let end = !matches!(line, Ok(Some(_)));
            if read_events.send(Event::Input(line)).is_err() || end {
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
                    Value::Array(batch) => session.batch(&server, &batch),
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

fn write_response(out: &mut impl Write, response: Value) -> io::Result<()> {
    serde_json::to_writer(&mut *out, &response)?;
    out.write_all(b"\n")?;
    out.flush()
}

fn read_message(input: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut *input)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(None);
        }
        if line.len() > MAX_LINE && !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bufio.Scanner: token too long",
            ));
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        return serde_json::from_slice(&line)
            .map(Some)
            .map_err(io::Error::from);
    }
}

#[derive(Default)]
struct Session {
    initialized: bool,
    pending: BTreeMap<String, CancellationToken>,
}

impl Session {
    fn batch(&mut self, server: &Server, batch: &[Value]) -> Option<Value> {
        // Legacy SDK batches containing notifications do not produce a batch
        // response. Notifications still take effect within the session.
        let has_notification = batch
            .iter()
            .any(|request| request["id"].is_null() && request["method"].is_string());
        let responses: Vec<_> = batch
            .iter()
            .filter_map(|request| self.receive(server, request.clone(), None))
            .collect();
        (!has_notification && !responses.is_empty()).then(|| json!(responses))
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
        let result = if request["jsonrpc"] != "2.0" || !(id.is_string() || id.is_i64()) {
            Err(error(-32600, "invalid request"))
        } else if modern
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
            Err(error(
                -32601,
                format!("{} is not supported in the new protocol", quote(method)),
            ))
        } else if !self.initialized
            && !modern
            && !matches!(method, "initialize" | "ping" | "server/discover")
        {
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
                        .filter(|v| VERSIONS[1..].contains(v))
                        .unwrap_or(VERSIONS[1]);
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
                    json!({"tools":server.tools,"ttlMs":0,"cacheScope":"public"}),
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
    json!({"name":"d2","title":"D2","version":command_line::CLI_VERSION.trim_end(),"websiteUrl":"https://d2lang.com"})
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
