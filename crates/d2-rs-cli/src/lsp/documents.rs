// SPDX-License-Identifier: MPL-2.0
//! Document synchronization and the text operations served by the native LSP.

use super::super::{ImportOpener, compile_ir_with_native_imports, filesystem_import_opener};
use super::{Notification, RpcError, rpc_error, write_frame};
use d2_rs_core::ast::{self, Child, Node as _, Range, Shared};
use d2_rs_editor::{CompletionKind, PositionEncoding, completion_items};
use d2_rs_language::{ParseOptions, compiler, format, parse};
use serde::Deserialize;
use serde_json::value::RawValue;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Cursor, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

mod color_presentation;
mod colors;
mod cursor;
mod near;
mod renamecheck;
mod semantic;
mod sqlkey;
mod symbols;
mod variables;

const MAX_DOCUMENT: usize = 2 << 20;
const EDIT_DELAY: Duration = Duration::from_millis(150);

#[derive(Clone)]
struct Document {
    path: Option<PathBuf>,
    version: i32,
    text: Arc<str>,
    diagnose_at: Option<Instant>,
    syntax: OnceCell<Rc<ast::Map>>,
    link_sources: OnceCell<Arc<[LinkSource]>>,
    symbols: OnceCell<Arc<Value>>,
}

enum LinkSource {
    Web(Value),
    Import { range: Range, path: String },
}

struct SourceBytes(Arc<str>);

impl AsRef<[u8]> for SourceBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

#[derive(Default)]
pub(super) struct Documents(BTreeMap<String, Document>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentParams {
    text_document: DocumentId,
}

#[derive(Deserialize)]
struct DocumentId {
    uri: String,
}

#[derive(Deserialize)]
struct VersionedDocument {
    uri: String,
    version: i32,
}

#[derive(Clone, Copy, Default, Deserialize, serde::Serialize)]
struct Position {
    line: i64,
    character: i64,
}

impl Position {
    fn from_source(value: ast::Position) -> Self {
        Self {
            line: value.line,
            character: value.column,
        }
    }
}

#[derive(Deserialize)]
struct Text {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DidOpen {
    text_document: OpenedDocument,
}

#[derive(Deserialize)]
struct OpenedDocument {
    #[serde(flatten)]
    id: VersionedDocument,
    #[serde(flatten)]
    text: Text,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DidChange {
    text_document: VersionedDocument,
    content_changes: Vec<Text>,
}

impl Documents {
    pub(super) fn notify(
        &mut self,
        method: &str,
        params: Value,
        output: &mut impl Write,
    ) -> io::Result<()> {
        let mut immediate = None;
        match method {
            "textDocument/didOpen" => {
                let Ok(params) = serde_json::from_value::<DidOpen>(params) else {
                    return Ok(());
                };
                let OpenedDocument { id, text } = params.text_document;
                if id.uri.is_empty() {
                    return Ok(());
                }
                let path = reqwest::Url::parse(&id.uri)
                    .ok()
                    .and_then(|uri| uri.to_file_path().ok());
                immediate = Some(id.uri.clone());
                self.0.insert(
                    id.uri,
                    Document {
                        path,
                        version: id.version,
                        text: text.text.into(),
                        diagnose_at: None,
                        syntax: OnceCell::new(),
                        link_sources: OnceCell::new(),
                        symbols: OnceCell::new(),
                    },
                );
            }
            "textDocument/didChange" => {
                let Ok(mut params) = serde_json::from_value::<DidChange>(params) else {
                    return Ok(());
                };
                let Some(edit) = params.content_changes.pop() else {
                    return Ok(());
                };
                let Some(doc) = self.0.get_mut(&params.text_document.uri) else {
                    return Ok(());
                };
                if params.text_document.version <= doc.version {
                    return Ok(());
                }
                doc.text = edit.text.into();
                doc.version = params.text_document.version;
                doc.syntax.take();
                doc.link_sources.take();
                doc.symbols.take();
            }
            "textDocument/didSave" | "textDocument/didClose" => {
                let Ok(params) = serde_json::from_value::<DocumentParams>(params) else {
                    return Ok(());
                };
                let uri = params.text_document.uri;
                if !self.0.contains_key(&uri) {
                    return Ok(());
                }
                if method == "textDocument/didClose" {
                    self.0.remove(&uri);
                    publish(output, json!({ "uri": uri, "diagnostics": [] }))?;
                } else {
                    immediate = Some(uri);
                }
            }
            "workspace/didChangeWatchedFiles" => {}
            _ => return Ok(()),
        }
        let now = Instant::now();
        for (uri, document) in &mut self.0 {
            document.diagnose_at = Some(if immediate.as_ref() == Some(uri) {
                now
            } else {
                now + EDIT_DELAY
            });
        }
        Ok(())
    }

    pub(super) fn next_diagnostic(&self) -> Option<Duration> {
        self.0
            .values()
            .filter_map(|doc| doc.diagnose_at)
            .min()
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
    }

    pub(super) fn publish_due(&mut self, output: &mut impl Write) -> io::Result<()> {
        let now = Instant::now();
        let due = self
            .0
            .iter()
            .filter(|(_, doc)| doc.diagnose_at.is_some_and(|time| time <= now))
            .map(|(uri, _)| uri.clone())
            .collect::<Vec<_>>();
        for uri in due {
            let doc = self.0.get_mut(&uri).unwrap();
            doc.diagnose_at = None;
            let doc = doc.clone();
            let diagnostics =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.diagnostics(&doc)))
                    .unwrap_or_else(|_| vec![line_zero(1, "internal error".into())]);
            publish(
                output,
                json!({
                    "uri": uri,
                    "version": doc.version,
                    "diagnostics": diagnostics,
                }),
            )?;
        }
        Ok(())
    }

    fn diagnostics(&self, doc: &Document) -> Vec<Value> {
        if doc.text.len() > MAX_DOCUMENT {
            return vec![line_zero(
                3,
                "file is too large for D2 language features".into(),
            )];
        }
        let parsed = doc.parse(true);
        let root = Shared::new(parsed.map);
        let errors = if let Some(error) = parsed.error {
            if let Some(errors) = error.errors {
                errors
            } else {
                return vec![line_zero(1, error.to_string())];
            }
        } else {
            let overlay = self
                .0
                .values()
                .filter_map(|opened| Some((opened.path.clone()?, Arc::clone(&opened.text))))
                .rev()
                .collect::<BTreeMap<_, _>>();
            let mut disk = filesystem_import_opener();
            let import_opener = doc.path.as_ref().map(|_| -> ImportOpener {
                Box::new(move |path| {
                    if let Some(text) = overlay.get(Path::new(path)) {
                        return Ok(Box::new(Cursor::new(SourceBytes(Arc::clone(text)))));
                    }
                    disk(path)
                })
            });
            match compile_ir_with_native_imports(
                root.clone(),
                compiler::CompileOptions {
                    import_opener,
                    utf16_positions: true,
                },
            ) {
                Ok((compiled, board)) if compiled.errors.is_empty() => {
                    match compiled.validate_graph_materialization(board) {
                        Ok(()) => Vec::new(),
                        Err(compiler::GraphCompileError::InvalidAttributes(errors)) => errors,
                        Err(error) => return vec![line_zero(1, error.to_string())],
                    }
                }
                Ok((compiled, _)) => compiled.errors,
                Err(error) => return vec![line_zero(1, error.to_string())],
            }
        };
        self.diagnostic_ranges(doc, &root.read(), errors)
    }

    fn diagnostic_ranges(
        &self,
        doc: &Document,
        root: &ast::Map,
        mut errors: Vec<ast::Error>,
    ) -> Vec<Value> {
        let path = doc
            .path
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or_default();
        let mut imports = BTreeMap::new();
        if errors.iter().any(|error| error.range.path != path) {
            for child in root.children() {
                collect_imports(child, path, &mut imports);
            }
        }
        let location = |range: &Range| {
            imports.get(&range.path).cloned().unwrap_or_else(|| Range {
                end: ast::Position {
                    column: 1,
                    ..Default::default()
                },
                ..Default::default()
            })
        };
        errors.sort_by_key(|error| {
            let start = if error.range.path == path {
                error.range.start
            } else {
                location(&error.range).start
            };
            (start.line, start.column)
        });
        errors
            .into_iter()
            .map(|error| {
                let source = &error.range;
                let prefix = format!("{source}: ");
                let message = error
                    .message
                    .strip_prefix(&prefix)
                    .unwrap_or(&error.message);
                if source.path == path {
                    return diagnostic(1, nonempty_range(source.clone()), message);
                }
                let imported_path = Path::new(&source.path);
                let name = imported_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or(&source.path);
                let mut result = diagnostic(
                    1,
                    nonempty_range(location(source)),
                    format!("{name}:{}: {message}", source.start),
                );
                let uri = self
                    .0
                    .iter()
                    .find(|(_, opened)| opened.path.as_deref() == Some(imported_path))
                    .map(|(uri, _)| uri.clone())
                    .or_else(|| {
                        reqwest::Url::from_file_path(imported_path)
                            .ok()
                            .map(|uri| uri.to_string())
                    });
                if let Some(uri) = uri {
                    result["relatedInformation"] = json!([{
                        "location": { "uri": uri, "range": lsp_range(source.start, source.end) },
                        "message": message,
                    }]);
                }
                result
            })
            .collect()
    }

    pub(super) fn request(
        &self,
        method: &str,
        raw: Option<&RawValue>,
        hover_markdown: bool,
        document_changes: bool,
    ) -> Result<Value, RpcError> {
        if !matches!(
            method,
            "textDocument/formatting"
                | "textDocument/documentFormatting"
                | "textDocument/completion"
                | "textDocument/hover"
                | "textDocument/documentSymbol"
                | "textDocument/foldingRange"
                | "textDocument/documentLink"
                | "textDocument/definition"
                | "textDocument/references"
                | "textDocument/prepareRename"
                | "textDocument/rename"
                | "textDocument/documentColor"
                | "textDocument/colorPresentation"
        ) {
            return Err(rpc_error(-32601, "method not found"));
        }
        // Go decodes textDocumentPositionParams before any method-specific type.
        let params = color_presentation::Params::decode(raw)?;
        let (uri, position) = params.document()?;
        let Some(doc) = self.request_document(&uri, position)? else {
            return Ok(Value::Null);
        };
        Ok(match method {
            "textDocument/formatting" | "textDocument/documentFormatting" => doc.format(),
            "textDocument/completion" => complete(doc, position),
            "textDocument/colorPresentation" => params.present()?,
            "textDocument/documentSymbol" => doc
                .symbols
                .get_or_init(|| Arc::new(symbols::outline(doc.syntax())))
                .as_ref()
                .clone(),
            "textDocument/foldingRange" => {
                let mut ranges = Vec::new();
                folds(doc.syntax(), true, &mut ranges);
                Value::Array(ranges)
            }
            "textDocument/documentLink" => self.links(doc, &uri),
            "textDocument/documentColor" => colors::colors(doc.syntax()),
            _ => {
                if method == "textDocument/hover"
                    && let Some(hover) =
                        cursor::keyword_hover(doc.syntax(), position, hover_markdown)
                {
                    return Ok(hover);
                }
                let request = semantic::Request {
                    uri: &uri,
                    doc,
                    pos: position,
                    markdown: hover_markdown,
                    document_changes,
                };
                return self.semantic(method, &request, &params);
            }
        })
    }

    fn request_document(
        &self,
        uri: &str,
        position: Position,
    ) -> Result<Option<&Document>, RpcError> {
        let doc = self
            .0
            .get(uri)
            .ok_or_else(|| rpc_error(-32602, "document is not open"))?;
        if doc.text.len() > MAX_DOCUMENT {
            return Ok(None);
        }
        if position.line < 0 || position.character < 0 {
            return Err(rpc_error(-32602, "position must be nonnegative"));
        }
        Ok(Some(doc))
    }

    /// links.go importLocation.
    fn import_location(&self, doc: &Document, uri: &str, import: &ast::Import) -> Option<Value> {
        let parent = doc.path.as_deref()?.to_str()?;
        let path = import_path(parent, import)?;
        let target = self.import_uri(doc, uri, &path)?;
        let origin = ast::Position::default();
        Some(json!({ "uri": target, "range": lsp_range(origin, origin) }))
    }

    fn links(&self, doc: &Document, uri: &str) -> Value {
        // Link ranges depend on the document version. Import targets can
        // become available on disk or in another buffer between requests.
        let sources = doc.link_sources.get_or_init(|| link_sources(doc));
        Value::Array(
            sources
                .iter()
                .filter_map(|source| match source {
                    LinkSource::Web(link) => Some(link.clone()),
                    LinkSource::Import { range, path } => self
                        .import_uri(doc, uri, path)
                        .map(|target| document_link(range, &target)),
                })
                .collect(),
        )
    }

    fn import_uri(&self, doc: &Document, uri: &str, path: &str) -> Option<String> {
        let file = Path::new(path);
        if doc.path.as_deref() == Some(file) {
            return Some(uri.to_owned());
        }
        if let Some((uri, _)) = self
            .0
            .iter()
            .find(|(_, opened)| opened.path.as_deref() == Some(file))
        {
            return Some(uri.clone());
        }
        // An open buffer can supply an unsaved import. Otherwise only
        // existing regular files are links, retaining the import spelling.
        std::fs::metadata(file)
            .is_ok_and(|info| info.is_file())
            .then(|| path_to_uri(path))
    }
}

impl Document {
    fn syntax(&self) -> &ast::Map {
        self.syntax_rc_ref()
    }

    fn syntax_rc_ref(&self) -> &Rc<ast::Map> {
        self.syntax.get_or_init(|| Rc::new(self.parse(true).map))
    }

    fn syntax_rc(&self) -> Rc<ast::Map> {
        Rc::clone(self.syntax_rc_ref())
    }

    /// renamecheck.go renameFile: a closed import read from disk.
    fn closed(path: &str, text: String) -> Self {
        Self {
            path: Some(PathBuf::from(path)),
            version: 0,
            text: text.into(),
            diagnose_at: None,
            syntax: OnceCell::new(),
            link_sources: OnceCell::new(),
            symbols: OnceCell::new(),
        }
    }

    fn parse(&self, utf16_positions: bool) -> d2_rs_language::ParseOutput {
        let path = self
            .path
            .as_deref()
            .and_then(Path::to_str)
            .unwrap_or_default();
        parse(
            path,
            self.text.as_bytes(),
            Some(ParseOptions {
                utf16_positions,
                errors: None,
            }),
        )
    }

    fn format(&self) -> Value {
        let parsed = self.parse(false);
        if parsed.error.is_some() {
            return Value::Null;
        }
        let formatted = format::format(&Child::Map(Shared::new(parsed.map)));
        if formatted == self.text.as_bytes() {
            return json!([]);
        }
        json!([{
            "range": {
                "start": { "line": 0, "character": 0 },
                "end": { "line": self.text.bytes().filter(|byte| *byte == b'\n').count() + 1, "character": 0 },
            },
            "newText": String::from_utf8_lossy(&formatted),
        }])
    }
}

fn collect_imports(child: Child, path: &str, imports: &mut BTreeMap<String, Range>) {
    if let Child::Import(import) = &child {
        let import = import.read();
        if let Some(file) = import_path(path, &import) {
            imports.entry(file).or_insert_with(|| import.range.clone());
        }
    }
    for child in child.children() {
        collect_imports(child, path, imports);
    }
}

fn import_path(parent: &str, import: &ast::Import) -> Option<String> {
    let mut name = import.path_with_pre();
    if name.is_empty() || parent.is_empty() {
        return None;
    }
    if !name.ends_with(".d2") {
        name.push_str(".d2");
    }
    Some(compiler::imports::native_import_path(parent, &name))
}

fn path_to_uri(path: &str) -> String {
    // d2lsp/lspserver/uri.go builds a net/url.URL from a decoded file path.
    #[cfg(windows)]
    let native = path.replace('\\', "/");
    #[cfg(windows)]
    let path = native.as_str();
    let mut uri = String::from("file://");
    if let Some(network) = path.strip_prefix("//") {
        let (host, share) = network.split_once('/').unwrap_or((network, ""));
        push_uri_part(&mut uri, host, b"!$&'()*+,;=:[]<>\"");
        uri.push('/');
        push_uri_part(&mut uri, share, b"$&+,/:;=@");
    } else {
        if path.as_bytes().get(1) == Some(&b':') {
            uri.push('/');
        }
        push_uri_part(&mut uri, path, b"$&+,/:;=@");
    }
    uri
}

fn push_uri_part(uri: &mut String, text: &str, allowed: &[u8]) {
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) || allowed.contains(&byte) {
            uri.push(char::from(byte));
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
}

fn link_sources(doc: &Document) -> Arc<[LinkSource]> {
    let mut sources = Vec::new();
    let mut pending = doc.syntax().children();
    pending.reverse();
    while let Some(child) = pending.pop() {
        let source = match &child {
            Child::Key(key) => web_link(&key.read()).map(LinkSource::Web),
            Child::Import(import) => {
                let import = import.read();
                doc.path
                    .as_deref()
                    .and_then(Path::to_str)
                    .and_then(|parent| import_path(parent, &import))
                    .map(|path| LinkSource::Import {
                        range: import.range.clone(),
                        path,
                    })
            }
            _ => None,
        };
        sources.extend(source);
        pending.extend(child.children().into_iter().rev());
    }
    sources.into()
}

fn web_link(key: &ast::Key) -> Option<Value> {
    let path = if key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) {
        key.edge_key.as_ref()
    } else {
        key.key.as_ref()
    }?
    .read();
    path.path.as_ref().filter(|parts| !parts.is_empty())?;
    let last = path.last()?;
    let name = last.read();
    let name = name.unquoted_string.as_ref()?.read();
    use ast::Scalar as _;
    let name = name.scalar_string();
    if !matches!(
        d2_rs_core::ir::go_lowercase_text(&name).as_str(),
        "icon" | "link"
    ) {
        return None;
    }
    let literal = |value: &dyn ast::StringNode| {
        let text = value.scalar_string();
        (value.children().is_empty()
            && (text.starts_with("http://") || text.starts_with("https://")))
        .then(|| document_link(&value.range(), &text))
    };
    let primary = key.primary.unbox().filter(|node| {
        matches!(
            node,
            Child::Unquoted(_) | Child::DoubleQuoted(_) | Child::SingleQuoted(_) | Child::Block(_)
        )
    });
    match primary.or_else(|| key.value.string_box().unbox())? {
        Child::Unquoted(value) => literal(&*value.read()),
        Child::DoubleQuoted(value) => literal(&*value.read()),
        Child::SingleQuoted(value) => literal(&*value.read()),
        Child::Block(value) => literal(&*value.read()),
        _ => None,
    }
}

fn document_link(range: &Range, target: &str) -> Value {
    json!({ "range": lsp_range(range.start, range.end), "target": target })
}

fn publish(output: &mut impl Write, params: Value) -> io::Result<()> {
    write_frame(
        output,
        &Notification {
            jsonrpc: "2.0",
            method: "textDocument/publishDiagnostics",
            params,
        },
    )
}

fn lsp_range(start: ast::Position, end: ast::Position) -> Value {
    json!({ "start": Position::from_source(start), "end": Position::from_source(end) })
}

fn nonempty_range(mut range: Range) -> Range {
    if (range.end.line, range.end.column) <= (range.start.line, range.start.column) {
        range.end = range.start;
        range.end.column += 1;
    }
    range
}

fn diagnostic(severity: u8, range: Range, message: impl AsRef<str>) -> Value {
    json!({
        "range": lsp_range(range.start, range.end),
        "severity": severity, "source": "d2", "message": message.as_ref(),
    })
}

fn line_zero(severity: u8, message: String) -> Value {
    diagnostic(severity, nonempty_range(Range::default()), message)
}

fn complete(doc: &Document, pos: Position) -> Value {
    let items = completion_items(
        &doc.text,
        pos.line as usize,
        pos.character as usize,
        PositionEncoding::Utf16,
    );
    Value::Array(
        items
            .into_iter()
            .map(|item| {
                let kind = match item.kind {
                    CompletionKind::Keyword => 14,
                    CompletionKind::Style => 10,
                    CompletionKind::Shape => 12,
                };
                let mut value = json!({ "label": item.label, "kind": kind });
                if !item.detail.is_empty() {
                    value["detail"] = json!(item.detail);
                }
                if item.insert_text.is_empty() {
                    value["textEdit"] =
                        json!({ "range": { "start": pos, "end": pos }, "newText": "" });
                } else {
                    value["insertText"] = json!(item.insert_text);
                }
                value
            })
            .collect(),
    )
}

fn folds(node: &dyn ast::Node, root: bool, ranges: &mut Vec<Value>) {
    let children = node.children();
    let kind = node.node_type();
    if kind == "map" {
        for child in &children {
            if let Child::Comment(comment) = child {
                let comment = comment.read();
                if !comment.range.one_line() {
                    ranges.push(json!({ "startLine": comment.range.start.line, "endLine": comment.range.end.line, "kind": "comment" }));
                }
            }
        }
    }
    if !root {
        let range = node.range();
        let start = range.start.line;
        let end = range.end.line;
        if kind == "block comment" && end > start {
            ranges.push(json!({ "startLine": start, "endLine": end, "kind": "comment" }));
        }
        if (kind == "map" || kind == "array" || kind.ends_with(" block string")) && end - 1 > start
        {
            ranges.push(json!({ "startLine": start, "endLine": end - 1 }));
        }
    }
    for child in children {
        folds(&child, false, ranges);
    }
}
