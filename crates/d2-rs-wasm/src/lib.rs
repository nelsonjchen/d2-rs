// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! WebAssembly and JavaScript bindings for d2-rs: a Rust port of upstream D2's
//! `d2js` package, covering compile, layout, render, validate and source-editing calls.
//!
//! The API takes and returns JSON strings, which keeps it portable across
//! browsers, Node.js and bundlers and keeps 64-bit seeds exact. It needs no
//! filesystem. The `oracle-fixtures` feature compiles tests that read
//! regenerated Go-oracle artifacts.

use base64::Engine as _;
use d2_rs_core::{
    CancellationToken, Node, NodeId,
    ast::{Child, Map as AstMap, Shared},
};
use d2_rs_editor::{
    MoveOptions, PositionEncoding, SourceEdit, SourcePosition, apply_edits, board_at_position,
    board_at_signed_position, completion_items, create_root_field, delete_root_field,
    memory_import_opener, move_object_with_options, reconnect_edge, reference_ranges,
    reference_ranges_with_files, rename_root_field, set_root_field,
};
use d2_rs_elk::{ElkEdge, ElkGraph, ElkLabel, ElkNode, ElkPort};
use d2_rs_export::render_ascii_with_options;
use d2_rs_language::{ParseOptions, compiler, parse, parse_map_key};
use d2_rs_layout::{EngineKind, LayoutDispatcher};
use d2_rs_lib::{
    D2Options, layout_json, layout_json_with_cancellation, route_edges_json,
    route_edges_json_with_cancellation,
};
use d2_rs_render::RenderOptions;
use d2_rs_tala::{Engine, Graph, LayoutOptions};
use d2_rs_text::d2fonts::CustomFonts;
use d2_rs_text::markdown::html::render_markdown_html as render_d2_markdown_html;
use d2_rs_text::measure::{
    TrueTypeFont, bundled_fuzzy_bubbles_bold, bundled_fuzzy_bubbles_regular,
    bundled_source_code_pro_bold, bundled_source_code_pro_italic, bundled_source_code_pro_regular,
    bundled_source_code_pro_semibold, bundled_source_sans_pro_bold, bundled_source_sans_pro_italic,
    bundled_source_sans_pro_regular, bundled_source_sans_pro_semibold,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::rc::Rc;
use std::str::FromStr;
use std::sync::OnceLock;
use wasm_bindgen::prelude::*;

const GET_OBJ_ORDER_DEPRECATION: &str = "d2.getObjOrder is deprecated and will be removed after one compatibility release; use d2oracle.GetObjOrder in Go integrations.";
const GET_ELK_GRAPH_DEPRECATION: &str = "d2.getELKGraph is deprecated and will be removed after one compatibility release; use d2.compile with options.layout set to \"elk\".";

static GET_OBJ_ORDER_DEPRECATION_WARNED: OnceLock<()> = OnceLock::new();
static GET_ELK_GRAPH_DEPRECATION_WARNED: OnceLock<()> = OnceLock::new();

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(inline_js = r#"
export function warnConsole(message) {
  try {
    const consoleObject = globalThis.console;
    if (consoleObject && typeof consoleObject.warn === "function") {
      consoleObject.warn(message);
    }
  } catch (_) {
    // Match d2wasm/api.go: a host warning handler can throw.
  }
}
"#)]
extern "C" {
    #[wasm_bindgen(js_name = warnConsole)]
    fn warn_console(message: &str);
}

#[cfg(not(target_arch = "wasm32"))]
fn warn_console(_message: &str) {}

fn warn_deprecated_once(warned: &OnceLock<()>, message: &'static str) {
    if warned.set(()).is_ok() {
        warn_console(message);
    }
}

// d2wasm/functions.go forwards the compiler's ordered findings before
// layout. Graph errors suppress graph-dependent and overlapping warnings.
#[cfg(target_arch = "wasm32")]
fn emit_compile_warnings(compiler: &compiler::Compiler, errors: &[d2_rs_core::ast::Error]) {
    if compiler.warnings.is_empty() {
        return;
    }
    let mut ranges: Vec<_> = errors.iter().map(|error| &error.range).collect();
    ranges.sort_unstable_by(|a, b| {
        (&a.path, a.start.byte, a.end.byte).cmp(&(&b.path, b.start.byte, b.end.byte))
    });
    let mut pending = ranges.as_slice();
    for warning in &compiler.warnings {
        if !ranges.is_empty() {
            if !matches!(
                warning.code.as_str(),
                "deprecated-sequence-diagram"
                    | "deprecated-shape-name"
                    | "deprecated-constraint-name"
                    | "deprecated-config-key"
            ) {
                continue;
            }
            let range = &warning.range;
            while let Some((next, rest)) = pending.split_first() {
                if next.path > range.path
                    || (next.path == range.path && next.end.byte > range.start.byte)
                {
                    break;
                }
                pending = rest;
            }
            if pending
                .first()
                .is_some_and(|next| next.path == range.path && next.start.byte < range.end.byte)
            {
                continue;
            }
        }
        warn_console(&format!("{}: {}", warning.range, warning.message));
    }
}

/// Lays out a serialized [`d2_rs_tala::Graph`] and returns a serialized
/// [`d2_rs_tala::LayoutResult`].
///
/// `options_json` has the same shape as [`LayoutOptions`], for example
/// `{"seeds":[1]}`. Passing an empty string uses the default options.
///
/// # Errors
///
/// Returns a JavaScript exception string when either JSON document is invalid
/// or the layout engine cannot produce geometry.
#[wasm_bindgen]
pub fn layout_graph_json(graph_json: &str, options_json: &str) -> Result<String, JsValue> {
    layout_graph_json_impl(graph_json, options_json).map_err(js_error)
}

/// A shared cooperative cancellation handle for calls made from a worker or
/// another host task. Cancellation is observed at TALA seed, stage, routing,
/// and work-guard boundaries; a synchronous call on the same JavaScript
/// thread cannot be interrupted until control returns to the host.
#[wasm_bindgen]
pub struct WasmCancellationToken {
    inner: CancellationToken,
}

#[wasm_bindgen]
impl WasmCancellationToken {
    /// Creates a token in the non-cancelled state.
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            inner: CancellationToken::new(),
        }
    }

    /// Requests cancellation for calls sharing this token.
    pub fn cancel(&self) {
        self.inner.cancel();
    }

    /// Records deadline expiration, preserving whichever context cause occurred first.
    pub fn expire(&self) {
        self.inner.expire();
    }

    /// Returns whether cancellation has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.inner.is_cancelled()
    }
}

impl Default for WasmCancellationToken {
    fn default() -> Self {
        Self::new()
    }
}

/// Lays out a serialized graph while observing a shared cancellation token.
#[wasm_bindgen]
pub fn layout_graph_json_with_cancellation(
    graph_json: &str,
    options_json: &str,
    token: &WasmCancellationToken,
) -> Result<String, JsValue> {
    layout_graph_json_with_cancellation_impl(graph_json, options_json, &token.inner)
        .map_err(js_error)
}

/// Lays out a D2 serialized-graph JSON document and returns the same document
/// with object boxes, edge routes, and label positions updated.
///
/// `options_json` has the shape `{"seeds":[1,2,3]}`. Passing an empty string
/// uses the default options.
///
/// # Errors
///
/// Returns a JavaScript exception string when either JSON document is invalid
/// or the D2 adapter or layout engine rejects the graph.
#[wasm_bindgen]
pub fn layout_d2_json(input_json: &str, options_json: &str) -> Result<String, JsValue> {
    layout_d2_json_impl(input_json, options_json).map_err(js_error)
}

/// Lays out a serialized D2 graph while observing a shared cancellation token.
#[wasm_bindgen]
pub fn layout_d2_json_with_cancellation(
    input_json: &str,
    options_json: &str,
    token: &WasmCancellationToken,
) -> Result<String, JsValue> {
    layout_d2_json_with_cancellation_impl(input_json, options_json, &token.inner).map_err(js_error)
}

/// Routes the requested edges in a serialized D2 graph using the same
/// `g`/`gEdges` envelope used by the serialized graph adapter.
#[wasm_bindgen]
pub fn route_edges_d2_json(input_json: &str, options_json: &str) -> Result<String, JsValue> {
    route_edges_d2_json_impl(input_json, options_json).map_err(js_error)
}

/// Routes a serialized D2 graph while observing a shared cancellation token.
#[wasm_bindgen]
pub fn route_edges_d2_json_with_cancellation(
    input_json: &str,
    options_json: &str,
    token: &WasmCancellationToken,
) -> Result<String, JsValue> {
    route_edges_d2_json_with_cancellation_impl(input_json, options_json, &token.inner)
        .map_err(js_error)
}

mod exported_annotations;
mod public_compile_request;
mod public_render_options;
mod source_compile_error;
mod source_graph_metadata;
mod target_render;
use source_compile_error::SourceCompileError;
use target_render::source_ratios as source_target_ratios;

/// Compiles D2 source into the ordered intermediate-representation summary
/// used by the native compiler boundary.
///
/// The result is JSON with the same shape as `d2-rs compile`. Imports are
/// accepted from the optional in-memory `files` map; a browser binding never
/// reaches into the native filesystem.
#[wasm_bindgen]
pub fn compile_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    compile_d2_source_impl(source, options_json).map_err(js_error)
}

/// Compiles and lays out source while retaining the measured graph and
/// first-party style metadata needed by the high-level D2 target facade.
///
/// This is an additive binding: `layout_d2_source` keeps returning the small
/// layout result used by existing callers, while this function joins each
/// stable node/edge index with its source identity, shape, label, and style.
/// It keeps target projection in the Rust source boundary instead of asking a
/// JavaScript caller to reconstruct compiler semantics from the IR summary.
#[wasm_bindgen]
pub fn compile_d2_target_json(source: &str, options_json: &str) -> Result<String, JsValue> {
    compile_d2_target_json_impl(source, options_json).map_err(js_error)
}

/// Public D2.compile transport: compiler diagnostics are an ordered JSON array
/// in Error.message, as in d2wasm.Compile. Native target helpers retain plain text.
#[wasm_bindgen]
pub fn compile_d2_public_target_json(source: &str, options_json: &str) -> Result<String, JsValue> {
    compile_d2_target_json_with_policy(source, options_json, true)
        .map_err(|error| js_error(error.public_message()))
}

/// Compile a D2.js request without sending its virtual files back through JS.
#[wasm_bindgen]
pub fn compile_d2_public_request_json(request_json: &str) -> Result<String, JsValue> {
    compile_d2_public_request_json_impl(request_json)
        .map_err(|error| js_error(error.public_message()))
}

/// d2wasm.Validate: source diagnostics are report data; request failures throw.
#[wasm_bindgen]
pub fn validate_d2_public_request_json(request_json: &str) -> Result<String, JsValue> {
    validate_d2_public_request_json_impl(request_json).map_err(js_error)
}

/// Decode the original CompileRequest JSON before source/option processing.
#[wasm_bindgen]
pub fn prepare_d2_public_compile_request_json(request_json: &str) -> Result<String, JsValue> {
    public_compile_request::prepare(request_json).map_err(js_error)
}

/// Decode the source-to-SVG request before compiling any boards.
#[wasm_bindgen]
pub fn prepare_d2_public_svg_request_json(request_json: &str) -> Result<String, JsValue> {
    public_compile_request::prepare_compile(request_json, true).map_err(js_error)
}

/// Render a prepared public source request without exporting graph or AST records.
/// An absent result requests the JS target path for authored padding outside
/// the range that can round-trip exactly through a JavaScript number.
#[wasm_bindgen]
pub fn render_d2_public_source_svg(
    source: &str,
    options_json: &str,
) -> Result<Option<String>, JsValue> {
    render_d2_public_source_svg_impl(source, options_json)
        .map_err(|error| js_error(error.public_message()))
}

/// Render a D2.js request directly from its virtual files.
#[wasm_bindgen]
pub fn render_d2_public_request_svg(request_json: &str) -> Result<Option<String>, JsValue> {
    render_d2_public_request_svg_impl(request_json)
        .map_err(|error| js_error(error.public_message()))
}

/// Parses D2 source and returns the serialized AST map.
///
/// `options_json` accepts `{"utf16_positions":true}` (or the `utf16` alias).
/// The parser retains D2's UTF-16 source-position mode while all parsing is
/// performed in memory, so this function is safe to call from a browser.
#[wasm_bindgen]
pub fn parse_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    parse_d2_source_impl(source, options_json).map_err(js_error)
}

/// Formats valid D2 source using the native formatter and returns UTF-8 text.
///
/// Formatting is intentionally a parse-then-format operation, matching the
/// native command boundary. Parse diagnostics are returned as a JavaScript
/// exception instead of being mixed into the formatted output.
#[wasm_bindgen]
pub fn format_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    format_d2_source_impl(source, options_json).map_err(js_error)
}

/// Parses, compiles, and lays out D2 source entirely in Rust/WASM.
///
/// `options_json` accepts the [`D2Options`] fields, including ordered `seeds`,
/// an optional `engine` (`tala`, `dagre`, or `elk`), plus the
/// `target` board path (for example `layers.architecture`), plus the
/// `utf16_positions` source option. `render_d2_source` additionally accepts
/// `pad`, `scale`, `theme` ID, `center`, and `sketch` options. Imports are
/// accepted when the caller supplies `files` and an optional virtual `path`;
/// browser bindings never read the host filesystem.
#[wasm_bindgen]
pub fn layout_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    layout_d2_source_impl(source, options_json).map_err(js_error)
}

/// Parses, compiles, and lays out source while observing a shared
/// cancellation token.
#[wasm_bindgen]
pub fn layout_d2_source_with_cancellation(
    source: &str,
    options_json: &str,
    token: &WasmCancellationToken,
) -> Result<String, JsValue> {
    layout_d2_source_with_cancellation_impl(source, options_json, &token.inner).map_err(js_error)
}

/// Renders D2 source to a semantic SVG document entirely in Rust/WASM.
///
/// This uses the same native source graph and SVG target as the `d2-rs`
/// executable. Asset loading and the full browser worker API are separate
/// layers; this call is synchronous and has no filesystem dependency.
#[wasm_bindgen]
pub fn render_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    render_d2_source_impl(source, options_json).map_err(js_error)
}

/// Render a serialized D2 target without source compilation or layout.
/// Options use D2.js render-option names; compile options are not inherited.
/// SVG uses the shared d2svg port; ASCII retains its native target artist.
#[wasm_bindgen]
pub fn render_d2_target_json(diagram_json: &str, options_json: &str) -> Result<String, JsValue> {
    render_d2_target_json_native(diagram_json, options_json).map_err(js_error)
}

/// The target-render boundary with native Rust errors, for hosts without a
/// JavaScript runtime. Uses the same request decoder and renderer as WASM.
pub fn render_d2_target_json_native(
    diagram_json: &str,
    options_json: &str,
) -> Result<String, String> {
    target_render::render(diagram_json, options_json)
}

/// Render an already-decoded request's diagram and options with the original
/// WASM data/error envelope. Successful SVG bytes use standard base64; errors
/// retain d2wasm.Render's message and status code. No JavaScript host is needed.
#[wasm_bindgen]
pub fn render_d2_target_response_json(diagram_json: &str, options_json: &str) -> String {
    target_render::response(diagram_json, options_json)
}

/// Parses a Markdown label and returns its deterministic HTML fragment.
///
/// The function has no filesystem or browser dependency and is useful to
/// callers that need D2's styled Markdown target independently of layout.
#[wasm_bindgen]
pub fn render_markdown_html(source: &str) -> String {
    render_d2_markdown_html(source.as_bytes())
}

/// Returns JSON completion items for a D2 source position.
///
/// `options_json` accepts `{"line":0,"column":12}` and an optional
/// `utf16_positions` (or `utf16`) flag. The helper is intentionally tolerant
/// of malformed source, as editor clients request completions while typing.
#[wasm_bindgen]
pub fn complete_d2_source(source: &str, options_json: &str) -> Result<String, JsValue> {
    complete_d2_source_impl(source, options_json).map_err(js_error)
}

/// Returns the board path containing a D2 source position as a JSON array.
///
/// `options_json` accepts `{"line":0,"column":0}` and the optional
/// `utf16_positions` (or `utf16`) flag. A malformed document returns the
/// parser diagnostic and partial board path in the exception text.
#[wasm_bindgen]
pub fn board_at_position_json(source: &str, options_json: &str) -> Result<String, JsValue> {
    board_at_position_json_impl(source, options_json).map_err(js_error)
}

/// Returns source and import ranges for a resolved field key as JSON.
#[wasm_bindgen]
pub fn reference_ranges_json(source: &str, key: &str) -> Result<String, JsValue> {
    reference_ranges_json_impl(source, key).map_err(js_error)
}

/// Returns source and import ranges from a virtual filesystem.
///
/// `request_json` has the shape `{"path":"index.d2","files":{"index.d2":"..."},
/// "board_path":["layer"],"key":"node"}`. This keeps browser callers
/// independent of native filesystem APIs while matching D2's board-aware
/// reference helper.
#[wasm_bindgen]
pub fn reference_ranges_files_json(request_json: &str) -> Result<String, JsValue> {
    reference_ranges_files_json_impl(request_json).map_err(js_error)
}

/// Applies non-overlapping source edits against one immutable document
/// snapshot and returns `{"source":"..."}`.
///
/// `request_json` has the shape
/// `{"source":"...","edits":[{"start":{"line":0,"column":0},
/// "end":{"line":0,"column":1},"replacement":"..."}],
/// "encoding":"utf8"}`. `encoding` may be `utf8` (the native D2
/// convention) or `utf16` (the browser/LSP convention). The ranges are
/// interpreted against the original source and are applied from the end of
/// the document toward the beginning.
#[wasm_bindgen]
pub fn apply_source_edits_json(request_json: &str) -> Result<String, JsValue> {
    apply_source_edits_json_impl(request_json).map_err(js_error)
}

/// Creates one direct field in the root map and returns the formatted source.
///
/// `request_json` has the shape `{"source":"...","key":"node"}`. The
/// operation is intentionally limited to root fields; nested boards, imports,
/// edges, and compiler-aware graph edits remain separate translation work.
#[wasm_bindgen]
pub fn create_root_field_json(request_json: &str) -> Result<String, JsValue> {
    create_root_field_json_impl(request_json).map_err(js_error)
}

/// Sets or creates one direct root field. The value is D2 syntax in the
/// request's optional `value` field.
#[wasm_bindgen]
pub fn set_root_field_json(request_json: &str) -> Result<String, JsValue> {
    set_root_field_json_impl(request_json).map_err(js_error)
}

/// Deletes one direct root field. Missing fields are a deterministic no-op.
#[wasm_bindgen]
pub fn delete_root_field_json(request_json: &str) -> Result<String, JsValue> {
    delete_root_field_json_impl(request_json).map_err(js_error)
}

/// Renames one direct root field, applying the editor's numeric suffix rule.
#[wasm_bindgen]
pub fn rename_root_field_json(request_json: &str) -> Result<String, JsValue> {
    rename_root_field_json_impl(request_json).map_err(js_error)
}

/// Reconnects one written single-edge key. The request accepts optional
/// `new_src`/`newSrc` and `new_dst`/`newDst` endpoint strings.
#[wasm_bindgen]
pub fn reconnect_edge_json(request_json: &str) -> Result<String, JsValue> {
    reconnect_edge_json_impl(request_json).map_err(js_error)
}

/// Moves an object through native compiler references, or changes an indexed
/// edge's arrows following D2's Move contract. Optional path, virtual files
/// and board names provide the compilation context; the result is recompiled.
#[wasm_bindgen]
pub fn move_object_json(request_json: &str) -> Result<String, JsValue> {
    move_object_json_impl(request_json).map_err(js_error)
}

/// Encodes a D2 script using the URL-safe compressed representation used by
/// D2's raw WASM API, wrapped in its `{data: {result: ...}}` response.
#[wasm_bindgen]
pub fn encode(script: Option<String>) -> String {
    let Some(script) = script else {
        return legacy_error("missing script argument", 400);
    };
    legacy_ok(serde_json::json!({"result": d2_rs_lib::urlenc::encode(&script)}))
}

/// Decodes a URL-safe compressed D2 script from the original raw WASM shape.
#[wasm_bindgen]
pub fn decode(encoded: Option<String>) -> String {
    let Some(encoded) = encoded else {
        return legacy_error("missing script argument", 400);
    };
    match decode_impl(&encoded) {
        Ok(decoded) => decoded,
        Err(error) => legacy_error(error, 500),
    }
}

/// Returns the pinned D2 compatibility version represented by this package.
/// d2js `version()` returns lib/version.Version; the pinned release is `v0.10.1`.
#[wasm_bindgen]
pub fn version() -> String {
    "v0.10.1".to_owned()
}

/// Returns the JavaScript binding build marker. Release automation can replace
/// this value when publishing a generated package, matching D2's `HEAD`
/// default for local builds.
#[wasm_bindgen]
pub fn js_version() -> String {
    "HEAD".to_owned()
}

/// Compatibility export for the raw v0.9.0 JavaScript API.  The old Go
/// binding returned a JSON envelope even for scalar helpers; keeping that
/// envelope here lets existing callers migrate to the Rust implementation
/// without changing their worker protocol.
#[wasm_bindgen(js_name = getParentID)]
pub fn get_parent_id(id: Option<String>) -> String {
    let Some(id) = id else {
        return legacy_error("missing id argument", 400);
    };
    match parse_map_key(id.as_bytes()) {
        Ok(map_key)
            if map_key
                .edges
                .as_ref()
                .is_some_and(|edges| !edges.is_empty()) =>
        {
            legacy_ok("")
        }
        Ok(map_key) => {
            let Some(path) = map_key.key.and_then(|path| path.read().string_ida()) else {
                return legacy_ok("");
            };
            let parent = if path.len() <= 1 {
                "root".to_owned()
            } else {
                path[..path.len() - 1].join(".")
            };
            legacy_ok(parent)
        }
        Err(error) => legacy_error(error.to_string(), 400),
    }
}

/// Compatibility export for `d2.getCompletions(text, line, column)`.
#[wasm_bindgen(js_name = getCompletions)]
pub fn get_completions(source: Option<String>, line: Option<u32>, column: Option<u32>) -> String {
    let (Some(source), Some(line), Some(column)) = (source, line, column) else {
        return legacy_error("missing required arguments", 400);
    };
    let items = completion_items(
        &source,
        line as usize,
        column as usize,
        PositionEncoding::Utf16,
    )
    .into_iter()
    .map(|item| {
        // d2wasm.GetCompletions converts each item to a map[string]any;
        // encoding/json writes map keys sorted.
        serde_json::json!({
            "detail": item.detail,
            "insertText": item.insert_text,
            "kind": item.kind as u8,
            "label": item.label,
        })
    })
    .collect::<Vec<_>>();
    legacy_ok(serde_json::json!({"items": items}))
}

/// Compatibility export for `d2.getBoardAtPosition(text, line, column)`.
#[wasm_bindgen(js_name = getBoardAtPosition)]
pub fn get_board_at_position(
    source: Option<String>,
    line: Option<f64>,
    column: Option<f64>,
) -> String {
    let (Some(source), Some(line), Some(column)) = (source, line, column) else {
        return legacy_error("missing required arguments", 400);
    };
    // d2wasm/functions.go:578-596 reads js.Value.Int() (a truncated, signed
    // float) and d2lsp.GetBoardAtPosition parses without UTF16Pos, so columns
    // count UTF-8 bytes.
    let result =
        board_at_signed_position(&source, line as i64, column as i64, PositionEncoding::Utf8);
    match result {
        Ok(path) => legacy_ok(serde_json::json!({"boardPath": path, "err": ""})),
        Err(error) => legacy_ok(serde_json::json!({
            "boardPath": error.path,
            "err": error.message,
        })),
    }
}

/// Compatibility export for the raw v0.9.0 reference-range helper.
#[wasm_bindgen(js_name = getRefRanges)]
pub fn get_ref_ranges(
    files_json: Option<String>,
    path: Option<String>,
    key: Option<String>,
    board_path_json: Option<String>,
) -> String {
    let (Some(files_json), Some(path), Some(key), Some(board_path_json)) =
        (files_json, path, key, board_path_json)
    else {
        return legacy_error("missing required arguments", 400);
    };
    // encoding/json accepts null maps/slices and null string elements as
    // their Go zero values (d2wasm.GetRefRanges).
    let files = match serde_json::from_str::<Option<HashMap<String, Option<String>>>>(&files_json) {
        Ok(files) => files
            .unwrap_or_default()
            .into_iter()
            .map(|(path, source)| (path, source.unwrap_or_default()))
            .collect(),
        Err(_) => return legacy_error("invalid fs argument", 400),
    };
    let board_path = match serde_json::from_str::<Option<Vec<Option<String>>>>(&board_path_json) {
        Ok(path) => path
            .unwrap_or_default()
            .into_iter()
            .map(Option::unwrap_or_default)
            .collect::<Vec<_>>(),
        Err(_) => return legacy_error("invalid boardPath argument", 400),
    };
    match reference_ranges_with_files(&path, &files, &board_path, &key) {
        Ok(ranges) => legacy_ok(serde_json::json!({
            "ranges": ranges.references,
            "importRanges": ranges.imports,
        })),
        Err(error) => legacy_error(error.upstream_message(), 500),
    }
}

/// Compatibility export for the deprecated `d2.getObjOrder` helper.
///
/// The source graph's insertion order is the same breadth-first hierarchy
/// order consumed by the Rust layout boundary.  This is deliberately a
/// diagnostic compatibility helper; it does not expose the external plugin
/// protocol.
#[wasm_bindgen(js_name = getObjOrder)]
pub fn get_obj_order(source: Option<String>) -> String {
    warn_deprecated_once(&GET_OBJ_ORDER_DEPRECATION_WARNED, GET_OBJ_ORDER_DEPRECATION);
    let Some(source) = source else {
        return legacy_error("missing dsl argument", 400);
    };
    let parsed = parse_source_map(&source, "", true);
    let map = match parsed {
        Ok(map) => map,
        Err(error) => return legacy_error(error, 400),
    };
    let (compiler, root) = match compiler::compile_ir_with_options(
        Shared::new(map),
        compiler::CompileOptions {
            import_opener: None,
            utf16_positions: true,
        },
    ) {
        Ok(value) => value,
        Err(error) => {
            let code = if matches!(error, compiler::CompileError::NilBoardBase) {
                500
            } else {
                400
            };
            return legacy_error(error.to_string(), code);
        }
    };
    let graph = match compiler::lower_graph(&compiler, root) {
        Ok(graph) => graph,
        // Graph lowering is part of d2compiler.Compile, whose errors are 400
        // in d2wasm.GetObjOrder, before d2oracle.GetObjOrder is called.
        Err(error) => return legacy_error(error.to_string(), 400),
    };
    let mut queue = graph
        .nodes()
        .filter_map(|(id, node)| node.parent.is_none().then_some(id))
        .collect::<VecDeque<_>>();
    let mut order = Vec::with_capacity(graph.nodes().len());
    while let Some(id) = queue.pop_front() {
        let Some(node) = graph.node(id) else {
            continue;
        };
        order.push(node.external_id.clone());
        for (child_id, child) in graph.nodes() {
            if child.parent == Some(id) {
                queue.push_back(child_id);
            }
        }
    }
    // d2oracle.GetObjOrder keeps its nil slice until the first append.
    legacy_ok(serde_json::json!({"order": (!order.is_empty()).then_some(order)}))
}

/// Compatibility export for the deprecated raw `d2.getELKGraph` helper.
///
/// This keeps the v0.9.0 pre-layout graph shape available to callers that use
/// the old editor bridge. It is built from the same measured Rust graph as
/// the in-process layout path; the external plugin protocol is not involved.
#[wasm_bindgen(js_name = getELKGraph)]
pub fn get_elk_graph(request_json: Option<String>) -> String {
    warn_deprecated_once(&GET_ELK_GRAPH_DEPRECATION_WARNED, GET_ELK_GRAPH_DEPRECATION);
    let Some(request_json) = request_json else {
        return legacy_error("missing JSON argument", 400);
    };
    let (files, input_path) = match public_compile_request::elk_input(&request_json) {
        Ok(input) => input,
        Err(error) => return legacy_error(error, 400),
    };
    let files: HashMap<_, _> = files.into_iter().collect();
    let source = &files[&input_path];
    let path = source_path(Some(&input_path), true);
    let map = match parse_source_map(source, &path, true) {
        Ok(map) => map,
        Err(error) => return legacy_error(error, 400),
    };
    let (compiler, root) = match compiler::compile_ir_with_options(
        Shared::new(map),
        compiler::CompileOptions {
            import_opener: source_import_opener(&files),
            utf16_positions: true,
        },
    ) {
        Ok(value) => value,
        Err(error) => {
            let code = if matches!(error, compiler::CompileError::NilBoardBase) {
                500
            } else {
                400
            };
            return legacy_error(error.to_string(), code);
        }
    };
    let measurer = match WasmFontGraphMeasurer::bundled() {
        Ok(measurer) => measurer,
        Err(error) => return legacy_error(error, 500),
    };
    let (mut graph, labels, styles) =
        match compiler::lower_graph_with_measurer_and_labels(&compiler, root, &measurer) {
            Ok(value) => value,
            Err(error) => {
                // GetELKGraph reports compiler validation as 400; failures
                // from the later SetDimensions measurement remain 500.
                let code = if matches!(error, compiler::GraphCompileError::InvalidAttributes(_)) {
                    400
                } else {
                    500
                };
                return legacy_error(error.to_string(), code);
            }
        };
    match legacy_elk_graph(&mut graph, &labels, &styles) {
        Ok(elk) => legacy_ok(elk),
        Err(error) => legacy_error(format!("failed to ELK layout: {error}"), 400),
    }
}

fn legacy_elk_graph(
    graph: &mut Graph,
    labels: &BTreeMap<d2_rs_core::NodeId, String>,
    styles: &BTreeMap<d2_rs_core::NodeId, d2_rs_language::compiler::SourceNodeStyle>,
) -> Result<ElkGraph, String> {
    // d2elklayout.ConvertGraph (wasm.go) repeats Layout's node preparation:
    // positionLabelsIcons, degree sizing, the icon label row, SpacingOpt
    // margins and adjustPadding. The shared codec also resolves graph data.
    // The raw bridge forwards algorithm names to its caller for resolution.
    let algorithm = graph
        .d2_config_data
        .remove("elk-algorithm")
        .map(|value| match value {
            serde_json::Value::String(value) => Ok(value),
            value @ (serde_json::Value::Bool(_) | serde_json::Value::Number(_)) => {
                Ok(value.to_string())
            }
            _ => Err("elk-algorithm expects a scalar value"),
        })
        .transpose()?;
    let prepared = d2_rs_elk::try_graph_to_elk_graph(graph, d2_rs_elk::ElkOptions::default())
        .map_err(|error| legacy_elk_option_error(graph, error))?;
    let mut layout_options = prepared.layout_options;
    let root_options = layout_options.as_object_mut().expect("ELK root options");
    root_options.remove("elkgo.routeSelfLoops");
    root_options.remove("elkgo.routeCrossContainerEdges");
    if let Some(mut algorithm) = algorithm.map(|name| d2_rs_core::ir::go_lowercase_text(&name)) {
        let suffix = algorithm.rfind('.').map_or(0, |index| index + 1);
        match &algorithm[suffix..] {
            "sporeoverlap" => algorithm.replace_range(suffix.., "sporeOverlap"),
            "sporecompaction" => algorithm.replace_range(suffix.., "sporeCompaction"),
            _ => {}
        }
        if algorithm.is_empty() {
            root_options.remove("elk.algorithm");
        } else {
            if &algorithm[suffix..] != "layered"
                && !graph.d2_config_data.contains_key("elk-edgeNode")
            {
                root_options.remove("elk.spacing.edgeNode");
            }
            root_options.insert("elk.algorithm".to_owned(), algorithm.into());
        }
    }
    omit_zero_elk_spacing(root_options);
    let mut prepared = legacy_elk_prepared_nodes(prepared.children);
    let children: Vec<ElkNode> = graph
        .nodes()
        .filter(|(_, node)| node.parent.is_none())
        .map(|(id, _)| legacy_elk_node(graph, labels, styles, &mut prepared, id))
        .collect();
    let edges = graph
        .edges()
        .filter_map(|(id, edge)| {
            // ConvertGraph names each edge with Edge.AbsID: the common scope,
            // the authored arrow and the equivalent-edge index
            // (d2elklayout/wasm.go:231).
            let edge_id = d2_rs_core::edge_abs_id(graph, id)?;
            let labels = graph
                .edge_label(id)
                .filter(|label| !label.text.is_empty())
                .map(|label| {
                    vec![ElkLabel {
                        id: None,
                        text: label.text.clone(),
                        x: 0.0,
                        y: 0.0,
                        width: label.size.width,
                        height: label.size.height,
                        // elkOpts serializes Direction and SelfLoopSpacing
                        // without omitempty, in struct field order.
                        layout_options: Some(serde_json::json!({
                            "elk.direction": "",
                            "elk.edgeLabels.inline": true,
                            "elk.spacing.nodeSelfLoop": 0,
                        })),
                    }]
                })
                .unwrap_or_default();
            let columns = graph.edge_table_columns(id);
            let source_node = graph.node(edge.source)?;
            let target_node = graph.node(edge.target)?;
            let source = legacy_elk_edge_endpoint(
                styles,
                edge.source,
                source_node,
                columns.source,
                id.0 as usize,
                true,
            );
            let target = legacy_elk_edge_endpoint(
                styles,
                edge.target,
                target_node,
                columns.target,
                id.0 as usize,
                false,
            );
            Some(ElkEdge {
                junction_points: Vec::new(),
                id: edge_id,
                sources: vec![source],
                targets: vec![target],
                sections: Vec::new(),
                container: String::new(),
                labels,
                layout_options: None,
            })
        })
        .collect();
    let mut result = ElkGraph {
        children_present: false,
        edges_present: false,
        x: None,
        y: None,
        width: None,
        height: None,
        id: String::new(),
        layout_options,
        children,
        edges,
    };
    // `legacy_elk_node` owns the recursive node tree, so dynamic ports need a
    // second pass over the edges to be appended to their corresponding node.
    for (edge_id, edge) in graph.edges() {
        let columns = graph.edge_table_columns(edge_id);
        if columns.source.is_none()
            && graph
                .node(edge.source)
                .is_some_and(|node| node.shape == d2_rs_core::ShapeKind::SqlTable)
        {
            let port = legacy_elk_dynamic_port(graph, edge.source, edge_id.0 as usize, true);
            legacy_elk_append_port(&mut result.children, graph, edge.source, port);
        }
        if columns.target.is_none()
            && graph
                .node(edge.target)
                .is_some_and(|node| node.shape == d2_rs_core::ShapeKind::SqlTable)
        {
            let port = legacy_elk_dynamic_port(graph, edge.target, edge_id.0 as usize, false);
            legacy_elk_append_port(&mut result.children, graph, edge.target, port);
        }
    }
    legacy_elk_distribute_dynamic_ports(&mut result.children);
    Ok(result)
}

fn legacy_elk_option_error(graph: &Graph, error: d2_rs_core::LayoutError) -> String {
    let error = error.to_string();
    if let Some(name) = error.strip_suffix(": expects a scalar value") {
        return format!("{name} expects a scalar value");
    }
    let Some((name, reason)) = error.split_once(": ") else {
        return error;
    };
    let Some(value) = graph.d2_config_data.get(name) else {
        return error;
    };
    let raw = value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned);
    let quote = d2_rs_core::quote_go_bytes(raw.as_bytes());
    let reason = match reason {
        _ if name == "elk-padding" => legacy_elk_padding_error(&raw, reason),
        "invalid syntax" | "value out of range" => {
            format!("strconv.ParseFloat: parsing {quote}: {reason}")
        }
        "expected a boolean" => format!(
            "strconv.ParseBool: parsing {}: invalid syntax",
            d2_rs_core::quote_go_bytes(d2_rs_core::ir::go_lowercase_text(&raw).as_bytes())
        ),
        _ => reason.to_owned(),
    };
    format!("{name}={quote}: {reason}")
}

fn legacy_elk_padding_error(raw: &str, reason: &str) -> String {
    // Go's diagnostic includes the untrimmed spelling of the first failing
    // field. The shared parser reports the reason without that spelling.
    let mut options = d2_rs_elk::ElkOptions::default();
    let Some(field) = raw
        .trim_matches(|c| "()[]{}\"' \t\r\n".contains(c))
        .split([',', ';'])
        .find(|field| options.set_option("elk-padding", field).is_err())
    else {
        return reason.to_owned();
    };
    if reason.starts_with("unknown side ")
        && let Some((side, _)) = field.split_once('=')
    {
        return format!(
            "unknown elk-padding side {}",
            d2_rs_core::quote_go_bytes(side.as_bytes())
        );
    }
    format!(
        "invalid elk-padding field {}: expected side=nonnegative-number",
        d2_rs_core::quote_go_bytes(field.as_bytes())
    )
}

fn omit_zero_elk_spacing(options: &mut serde_json::Map<String, serde_json::Value>) {
    for name in [
        "spacing.nodeNodeBetweenLayers",
        "spacing.edgeNodeBetweenLayers",
    ] {
        if options.get(name).and_then(serde_json::Value::as_f64) == Some(0.0) {
            options.remove(name);
        }
    }
}

fn legacy_elk_has_label(node: &d2_rs_core::Node) -> bool {
    !matches!(
        node.shape,
        d2_rs_core::ShapeKind::Text
            | d2_rs_core::ShapeKind::Class
            | d2_rs_core::ShapeKind::SqlTable
            | d2_rs_core::ShapeKind::Code
    ) && node
        .label_size
        .is_some_and(|size| size.width > 0.0 || size.height > 0.0)
}

/// Shared dimensions and wire options for the legacy bridge's node records.
struct LegacyElkPrepared {
    size: d2_rs_core::Size,
    options: serde_json::Map<String, serde_json::Value>,
}

fn legacy_elk_prepared_nodes(nodes: Vec<ElkNode>) -> HashMap<String, LegacyElkPrepared> {
    fn collect(nodes: Vec<ElkNode>, output: &mut HashMap<String, LegacyElkPrepared>) {
        for node in nodes {
            let mut options = match node.layout_options {
                Some(serde_json::Value::Object(options)) => options,
                _ => serde_json::Map::new(),
            };
            options.retain(|key, _| !key.starts_with("d2-rs."));
            omit_zero_elk_spacing(&mut options);
            output.insert(
                node.id,
                LegacyElkPrepared {
                    size: d2_rs_core::Size {
                        width: node.width,
                        height: node.height,
                    },
                    options,
                },
            );
            collect(node.children, output);
        }
    }
    let mut output = HashMap::new();
    collect(nodes, &mut output);
    output
}

fn legacy_elk_node(
    graph: &Graph,
    labels: &BTreeMap<d2_rs_core::NodeId, String>,
    styles: &BTreeMap<d2_rs_core::NodeId, d2_rs_language::compiler::SourceNodeStyle>,
    prepared: &mut HashMap<String, LegacyElkPrepared>,
    id: d2_rs_core::NodeId,
) -> ElkNode {
    let node = graph.node(id).expect("ELK node ID exists");
    let prepared_node = prepared
        .remove(&node.external_id)
        .expect("prepared ELK node");
    let effective_size = prepared_node.size;
    let label_records = labels
        .get(&id)
        .filter(|_| legacy_elk_has_label(node))
        .filter(|label| !label.is_empty())
        .map(|text| {
            let size = node.label_size.unwrap_or(node.size);
            vec![ElkLabel {
                id: None,
                text: text.clone(),
                x: 0.0,
                y: 0.0,
                width: size.width,
                height: size.height,
                layout_options: None,
            }]
        })
        .unwrap_or_default();
    let children: Vec<ElkNode> = graph
        .nodes()
        .filter(|(_, child)| child.parent == Some(id))
        .map(|(child_id, _)| legacy_elk_node(graph, labels, styles, prepared, child_id))
        .collect();
    let table_columns = styles
        .get(&id)
        .map(|style| style.table_columns.as_slice())
        .unwrap_or(&[]);
    let table_column_count = graph.table_column_count(id).unwrap_or(0);
    let table_column_count = table_columns.len().max(table_column_count);
    let ports = if node.shape == d2_rs_core::ShapeKind::SqlTable {
        let col_height = effective_size.height / (table_column_count as f64 + 1.0);
        let (source_side, target_side) = match graph.direction {
            d2_rs_core::Direction::Left => ("WEST", "EAST"),
            _ => ("EAST", "WEST"),
        };
        let mut ports = Vec::with_capacity(table_column_count * 2);
        for index in 0..table_column_count {
            let column = table_columns.get(index).map(String::as_str).unwrap_or("");
            let y = (index as f64 + 1.0) * col_height + col_height / 2.0;
            ports.push(legacy_elk_column_port(
                &format!("{}.{}.src", node.external_id, column),
                y,
                source_side,
            ));
            ports.push(legacy_elk_column_port(
                &format!("{}.{}.dst", node.external_id, column),
                y,
                target_side,
            ));
        }
        ports
    } else {
        Vec::new()
    };
    let layout_options = Some(if children.is_empty() {
        let mut options = serde_json::json!({
            "elk.direction": "",
            "elk.layered.edgeRouting.selfLoopDistribution": "EQUALLY",
            "elk.spacing.nodeSelfLoop": 0,
        });
        if node.shape == d2_rs_core::ShapeKind::SqlTable {
            options["elk.portConstraints"] = serde_json::json!("FIXED_POS");
        }
        if !node.elk_layer_constraint.is_empty() {
            options["elk.layered.layering.layerConstraint"] =
                node.elk_layer_constraint.to_uppercase().into();
        }
        options
    } else {
        serde_json::Value::Object(prepared_node.options)
    });
    ElkNode {
        edges: Vec::new(),
        id: node.external_id.clone(),
        x: 0.0,
        y: 0.0,
        width: effective_size.width,
        height: effective_size.height,
        children,
        ports,
        labels: label_records,
        layout_options,
    }
}

fn legacy_elk_column_port(id: &str, y: f64, side: &str) -> ElkPort {
    ElkPort {
        id: id.to_owned(),
        x: 0.0,
        y,
        width: 0.0,
        height: 0.0,
        layout_options: serde_json::json!({
            "elk.direction": "",
            "elk.port.side": side,
            "elk.spacing.nodeSelfLoop": 0,
        }),
    }
}

fn legacy_elk_edge_endpoint(
    styles: &BTreeMap<d2_rs_core::NodeId, d2_rs_language::compiler::SourceNodeStyle>,
    node_id: d2_rs_core::NodeId,
    node: &d2_rs_core::Node,
    column: Option<usize>,
    edge_index: usize,
    source: bool,
) -> String {
    if node.shape != d2_rs_core::ShapeKind::SqlTable {
        return node.external_id.clone();
    }
    if let Some(column) = column {
        let column_name = styles
            .get(&node_id)
            .and_then(|style| style.table_columns.get(column))
            .map(String::as_str)
            .unwrap_or("");
        return format!(
            "{}.{}.{}",
            node.external_id,
            column_name,
            if source { "src" } else { "dst" }
        );
    }
    format!(
        "{}.__root__.{}.{}",
        node.external_id,
        if source { "src" } else { "dst" },
        edge_index
    )
}

fn legacy_elk_dynamic_port(
    graph: &Graph,
    node_id: d2_rs_core::NodeId,
    edge_index: usize,
    source: bool,
) -> ElkPort {
    let node = graph.node(node_id).expect("ELK node ID exists");
    let side = if source {
        match graph.direction {
            d2_rs_core::Direction::Up => "NORTH",
            _ => "SOUTH",
        }
    } else {
        match graph.direction {
            d2_rs_core::Direction::Up => "SOUTH",
            _ => "NORTH",
        }
    };
    ElkPort {
        id: format!(
            "{}.__root__.{}.{}",
            node.external_id,
            if source { "src" } else { "dst" },
            edge_index
        ),
        x: 0.0,
        y: 0.0,
        width: 0.0,
        height: 0.0,
        layout_options: serde_json::json!({
            "elk.direction": "",
            "elk.port.side": side,
            "elk.spacing.nodeSelfLoop": 0,
        }),
    }
}

fn legacy_elk_append_port(
    nodes: &mut [ElkNode],
    graph: &Graph,
    node_id: d2_rs_core::NodeId,
    port: ElkPort,
) {
    let Some(node) = graph.node(node_id) else {
        return;
    };
    fn append_recursive(nodes: &mut [ElkNode], external_id: &str, port: &mut Option<ElkPort>) {
        for candidate in nodes {
            if candidate.id == external_id {
                if let Some(port) = port.take() {
                    candidate.ports.push(port);
                }
                return;
            }
            append_recursive(&mut candidate.children, external_id, port);
            if port.is_none() {
                return;
            }
        }
    }
    append_recursive(nodes, &node.external_id, &mut Some(port));
}

/// Match the Go converter's post-pass for table edges that attach to the
/// table as a whole. ELK spreads ports with the same side across the node's
/// width in edge order; fixed column ports keep their x coordinate at zero.
fn legacy_elk_distribute_dynamic_ports(nodes: &mut [ElkNode]) {
    for node in nodes {
        let mut side_counts = BTreeMap::<String, usize>::new();
        for port in &node.ports {
            if port.id.contains(".__root__.") {
                let side = port.layout_options["elk.port.side"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                *side_counts.entry(side).or_default() += 1;
            }
        }
        let mut side_indices = BTreeMap::<String, usize>::new();
        for port in &mut node.ports {
            if !port.id.contains(".__root__.") {
                continue;
            }
            let side = port.layout_options["elk.port.side"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
            let index = side_indices.entry(side.clone()).or_default();
            let count = side_counts.get(&side).copied().unwrap_or(0);
            port.x = node.width * (*index as f64 + 1.0) / (count as f64 + 1.0);
            *index += 1;
        }
        legacy_elk_distribute_dynamic_ports(&mut node.children);
    }
}

// d2wasm wrapWASMCall json.Marshals every response; encoding/json escapes
// HTML characters and JavaScript line separators inside strings.
fn legacy_json_escape(json: String) -> String {
    if !json.contains(['<', '>', '&', '\u{2028}', '\u{2029}']) {
        return json;
    }
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

// Go elkOpts struct field order (d2elklayout/layout.go); json.Marshal
// writes struct fields in declaration order, embedded ConfigurableOpts last.
const LEGACY_ELK_OPTION_ORDER: &[&str] = &[
    "elk.layered.nodePlacement.bk.fixedAlignment",
    "elk.layered.thoroughness",
    "elk.direction",
    "elk.hierarchyHandling",
    "elk.edgeLabels.inline",
    "elk.layered.considerModelOrder.strategy",
    "elk.layered.cycleBreaking.strategy",
    "elk.layered.edgeRouting.selfLoopDistribution",
    "elk.layered.layering.layerConstraint",
    "elk.nodeSize.constraints",
    "elk.contentAlignment",
    "elk.nodeSize.minimum",
    "elk.port.side",
    "elk.portConstraints",
    "elk.spacing.nodeNode",
    "elk.spacing.edgeNode",
    "elk.spacing.edgeEdge",
    "elk.edgeRouting",
    "elk.layered.wrapping.strategy",
    "elk.layered.crossingMinimization.forceNodeModelOrder",
    "elk.layered.feedbackEdges",
    "elk.layered.mergeEdges",
    "elk.force.model",
    "elk.force.repulsion",
    "elk.stress.desiredEdgeLength",
    "elk.mrtree.searchOrder",
    "elk.mrtree.weighting",
    "elk.radial.radius",
    "elk.radial.wedgeCriteria",
    "elk.radial.compactor",
    "elk.algorithm",
    "spacing.nodeNodeBetweenLayers",
    "elk.padding",
    "spacing.edgeNodeBetweenLayers",
    "spacing.edgeEdgeBetweenLayers",
    "elk.spacing.nodeSelfLoop",
];

// encoding/json for the response values d2wasm marshals: float64 numbers in
// Go's shortest 'f'/'e' form (50, not 50.0) and elkOpts in field order.
fn write_legacy_json(value: &serde_json::Value, layout_options: bool, out: &mut String) {
    use serde_json::Value;
    match value {
        Value::Number(number) => match number.as_f64().filter(|_| number.is_f64()) {
            Some(float) => out.push_str(&d2_rs_core::go_json_float(float)),
            None => out.push_str(&number.to_string()),
        },
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_legacy_json(item, false, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries = map.iter().collect::<Vec<_>>();
            if layout_options {
                entries.sort_by_key(|(key, _)| {
                    LEGACY_ELK_OPTION_ORDER
                        .iter()
                        .position(|known| known == key)
                        .unwrap_or(LEGACY_ELK_OPTION_ORDER.len())
                });
            }
            out.push('{');
            for (index, (key, item)) in entries.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).expect("string key"));
                out.push(':');
                write_legacy_json(item, key == "layoutOptions", out);
            }
            out.push('}');
        }
        scalar => out.push_str(&serde_json::to_string(scalar).expect("JSON scalar")),
    }
}

fn legacy_ok<T: serde::Serialize>(data: T) -> String {
    let value = serde_json::json!({"data": data});
    let mut json = String::new();
    write_legacy_json(&value, false, &mut json);
    legacy_json_escape(json)
}

fn legacy_error(message: impl Into<String>, code: u16) -> String {
    let message = message.into();
    let code = if message.starts_with("panic recovered: ") {
        500
    } else {
        code
    };
    legacy_json_escape(
        serde_json::to_string(&serde_json::json!({
            "error": {"message": message, "code": code}
        }))
        .expect("legacy WASM error response is serializable"),
    )
}

#[derive(Default, serde::Deserialize)]
struct SourceOptions {
    /// Virtual source path used for relative import resolution.
    #[serde(default)]
    path: Option<String>,
    /// Optional in-memory import files. Native filesystem access is never
    /// attempted by the WASM boundary.
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default, alias = "utf16")]
    utf16_positions: bool,
}

#[derive(Default, serde::Deserialize)]
#[cfg_attr(debug_assertions, derive(Debug, PartialEq))]
struct SourceLayoutOptions {
    /// Normalized public response options; never passed to source layout/render.
    #[serde(default)]
    public_render_options: Option<serde_json::Map<String, serde_json::Value>>,
    /// Public compile override for the root step transition duration.
    #[serde(default)]
    animate_duration: Option<i64>,
    /// Virtual source path used for relative import resolution.
    #[serde(default)]
    path: Option<String>,
    /// Optional in-memory import files. Native filesystem access is never
    /// attempted by the WASM boundary.
    #[serde(default)]
    files: HashMap<String, String>,
    #[serde(default)]
    seeds: Option<Vec<i64>>,
    #[serde(default)]
    max_concurrency: usize,
    /// Built-in engine selected for this source-layout call. D2 v0.9.0
    /// applies Dagre after source config when the caller leaves this unset.
    #[serde(default, alias = "layout")]
    engine: Option<String>,
    /// Optional alternating board wrapper/name path. `*` and an omitted value
    /// select the root board; a `.*` suffix follows D2's include-children
    /// spelling while selecting the named board itself for this single-board
    /// API.
    #[serde(default)]
    target: Option<String>,
    /// Optional output-canvas padding for source rendering.
    #[serde(default)]
    pad: Option<f64>,
    /// Optional output scale for source rendering.
    #[serde(default)]
    scale: Option<f64>,
    /// Optional salt used to isolate SVG IDs when embedding multiple copies.
    #[serde(default)]
    salt: Option<String>,
    /// Optional light theme ID from the pinned catalog for source rendering.
    #[serde(default, alias = "theme")]
    theme_id: Option<i64>,
    /// Optional dark theme ID for the prefers-color-scheme media rule.
    #[serde(default, alias = "dark_theme")]
    dark_theme_id: Option<i64>,
    /// Center the rendered SVG in its containing viewport. `None` preserves
    /// the source-config/default distinction so an explicit false wins.
    #[serde(default)]
    center: Option<bool>,
    /// Apply the deterministic seeded sketch overlay to rectangular shapes.
    #[serde(default)]
    sketch: Option<bool>,
    /// Optional light-theme color overrides keyed by D2 color code.
    #[serde(default)]
    theme_overrides: Option<BTreeMap<String, String>>,
    /// Optional dark-theme color overrides keyed by D2 color code.
    #[serde(default)]
    dark_theme_overrides: Option<BTreeMap<String, String>>,
    /// Optional icon/image bytes keyed by the source URL or path. Values are
    /// standard base64 strings so the JSON boundary remains text-only.
    #[serde(default)]
    asset_data: BTreeMap<String, String>,
    /// Render the source result as D2's text canvas instead of SVG.
    #[serde(default)]
    ascii: bool,
    /// ASCII charset mode (`extended` by default or `standard`).
    #[serde(default)]
    ascii_mode: Option<String>,
    /// Milliseconds between animated multi-board SVG frames.
    #[serde(default)]
    animate_interval: Option<u64>,
    /// The playback progress footer; on whenever an interval is set.
    #[serde(default)]
    animate_progress: Option<bool>,
    /// Add the static export appendix for links and tooltips.
    #[serde(default)]
    force_appendix: bool,
    /// Omit the XML declaration.
    #[serde(default)]
    no_xml_tag: bool,
    /// Optional standard-base64 custom font faces supplied by a JS caller.
    #[serde(default)]
    font_regular: Option<String>,
    #[serde(default)]
    font_italic: Option<String>,
    #[serde(default)]
    font_bold: Option<String>,
    #[serde(default)]
    font_semibold: Option<String>,
    #[serde(default, alias = "utf16")]
    utf16_positions: bool,
}

#[derive(Default, serde::Deserialize)]
struct CompletionOptions {
    #[serde(default)]
    line: usize,
    #[serde(default)]
    column: usize,
    #[serde(default, alias = "utf16")]
    utf16_positions: bool,
}

/// The browser bindings use the same embedded D2 faces as the native CLI.
/// Keeping this adapter in the WASM crate removes the old character-count
/// fallback, which made source layout depend on whether callers used Node or
/// the native executable.
struct WasmFontGraphMeasurer {
    regular: TrueTypeFont,
    bold: TrueTypeFont,
    italic: TrueTypeFont,
    semibold: TrueTypeFont,
    mono: TrueTypeFont,
    mono_bold: TrueTypeFont,
    mono_semibold: TrueTypeFont,
    mono_italic: TrueTypeFont,
}

impl WasmFontGraphMeasurer {
    fn bundled() -> Result<Self, String> {
        Self::bundled_with_sketch(false)
    }

    fn bundled_with_sketch(hand_drawn: bool) -> Result<Self, String> {
        Ok(Self {
            regular: if hand_drawn {
                bundled_fuzzy_bubbles_regular()
                    .map_err(|error| format!("could not parse Fuzzy Bubbles: {error}"))?
            } else {
                bundled_source_sans_pro_regular()
                    .map_err(|error| format!("could not parse Source Sans Pro: {error}"))?
            },
            bold: if hand_drawn {
                bundled_fuzzy_bubbles_bold()
                    .map_err(|error| format!("could not parse Fuzzy Bubbles Bold: {error}"))?
            } else {
                bundled_source_sans_pro_bold()
                    .map_err(|error| format!("could not parse Source Sans Pro Bold: {error}"))?
            },
            italic: if hand_drawn {
                bundled_fuzzy_bubbles_regular().map_err(|error| {
                    format!("could not parse Fuzzy Bubbles italic fallback: {error}")
                })?
            } else {
                bundled_source_sans_pro_italic()
                    .map_err(|error| format!("could not parse Source Sans Pro Italic: {error}"))?
            },
            semibold: if hand_drawn {
                bundled_fuzzy_bubbles_bold().map_err(|error| {
                    format!("could not parse Fuzzy Bubbles semibold fallback: {error}")
                })?
            } else {
                bundled_source_sans_pro_semibold()
                    .map_err(|error| format!("could not parse Source Sans Pro Semibold: {error}"))?
            },
            mono: bundled_source_code_pro_regular()
                .map_err(|error| format!("could not parse Source Code Pro: {error}"))?,
            mono_bold: bundled_source_code_pro_bold()
                .map_err(|error| format!("could not parse Source Code Pro Bold: {error}"))?,
            mono_semibold: bundled_source_code_pro_semibold()
                .map_err(|error| format!("could not parse Source Code Pro Semibold: {error}"))?,
            mono_italic: bundled_source_code_pro_italic()
                .map_err(|error| format!("could not parse Source Code Pro Italic: {error}"))?,
        })
    }

    fn from_options_with_sketch(
        options: &SourceLayoutOptions,
        hand_drawn: bool,
    ) -> Result<Self, String> {
        let has_custom = options.font_regular.is_some()
            || options.font_italic.is_some()
            || options.font_bold.is_some()
            || options.font_semibold.is_some();
        // AddFontFamily fills absent custom faces from SourceSansPro. The
        // default HandDrawn family applies only when no family was supplied.
        let mut fonts = Self::bundled_with_sketch(hand_drawn && !has_custom)?;
        let parse_custom =
            |name: &str, encoded: Option<&String>| -> Result<Option<TrueTypeFont>, String> {
                let Some(encoded) = encoded else {
                    return Ok(None);
                };
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded.as_bytes())
                    .map_err(|error| format!("invalid base64 {name} font: {error}"))?;
                TrueTypeFont::parse(&bytes)
                    .map(Some)
                    .map_err(|error| format!("could not parse {name} font: {error}"))
            };
        if let Some(font) = parse_custom("regular", options.font_regular.as_ref())? {
            fonts.regular = font;
        }
        if let Some(font) = parse_custom("italic", options.font_italic.as_ref())? {
            fonts.italic = font;
        }
        if let Some(font) = parse_custom("bold", options.font_bold.as_ref())? {
            fonts.bold = font;
        }
        if let Some(font) = parse_custom("semibold", options.font_semibold.as_ref())? {
            fonts.semibold = font;
        }
        Ok(fonts)
    }

    fn styled(&self, bold: bool, italic: bool) -> &TrueTypeFont {
        if bold {
            &self.bold
        } else if italic {
            &self.italic
        } else {
            &self.regular
        }
    }

    fn mono_styled(&self, bold: bool, italic: bool) -> &TrueTypeFont {
        if bold {
            &self.mono_bold
        } else if italic {
            &self.mono_italic
        } else {
            &self.mono
        }
    }

    fn raw(
        font: &TrueTypeFont,
        fallback: &TrueTypeFont,
        label: &str,
        font_size: u32,
    ) -> d2_rs_core::Size {
        let metrics = font.measure_with_fallback(label, f64::from(font_size), fallback);
        d2_rs_core::Size {
            width: metrics.width.ceil(),
            height: metrics.height.ceil(),
        }
    }

    fn padded(raw: d2_rs_core::Size) -> d2_rs_core::Size {
        d2_rs_core::Size {
            width: (raw.width + 45.0).max(40.0),
            height: (raw.height + 45.0).max(24.0),
        }
    }

    /// The legacy D2 ruler measures the text nodes on either side of an
    /// unfetched image independently. Measuring the projected text as one
    /// string loses the side-bearing space that remains in that box model.
    fn markdown_dimensions(
        &self,
        source: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
        mono_default: bool,
    ) -> d2_rs_core::Size {
        d2_rs_text::markdown_measure::MarkdownMeasurer {
            font: &self.regular,
            bold_font: &self.bold,
            italic_font: &self.italic,
            semibold_font: &self.semibold,
            mono_font: &self.mono,
            mono_bold_font: &self.mono_bold,
            mono_semibold_font: &self.mono_semibold,
            mono_italic_font: &self.mono_italic,
            code_font: &self.mono,
            code_bold_font: &self.mono_bold,
            code_semibold_font: &self.mono_semibold,
            code_italic_font: &self.mono_italic,
        }
        .markdown_dimensions(source, font_size, bold, italic, mono_default)
    }
}

impl compiler::GraphMeasurer for WasmFontGraphMeasurer {
    fn validate_markdown_label(&self, label: &str) -> Result<(), String> {
        d2_rs_text::markdown_measure::validate_markdown_label(label)
    }

    fn supports_shape_fitting(&self) -> bool {
        true
    }

    fn measure(&self, label: &str) -> d2_rs_core::Size {
        self.measure_at_size(label, 16)
    }

    fn measure_label(&self, label: &str) -> d2_rs_core::Size {
        self.measure_label_at_size(label, 16)
    }

    fn measure_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        self.measure_styled_at_size(label, font_size, false, false)
    }

    fn measure_styled_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        Self::padded(self.measure_styled_label_at_size(label, font_size, bold, italic))
    }

    fn measure_label_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        self.measure_styled_label_at_size(label, font_size, false, false)
    }

    fn measure_styled_label_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        Self::raw(self.styled(bold, italic), &self.mono, label, font_size)
    }

    fn measure_code_label_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        let metrics = self
            .mono
            .measure_d2_code_label(label, f64::from(font_size), &self.mono);
        d2_rs_core::Size {
            width: metrics.width.ceil(),
            height: metrics.height,
        }
    }

    fn measure_mono_label_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        Self::raw(&self.mono, &self.mono, label, font_size)
    }

    fn measure_mono_styled_label_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        Self::raw(self.mono_styled(bold, italic), &self.mono, label, font_size)
    }

    fn measure_markdown_label_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        self.markdown_dimensions(label, font_size, false, false, false)
    }
    fn measure_markdown_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        Self::padded(self.measure_markdown_label_at_size(label, font_size))
    }
    fn measure_styled_markdown_label_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        self.markdown_dimensions(label, font_size, bold, italic, false)
    }
    fn measure_styled_markdown_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        Self::padded(self.markdown_dimensions(label, font_size, bold, italic, false))
    }
    fn measure_mono_styled_markdown_label_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        self.markdown_dimensions(label, font_size, bold, italic, true)
    }
    fn measure_mono_styled_markdown_at_size(
        &self,
        label: &str,
        font_size: u32,
        bold: bool,
        italic: bool,
    ) -> d2_rs_core::Size {
        Self::padded(self.markdown_dimensions(label, font_size, bold, italic, true))
    }

    fn measure_latex_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        let Ok(metrics) = d2_rs_math::measure(label) else {
            return self.measure_at_size(label, font_size);
        };
        // Original Object.GetLabelSize uses intrinsic TeX dimensions at every font size.
        d2_rs_core::Size {
            width: (metrics.width + 45.0).ceil().max(40.0),
            height: (metrics.height + 45.0).ceil().max(24.0),
        }
    }

    fn measure_latex_label_at_size(&self, label: &str, font_size: u32) -> d2_rs_core::Size {
        let Ok(metrics) = d2_rs_math::measure(label) else {
            return self.measure_label_at_size(label, font_size);
        };
        // Original Object.GetLabelSize uses intrinsic TeX dimensions at every font size.
        d2_rs_core::Size {
            width: (metrics.width).ceil().max(1.0),
            height: (metrics.height).ceil().max(1.0),
        }
    }
}

fn layout_graph_json_impl(graph_json: &str, options_json: &str) -> Result<String, String> {
    let graph: Graph = serde_json::from_str(graph_json)
        .map_err(|error| format!(concat!("invalid Wef", "tan graph JSON: {}"), error))?;
    let options = parse_options::<LayoutOptions>(options_json, LayoutOptions::default)?;
    let result = Engine
        .layout(&graph, &options)
        .map_err(|error| format!("layout failed: {error}"))?;
    serde_json::to_string(&result)
        .map_err(|error| format!("could not encode layout result: {error}"))
}

fn layout_graph_json_with_cancellation_impl(
    graph_json: &str,
    options_json: &str,
    token: &CancellationToken,
) -> Result<String, String> {
    let graph: Graph = serde_json::from_str(graph_json)
        .map_err(|error| format!(concat!("invalid Wef", "tan graph JSON: {}"), error))?;
    let options = parse_options::<LayoutOptions>(options_json, LayoutOptions::default)?;
    let result = Engine
        .layout_with_cancellation(&graph, &options, token)
        .map_err(|error| format!("layout failed: {error}"))?;
    serde_json::to_string(&result)
        .map_err(|error| format!("could not encode layout result: {error}"))
}

fn layout_d2_json_impl(input_json: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<D2Options>(options_json, D2Options::default)?;
    let output = layout_json(input_json.as_bytes(), &options)
        .map_err(|error| format!("D2 layout failed: {error}"))?;
    String::from_utf8(output).map_err(|error| format!("layout returned invalid UTF-8: {error}"))
}

fn layout_d2_json_with_cancellation_impl(
    input_json: &str,
    options_json: &str,
    token: &CancellationToken,
) -> Result<String, String> {
    let options = parse_options::<D2Options>(options_json, D2Options::default)?;
    let output = layout_json_with_cancellation(input_json.as_bytes(), &options, token)
        .map_err(|error| format!("D2 layout failed: {error}"))?;
    String::from_utf8(output).map_err(|error| format!("layout returned invalid UTF-8: {error}"))
}

fn route_edges_d2_json_impl(input_json: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<D2Options>(options_json, D2Options::default)?;
    let output = route_edges_json(input_json.as_bytes(), &options)
        .map_err(|error| format!("D2 edge routing failed: {error}"))?;
    String::from_utf8(output).map_err(|error| format!("routing returned invalid UTF-8: {error}"))
}

fn route_edges_d2_json_with_cancellation_impl(
    input_json: &str,
    options_json: &str,
    token: &CancellationToken,
) -> Result<String, String> {
    let options = parse_options::<D2Options>(options_json, D2Options::default)?;
    let output = route_edges_json_with_cancellation(input_json.as_bytes(), &options, Some(token))
        .map_err(|error| format!("D2 edge routing failed: {error}"))?;
    String::from_utf8(output).map_err(|error| format!("routing returned invalid UTF-8: {error}"))
}

fn compile_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<SourceOptions>(options_json, SourceOptions::default)?;
    let path = source_path(options.path.as_deref(), !options.files.is_empty());
    let map = parse_source_map(source, &path, options.utf16_positions)?;
    let (compiler, root) = compiler::compile_ir_with_options(
        Shared::new(map),
        compiler::CompileOptions {
            import_opener: source_import_opener(&options.files),
            utf16_positions: options.utf16_positions,
        },
    )
    .map_err(|error| error.to_string())?;
    serde_json::to_string(&compiler::summarize_ir(&compiler, root))
        .map_err(|error| format!("could not encode IR summary: {error}"))
}

fn compile_d2_target_json_impl(source: &str, options_json: &str) -> Result<String, String> {
    compile_d2_target_json_typed(source, options_json).map_err(|error| error.to_string())
}

fn compile_d2_target_json_typed(
    source: &str,
    options_json: &str,
) -> Result<String, SourceCompileError> {
    compile_d2_target_json_with_policy(source, options_json, false)
}

fn compile_d2_target_json_with_policy(
    source: &str,
    options_json: &str,
    public: bool,
) -> Result<String, SourceCompileError> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    let response = compile_source_target(source, &options, Some(options_json), public)?;
    if public && response.has_nonfinite_content_ratio() {
        return Ok(String::new());
    }
    serde_json::to_string(&response).map_err(target_encoding_error)
}

fn compile_d2_public_request_json_impl(request_json: &str) -> Result<String, SourceCompileError> {
    let (options, public_options, _) =
        public_compile_request::prepare_request(request_json, false)?.into_source_options();
    let path = options.path.as_deref().expect("prepared input path");
    let target = compile_source_target(&options.files[path], &options, None, true)?;
    // wrapWASMCall ignores json.Marshal's error and returns an empty string.
    // The JS worker then reports its own JSON.parse error (d2wasm/api.go:89).
    if target.has_nonfinite_content_ratio() {
        return Ok(String::new());
    }
    let files = PublicRequestFiles(&options.files);
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        serde_json::to_vec(&files).unwrap(),
        serde_json::to_vec(&options.files.iter().collect::<BTreeMap<_, _>>()).unwrap(),
    );
    serde_json::to_string(&PublicTargetResponse {
        fs: files,
        input_path: path,
        options: public_options,
        target,
    })
    .map_err(target_encoding_error)
}

/// d2js/d2wasm/functions.go Validate and d2compiler.Validate.
/// Positions are UTF-16, matching the browser API.
fn validate_d2_public_request_json_impl(request_json: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid validation request: {error}"))?;
    let Some(object) = value.as_object() else {
        return Err("invalid validation request: expected an object".into());
    };
    let files = match object.get("fs") {
        None | Some(serde_json::Value::Null) => {
            return Err("missing 'fs' field in input JSON".into());
        }
        Some(serde_json::Value::Object(files)) => files,
        Some(_) => return Err("invalid validation request: fs must be an object".into()),
    };
    let mut sources = HashMap::new();
    for (path, source) in files {
        let Some(source) = source.as_str() else {
            return Err("invalid validation request: fs values must be strings".into());
        };
        sources.insert(path.clone(), source.to_owned());
    }
    let path = match object.get("inputPath") {
        None | Some(serde_json::Value::Null) => "index".to_owned(),
        Some(serde_json::Value::String(path)) => path.clone(),
        Some(_) => return Err("invalid validation request: inputPath must be a string".into()),
    };
    let Some(source) = sources.get(&path) else {
        return Err(format!("missing '{path}' file in input fs"));
    };
    let options = match object.get("options") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Object(options)) => Some(options),
        Some(_) => return Err("invalid validation request: options must be an object".into()),
    };
    if let Some(layout) = options.and_then(|options| options.get("layout")) {
        if !layout.is_null() {
            let Some(layout) = layout.as_str() else {
                return Err("invalid validation request: layout must be a string".into());
            };
            if !matches!(layout, "dagre" | "elk" | "tala") {
                return Err(format!("layout option '{layout}' not recognized"));
            }
        }
    }
    if let Some(warn) = options.and_then(|options| options.get("warn")) {
        if !warn.is_null() {
            let Some(warn) = warn.as_array() else {
                return Err("invalid validation request: warn must be an array".into());
            };
            for name in warn {
                let Some(name) = name.as_str() else {
                    return Err("invalid validation request: warn names must be strings".into());
                };
                if !matches!(name, "unmatched-glob" | "overwritten-style") {
                    return Err(format!(
                        "unknown opt-in warning {} (choose unmatched-glob or overwritten-style)",
                        d2_rs_core::quote_go_bytes(name.as_bytes())
                    ));
                }
            }
        }
    }
    let parsed = parse(
        path.clone(),
        source.as_bytes(),
        Some(ParseOptions {
            utf16_positions: true,
            errors: None,
        }),
    );
    if let Some(error) = parsed.error {
        if let Some(fault) = error.fault {
            return Err(fault.to_string());
        }
        if let Some(errors) = error.errors.filter(|errors| !errors.is_empty()) {
            return validation_report(&errors, &[]);
        }
    }
    let ast = Shared::new(parsed.map);
    let (compiler, root) = compiler::compile_ir_with_options(
        ast.clone(),
        compiler::CompileOptions {
            import_opener: Some(memory_import_opener(&sources)),
            utf16_positions: true,
        },
    )
    .map_err(|error| error.to_string())?;
    // d2compiler.Compile returns an IR error before emitWarnings runs, so the
    // report then carries no warnings (compile.go:107, validate.go:74-78).
    if !compiler.errors.is_empty() {
        return validation_report(&compiler.errors, &[]);
    }
    // CheckSourceWarnings leaves out board links reached through globs or classes.
    let checked = compiler
        .warnings
        .iter()
        .filter(|warning| !warning.omit_on_check);
    match compiler.validate_graph_materialization(root) {
        Ok(()) => {
            let grid_warnings = compiler
                .grid_gap_warnings(root, &ast)
                .map_err(|error| error.to_string())?;
            let warnings: Vec<_> = checked.chain(&grid_warnings).collect();
            validation_report(&[], &warnings)
        }
        Err(compiler::GraphCompileError::InvalidAttributes(errors)) => {
            // emitWarnings with graph errors keeps the findings established by
            // the compiled IR and authored literals, minus those whose source
            // overlaps a graph error (d2compiler/warnings.go:146-183).
            let warnings: Vec<_> = checked
                .filter(|warning| {
                    matches!(
                        warning.code.as_str(),
                        "contradictory-glob-filters"
                            | "overwritten-style"
                            | "deprecated-sequence-diagram"
                            | "deprecated-shape-name"
                            | "deprecated-constraint-name"
                            | "deprecated-config-key"
                    ) && !errors.iter().any(|error| {
                        error.range.path == warning.range.path
                            && error.range.start.byte < warning.range.end.byte
                            && warning.range.start.byte < error.range.end.byte
                    })
                })
                .collect();
            validation_report(&errors, &warnings)
        }
        Err(error) => Err(error.to_string()),
    }
}

fn validation_report(
    errors: &[d2_rs_core::ast::Error],
    warnings: &[&compiler::SourceWarning],
) -> Result<String, String> {
    let mut diagnostics: Vec<ValidationDiagnostic> = errors
        .iter()
        .map(|error| validation_diagnostic("error", "", &error.range, &error.message))
        .chain(warnings.iter().map(|warning| {
            validation_diagnostic("warning", &warning.code, &warning.range, &warning.message)
        }))
        .collect();
    diagnostics.sort_by(|left, right| {
        left.file
            .cmp(&right.file)
            .then(left.line.cmp(&right.line))
            .then(left.column.cmp(&right.column))
            .then(left.code.cmp(&right.code))
    });
    serde_json::to_string(&ValidationReport {
        format_version: "1.0",
        valid: errors.is_empty(),
        error_count: errors.len(),
        warning_count: warnings.len(),
        diagnostics,
    })
    .map_err(|error| error.to_string())
}

fn validation_diagnostic(
    severity: &'static str,
    code: &str,
    range: &d2_rs_core::ast::Range,
    message: &str,
) -> ValidationDiagnostic {
    let prefix = format!("{range}: ");
    ValidationDiagnostic {
        severity,
        code: code.to_owned(),
        file: range.path.clone(),
        line: range.start.line + 1,
        column: range.start.column + 1,
        end_line: range.end.line + 1,
        end_column: range.end.column + 1,
        message: message.strip_prefix(&prefix).unwrap_or(message).to_owned(),
    }
}

#[derive(serde::Serialize)]
struct ValidationReport {
    format_version: &'static str,
    valid: bool,
    error_count: usize,
    warning_count: usize,
    diagnostics: Vec<ValidationDiagnostic>,
}

#[derive(serde::Serialize)]
struct ValidationDiagnostic {
    severity: &'static str,
    #[serde(skip_serializing_if = "String::is_empty")]
    code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    file: String,
    #[serde(skip_serializing_if = "is_zero_i64")]
    line: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    column: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    end_line: i64,
    #[serde(skip_serializing_if = "is_zero_i64")]
    end_column: i64,
    message: String,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

fn target_encoding_error(error: serde_json::Error) -> SourceCompileError {
    SourceCompileError::Other(format!("could not encode target metadata: {error}"))
}

fn compile_source_target(
    source: &str,
    options: &SourceLayoutOptions,
    raw_options_json: Option<&str>,
    public: bool,
) -> Result<TargetResponse, SourceCompileError> {
    let animation = public.then(|| public_compile_animation(options));
    let (mut board_context, parsed_ast) = compile_source_with_ast(source, options, animation)?;
    let initial_usage = board_context.0.variable_expansion_usage().1;
    let boards = output_board_targets(&board_context, options);
    // Go's compileBoard copies the document IR before constructing child
    // Graph.ASTs. The copy shares field names with the parsed AST but clones
    // scalar values, so config extraction and root formatting only update
    // shared names in the child ASTs.
    let child_ast_root = if boards.as_ref().is_some_and(|boards| !boards.is_empty()) {
        board_context.0.arena.copy(board_context.1, None)
    } else {
        board_context.1
    };
    let mode = if public {
        SourceLayoutMode::PublicCompile
    } else {
        SourceLayoutMode::Native
    };
    let target = options.target.as_deref();
    let (root_layout, mut reuse) =
        layout_initial_board_chain(&board_context, options, target, mode, boards.as_deref())?;
    let board_targets = boards.as_deref().unwrap_or_default();
    let mut continuities =
        BoardContinuities::new(&board_context, options, &root_layout.0, board_targets);
    continuities.record("", &root_layout.0);
    let mut root = target_metadata(root_layout, options, target, &board_context, public)?;

    let mut boards = if board_targets.is_empty() {
        Vec::new()
    } else {
        compile_child_boards(
            &board_context,
            board_targets,
            options,
            raw_options_json,
            mode,
            initial_usage,
            &mut reuse,
            &mut continuities,
        )?
    };
    let transitions = board_transitions(animation.as_ref(), options, root.config.as_ref());
    let annotated_animation = animation.as_ref().and_then(|animation| animation.enabled)
        == Some(true)
        && (root.diagram.has_annotations
            || boards
                .iter()
                .any(|board| board.graph.diagram.has_annotations));
    if transitions.is_some() || annotated_animation {
        sample_compile_transitions(
            target,
            &mut root,
            &mut boards,
            transitions.as_ref(),
            annotated_animation,
        )?;
    }
    // The formatter mutates nodes shared with the IR. Finish layout before
    // formatting, then encode children after formatting their shared names.
    if !board_targets.is_empty() {
        compiler::materialize_board_base_asts(&board_context.0, board_context.1, &parsed_ast);
    }
    let (ast, formatted_source) = source_ast_raw(&mut board_context, parsed_ast, target)?;
    root.set_ast(ast)?;
    for board in &mut boards {
        let ast = source_board_ast(&mut board_context.0, child_ast_root, &board.path)?;
        board.graph.set_ast(encode_source_ast(&ast)?)?;
    }
    let formatted_source = if public {
        formatted_source
            .map(String::from_utf8)
            .transpose()
            .map_err(|error| format!("formatter returned invalid UTF-8: {error}"))?
    } else {
        None
    };
    Ok(TargetResponse {
        root,
        boards,
        formatted_source,
    })
}

// Keep child paths and their projections off the first single-board WASM compile.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn compile_child_boards(
    context: &SourceContext,
    board_targets: &[BoardTarget],
    options: &SourceLayoutOptions,
    raw_options_json: Option<&str>,
    mode: SourceLayoutMode,
    initial_usage: u64,
    reuse: &mut LayoutReuse,
    continuities: &mut BoardContinuities<'_>,
) -> Result<Vec<TargetBoard>, SourceCompileError> {
    let mut boards = Vec::with_capacity(board_targets.len());
    layout_child_boards(
        context,
        board_targets,
        options,
        raw_options_json,
        mode,
        initial_usage,
        reuse,
        continuities,
        |path, layout| {
            let key = d2_rs_language::parse_key(path.as_bytes()).map_err(|e| e.to_string())?;
            let path_parts = key
                .string_ida()
                .ok_or_else(|| "board path has no components".to_owned())?;
            let path_boxes: Vec<_> = key
                .path
                .as_ref()
                .expect("parsed board path")
                .iter()
                .map(|slot| {
                    slot.read()
                        .as_ref()
                        .expect("board component")
                        .read()
                        .clone()
                })
                .collect();
            let parent_path = String::from_utf8(d2_rs_language::format::format_key_path(
                &path_boxes[..path_boxes.len() - 2],
            ))
            .map_err(|e| e.to_string())?;
            let graph = target_metadata(
                layout,
                options,
                Some(path),
                context,
                mode == SourceLayoutMode::PublicCompile,
            )?;
            boards.push(TargetBoard {
                path_parts,
                parent_path,
                path: path.to_owned(),
                graph,
            });
            Ok(())
        },
    )?;
    Ok(boards)
}

type BoardTarget = (String, d2_rs_core::ir::NodeId);

fn output_board_targets(
    (compiler, root): &SourceContext,
    options: &SourceLayoutOptions,
) -> Option<Vec<BoardTarget>> {
    // Public requests compile the complete tree for validation before selecting
    // a render target. Native compile callers can also request a single board.
    if !compiler.errors.is_empty()
        || options
            .target
            .as_deref()
            .is_some_and(|target| !target.is_empty() && target != "*")
    {
        return None;
    }
    Some(compiler::board_targets(compiler, *root))
}

fn layout_child_boards(
    context: &SourceContext,
    targets: &[BoardTarget],
    options: &SourceLayoutOptions,
    raw_options_json: Option<&str>,
    mode: SourceLayoutMode,
    initial_usage: u64,
    reuse: &mut LayoutReuse,
    continuities: &mut BoardContinuities<'_>,
    mut visit: impl FnMut(&str, LaidOutBoard) -> Result<(), String>,
) -> Result<(), SourceCompileError> {
    // The raw binding accepts tuple-style options for a single board. Preserve
    // its multiboard object validation, including values in unrecognized fields.
    if let Some(options_json) =
        raw_options_json.filter(|json| !targets.is_empty() && !json.trim().is_empty())
    {
        let value: serde_json::Value = serde_json::from_str(options_json)
            .map_err(|error| format!("invalid source options JSON: {error}"))?;
        if !value.is_object() {
            return Err("source options must be a JSON object".to_owned().into());
        }
    }
    for (index, (path, _)) in targets.iter().enumerate() {
        // Keep the copy budget each child would have had compiling on its own.
        context.0.restore_variable_expansion_used(initial_usage);
        // These paths come from board_targets, and each child layout starts
        // from the same IR and copy budget. The first root check covers all
        // subsequent children.
        let mut layout =
            layout_source_board_chain(context, options, Some(path), mode, index == 0, reuse)?;
        let (board, tween) = &mut layout;
        continuities.continue_board(path, board, tween.as_mut());
        visit(path, layout)?;
    }
    Ok(())
}

/// d2lib `compileBoard` board continuations (d2lib/d2.go:256-263), which
/// d2wasm enables for TALA (d2js/d2wasm/functions.go:296): a scenario or step
/// board follows its already continued predecessor
/// (`board_continuity::source::predecessor_target`), and
/// `d2talalayout.ContinueBoard` may move it into the predecessor's frame and
/// sets `Diagram.LayoutContinuity`.
struct BoardContinuities<'a> {
    targets: &'a [BoardTarget],
    boards: HashMap<
        String,
        (
            d2_rs_tala::board_continuity::ContinuityBoard,
            Rc<d2_rs_tala::LayoutResult>,
        ),
    >,
}

impl<'a> BoardContinuities<'a> {
    fn new(
        (compiler, root): &SourceContext,
        options: &SourceLayoutOptions,
        root_layout: &SourceLayout,
        targets: &'a [BoardTarget],
    ) -> Self {
        let enabled = configured_layout_engine(options, root_layout.4.as_ref())
            .is_some_and(|engine| engine.eq_ignore_ascii_case("tala"));
        debug_assert!(
            !enabled || targets.is_empty() || *targets == compiler::board_targets(compiler, *root)
        );
        Self {
            targets: if enabled { targets } else { &[] },
            boards: HashMap::new(),
        }
    }

    fn record(&mut self, path: &str, layout: &SourceLayout) {
        if self.targets.is_empty() {
            return;
        }
        let board = d2_rs_tala::board_continuity::source::continuity_board(
            &layout.0, &layout.1, &layout.2, &layout.3,
        );
        self.boards
            .insert(path.to_owned(), (board, Rc::clone(&layout.1)));
    }

    /// d2lib.compileBoard (d2.go:196-276) continues each incoming tween
    /// sample from the board or sample before it. The endpoint keeps
    /// `LayoutContinuity` only if every sampled hop, including the final hop
    /// to the endpoint, kept that frame.
    fn continue_board(
        &mut self,
        path: &str,
        layout: &mut SourceLayout,
        tween: Option<&mut TweenLayouts>,
    ) {
        use d2_rs_tala::board_continuity::{continue_board, source::continuity_board};
        if self.targets.is_empty() {
            return;
        }
        let board = continuity_board(&layout.0, &layout.1, &layout.2, &layout.3);
        let previous = self
            .targets
            .iter()
            .find(|(target, _)| target == path)
            .and_then(|(_, node)| {
                d2_rs_tala::board_continuity::source::predecessor_target(self.targets, *node)
            })
            .and_then(|previous| self.boards.get(&previous));
        if let Some((previous_board, previous_result)) = previous {
            let mut previous_board = std::borrow::Cow::Borrowed(previous_board);
            let mut previous_result = previous_result;
            let mut transition_continuous = true;
            let frames = tween.map_or(&mut [][..], |(_, frames)| &mut frames[..]);
            for sample in frames.iter_mut() {
                let sample_board = continuity_board(&sample.0, &sample.1, &sample.2, &sample.3);
                // The continuation runs only for a board with objects (d2.go:230).
                let continuity = !sample.0.nodes.is_empty()
                    && continue_board(
                        &previous_board,
                        previous_result,
                        &sample_board,
                        &sample.0,
                        Rc::make_mut(&mut sample.1),
                    );
                Rc::make_mut(&mut sample.0).target_layout_continuity = continuity;
                transition_continuous &= continuity;
                previous_board = std::borrow::Cow::Owned(sample_board);
                previous_result = &sample.1;
            }
            let continuity = !layout.0.nodes.is_empty()
                && continue_board(
                    &previous_board,
                    previous_result,
                    &board,
                    &layout.0,
                    Rc::make_mut(&mut layout.1),
                );
            Rc::make_mut(&mut layout.0).target_layout_continuity =
                continuity && transition_continuous;
        }
        self.boards
            .insert(path.to_owned(), (board, Rc::clone(&layout.1)));
    }
}

fn render_d2_public_source_svg_impl(
    source: &str,
    options_json: &str,
) -> Result<Option<String>, SourceCompileError> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    render_public_source_svg(source, &options, Some(options_json), None)
}

fn render_d2_public_request_svg_impl(
    request_json: &str,
) -> Result<Option<String>, SourceCompileError> {
    let (options, _, fonts) =
        public_compile_request::prepare_request(request_json, true)?.into_source_options();
    let path = options.path.as_deref().expect("prepared input path");
    render_public_source_svg(&options.files[path], &options, None, Some(fonts))
}

fn render_public_source_svg(
    source: &str,
    options: &SourceLayoutOptions,
    raw_options_json: Option<&str>,
    fonts: Option<CustomFonts>,
) -> Result<Option<String>, SourceCompileError> {
    let animation = public_svg_animation(options);
    let (context, _) = compile_source_with_ast(source, options, Some(animation))?;
    let initial_usage = context.0.variable_expansion_usage().1;
    let boards = output_board_targets(&context, options);
    let target = options.target.as_deref();
    let mode = SourceLayoutMode::PublicSvg;
    let ((layout, tween), mut reuse) =
        layout_initial_board_chain(&context, options, target, mode, boards.as_deref())?;
    let board_targets = boards.as_deref().unwrap_or_default();
    let mut continuities = BoardContinuities::new(&context, options, &layout, board_targets);
    continuities.record("", &layout);
    // The SDK's previous compile-to-render path projected authored padding
    // through JavaScript numbers in both the diagram and the render options.
    const MAX_SAFE_JS_INTEGER: u64 = (1 << 53) - 1;
    let needs_js_padding = layout
        .4
        .as_ref()
        .and_then(|config| config.pad)
        .is_some_and(|pad| pad.unsigned_abs() > MAX_SAFE_JS_INTEGER);
    let default_options = serde_json::Map::new();
    let render_options = public_render_options::project(
        options
            .public_render_options
            .as_ref()
            .unwrap_or(&default_options),
        layout.4.as_ref(),
    );
    // d2wasm.RenderSVG renders the compiled root with its Config, and
    // d2animate.LayerDuration reads the linked-layer transition from there
    // (functions.go:253, layer_zoom.go:16). The compile override replaces
    // the authored duration.
    let layer_duration_ms = options
        .animate_duration
        .or_else(|| layout.4.as_ref().and_then(|config| config.animate_duration))
        .unwrap_or(0);
    let mut root =
        target_diagram_metadata(&layout, tween.as_ref(), options, target, &context, true)?;
    drop(tween);
    if fonts.is_some() {
        root.custom_fonts.clear();
    }
    let transitions = board_transitions(Some(&animation), options, layout.4.as_ref());
    let root_parts = target_root_parts(target)?;
    let mut graphs = Vec::new();
    if transitions.is_some() {
        graphs.push((
            root_parts.clone(),
            d2_rs_render::transition_graph(&layout.0),
        ));
    }
    drop(layout);
    let (diagram, has_nonfinite_ratio) = if board_targets.is_empty() {
        let has_nonfinite_ratio = root.has_nonfinite_content_ratio();
        if !has_nonfinite_ratio && let Some(transitions) = &transitions {
            sample_metadata_transitions(
                &root_parts,
                &mut root,
                Vec::new(),
                std::mem::take(&mut graphs),
                Some(transitions),
                false,
            )?;
        }
        (serde_json::to_string(&root), has_nonfinite_ratio)
    } else {
        let mut boards = Vec::with_capacity(board_targets.len());
        layout_child_boards(
            &context,
            board_targets,
            options,
            raw_options_json,
            mode,
            initial_usage,
            &mut reuse,
            &mut continuities,
            |path, (layout, tween)| {
                let parts = d2_rs_language::parse_key(path.as_bytes())
                    .map_err(|error| error.to_string())?
                    .string_ida()
                    .ok_or_else(|| "board path has no components".to_owned())?;
                let diagram = target_diagram_metadata(
                    &layout,
                    tween.as_ref(),
                    options,
                    Some(path),
                    &context,
                    true,
                )?;
                if transitions.is_some() {
                    graphs.push((parts.clone(), d2_rs_render::transition_graph(&layout.0)));
                }
                boards.push((parts, diagram));
                Ok(())
            },
        )?;
        let has_nonfinite_ratio = root.has_nonfinite_content_ratio()
            || boards
                .iter()
                .any(|(_, board)| board.has_nonfinite_content_ratio());
        if !has_nonfinite_ratio && let Some(transitions) = &transitions {
            sample_metadata_transitions(
                &root_parts,
                &mut root,
                boards
                    .iter_mut()
                    .map(|(parts, diagram)| (parts.as_slice(), diagram))
                    .collect(),
                std::mem::take(&mut graphs),
                Some(transitions),
                false,
            )?;
        }
        let tree = render_diagram_tree(root, boards);
        (serde_json::to_string(&tree), has_nonfinite_ratio)
    };
    let diagram = diagram.map_err(|error| error.to_string())?;
    if needs_js_padding && !has_nonfinite_ratio {
        // The JS fallback recompiles via the public target entry point.
        return Ok(None);
    }
    #[cfg(target_arch = "wasm32")]
    emit_compile_warnings(&context.0, &[]);
    drop(context);
    if has_nonfinite_ratio {
        return render_source_with_nonfinite_ratio(
            &diagram,
            &root_parts,
            graphs,
            transitions.as_ref(),
            render_options,
            fonts,
            layer_duration_ms,
        )
        .map(Some)
        .map_err(SourceCompileError::from);
    }
    if let Some(fonts) = fonts {
        return target_render::render_compiled(&diagram, render_options, fonts, layer_duration_ms)
            .map(Some)
            .map_err(SourceCompileError::from);
    }
    let render_options =
        serde_json::to_string(&render_options).map_err(|error| error.to_string())?;
    target_render::render(&diagram, &render_options)
        .map(Some)
        .map_err(SourceCompileError::from)
}

#[cold]
fn render_source_with_nonfinite_ratio(
    diagram: &str,
    root_parts: &[String],
    graphs: Vec<(
        Vec<String>,
        d2_rs_render::target::transitions::TransitionGraph,
    )>,
    transitions: Option<&d2_rs_render::BoardTransitions>,
    render_options: serde_json::Map<String, serde_json::Value>,
    fonts: Option<CustomFonts>,
    layer_duration_ms: i64,
) -> Result<String, String> {
    let encoded =
        serde_json::from_str::<serde_json::Value>(diagram).map_err(|error| error.to_string())?;
    let mut decoded = source_target_ratios::decode_value(&encoded)?;
    if let Some(transitions) = transitions {
        sample_projected_diagram(&mut decoded, root_parts, graphs, transitions)?;
    }
    target_render::render_compiled_diagram(
        decoded,
        render_options,
        fonts,
        encoded.get("customFonts"),
        layer_duration_ms,
    )
}

struct RenderDiagramTree<B> {
    board: B,
    children: BTreeMap<String, Vec<Self>>,
}

impl<B: std::borrow::Borrow<TargetDiagramMetadata>> serde::Serialize for RenderDiagramTree<B> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        self.board.borrow().serialize_fields(&mut map)?;
        for (kind, descendants) in &self.children {
            map.serialize_entry(kind, descendants)?;
        }
        map.end()
    }
}

fn render_diagram_tree<B>(root: B, boards: Vec<(Vec<String>, B)>) -> RenderDiagramTree<B> {
    // Board paths are in preorder. Assemble children before their parent and
    // restore source order in each of the layer, scenario and step arrays.
    let mut children: HashMap<Vec<String>, BTreeMap<String, Vec<RenderDiagramTree<B>>>> =
        HashMap::new();
    let root = (Vec::new(), root);
    let mut diagrams = boards.into_iter().rev().chain(std::iter::once(root));
    loop {
        let (mut path, board) = diagrams.next().expect("root is the final diagram");
        let mut descendants_by_kind = children.remove(&path).unwrap_or_default();
        for descendants in descendants_by_kind.values_mut() {
            descendants.reverse();
        }
        let diagram = RenderDiagramTree {
            board,
            children: descendants_by_kind,
        };
        if path.is_empty() {
            return diagram;
        }
        path.pop();
        let kind = path.pop().expect("board path includes its kind");
        children
            .entry(path)
            .or_default()
            .entry(kind)
            .or_default()
            .push(diagram);
    }
}

type SourceContext = (compiler::Compiler, d2_rs_core::ir::NodeId);

fn compile_source_context(
    source: &str,
    options: &SourceLayoutOptions,
) -> Result<SourceContext, String> {
    compile_source_context_typed(source, options).map_err(|error| error.to_string())
}

fn compile_source_context_typed(
    source: &str,
    options: &SourceLayoutOptions,
) -> Result<SourceContext, SourceCompileError> {
    compile_source_with_ast(source, options, None).map(|(context, _)| context)
}

/// d2wasm.Compile samples step transitions unless ASCII output was requested;
/// the animation duration override applies to every public request.
fn public_compile_animation(options: &SourceLayoutOptions) -> compiler::SourceAnimation {
    let ascii = options.ascii
        || options
            .public_render_options
            .as_ref()
            .and_then(|public| public.get("ascii"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
    compiler::SourceAnimation {
        enabled: Some(!ascii),
        duration_ms: options.animate_duration,
    }
}

/// d2wasm.RenderSVG samples transitions only for an animated target tree
/// (`*` or `.*`); an explicit interval then decides (functions.go:241-247).
/// Public requests carry `target` and `animateInterval` as render options.
fn public_svg_animation(options: &SourceLayoutOptions) -> compiler::SourceAnimation {
    let public = |key: &str| {
        options
            .public_render_options
            .as_ref()
            .and_then(|public| public.get(key))
    };
    let target = options
        .target
        .as_deref()
        .or_else(|| public("target").and_then(serde_json::Value::as_str));
    let interval = options
        .animate_interval
        .map(|interval| interval > 0)
        .or_else(|| {
            public("animateInterval")
                .and_then(serde_json::Value::as_f64)
                .map(|interval| interval > 0.0)
        });
    let animated_target = target.is_some_and(|target| target == "*" || target.ends_with(".*"));
    compiler::SourceAnimation {
        enabled: if animated_target {
            interval
        } else {
            Some(false)
        },
        duration_ms: options.animate_duration,
    }
}

fn compile_source_with_ast(
    source: &str,
    options: &SourceLayoutOptions,
    animation: Option<compiler::SourceAnimation>,
) -> Result<(SourceContext, Shared<AstMap>), SourceCompileError> {
    let path = source_path(options.path.as_deref(), !options.files.is_empty());
    let ast = Shared::new(parse_source_map_typed(
        source,
        &path,
        options.utf16_positions,
    )?);
    let context = compiler::compile_ir_with_animation_sampling(
        ast.clone(),
        compiler::CompileOptions {
            import_opener: source_import_opener(&options.files),
            utf16_positions: options.utf16_positions,
        },
        compiler::CompileLimits::default(),
        None,
        None,
        animation,
        compiler::TweenSampling::Display,
    )
    .map_err(|error| error.to_string())?;
    Ok((context, ast))
}

type SourceAst = (Box<serde_json::value::RawValue>, Option<Vec<u8>>);

fn source_ast_raw(
    (compiler, root): &mut SourceContext,
    ast: Shared<AstMap>,
    target: Option<&str>,
) -> Result<SourceAst, String> {
    // The AST is encoded where it is produced: later IR projections may share
    // its nodes, and the response embeds the same bytes twice (`ast` and
    // `source_graph.ast`) without building or cloning a JSON value tree.
    // d2compiler.Compile retains the parsed document AST. Only child boards
    // use d2ir.Map.AST(), which reconstructs their compiled semantic contents.
    if let Some(target) = target.filter(|target| !target.is_empty() && *target != "*") {
        let ast = source_board_ast(compiler, *root, target)?;
        // d2wasm.Compile formats only the selected graph for the returned FS.
        d2_rs_language::format::format(&ast);
        return Ok((encode_source_ast(&ast)?, None));
    }
    // Layout has already extracted the config, including formatting array
    // scalars through the AST nodes that Graph.AST shares.
    let formatted = d2_rs_language::format::format(&Child::Map(ast.clone()));
    Ok((encode_source_ast(&*ast.read())?, Some(formatted)))
}

fn source_board_ast(
    compiler: &mut compiler::Compiler,
    root: d2_rs_core::ir::NodeId,
    target: &str,
) -> Result<Child, String> {
    let target = target.strip_suffix(".*").unwrap_or(target);
    let map = compiler::resolve_board_target(compiler, root, target)
        .map_err(|error| error.to_string())?;
    let map = if matches!(compiler.arena.node(map), d2_rs_core::ir::Node::Field(_))
        && compiler.arena.map(map).is_none()
    {
        // compileBoardsField gives a mapless board an empty graph AST.
        compiler.arena.new_root()
    } else {
        map
    };
    compiler
        .arena
        .ast(map)
        .ok_or_else(|| "compiled graph has no AST projection".to_owned())
}

fn encode_source_ast(
    ast: &impl serde::Serialize,
) -> Result<Box<serde_json::value::RawValue>, String> {
    serde_json::value::to_raw_value(ast)
        .map_err(|error| format!("could not encode compiled AST: {error}"))
}

fn source_board_targets(
    source: &str,
    options: &SourceLayoutOptions,
) -> Result<Vec<String>, String> {
    let (compiler, root) = compile_source_context(source, options)?;
    Ok(compiler::board_targets(&compiler, root)
        .into_iter()
        .map(|(path, _)| path)
        .collect())
}

/// Returns the synthetic target-root label used by d2exporter for a selected
/// board. Child Diagram values use their board name when no explicit label is
/// present, while the document root has an empty synthetic label.
fn source_board_hash_metadata(
    source: &str,
    options: &SourceLayoutOptions,
) -> Result<(Option<String>, bool), String> {
    let (_, label, is_root) = source_board_metadata(source, options)?;
    Ok((label, is_root))
}

fn source_board_metadata(
    source: &str,
    options: &SourceLayoutOptions,
) -> Result<(String, Option<String>, bool), String> {
    let (compiler, root) = compile_source_context(source, options)?;
    source_board_metadata_in(&compiler, root, options.target.as_deref())
}

fn source_board_metadata_in(
    compiler: &compiler::Compiler,
    root: d2_rs_core::ir::NodeId,
    target: Option<&str>,
) -> Result<(String, Option<String>, bool), String> {
    let Some(target) = target.filter(|target| !target.is_empty() && *target != "*") else {
        return Ok((String::new(), compiler::board_label(compiler, root), true));
    };
    let target = target.strip_suffix(".*").unwrap_or(target);
    let board =
        compiler::resolve_board_target(compiler, root, target).map_err(|e| e.to_string())?;
    let field = match compiler.arena.node(board) {
        d2_rs_core::ir::Node::Field(_) => Some(board),
        _ => compiler.arena.parent_field(board),
    };
    let name = field
        .and_then(|field| match compiler.arena.node(field) {
            d2_rs_core::ir::Node::Field(field) => Some(field.name.scalar_string().to_owned()),
            _ => None,
        })
        .unwrap_or_default();
    let label = compiler::board_label(compiler, board).unwrap_or_else(|| name.clone());
    Ok((name, Some(label), false))
}

/// One board of the public compile target, owned so that it serializes in a
/// single pass. Its key order is the insertion order of the former
/// `serde_json::json!` projection (serde_json `preserve_order`), and every
/// borrowed field serializes to the bytes its `serde_json::Value` did.
struct TargetMetadata {
    graph: Rc<Graph>,
    layout: Rc<d2_rs_tala::LayoutResult>,
    labels: BTreeMap<d2_rs_core::NodeId, String>,
    styles: BTreeMap<d2_rs_core::NodeId, compiler::SourceNodeStyle>,
    config: Option<compiler::DiagramConfig>,
    diagram: TargetDiagramMetadata,
    source_graph_root: serde_json::Value,
    source_graph_theme: Option<serde_json::Value>,
    source_graph_data: BTreeMap<String, serde_json::Value>,
    source_graph: source_graph_metadata::GraphParts,
    source_render_options: Option<serde_json::Value>,
    ast: Option<Box<serde_json::value::RawValue>>,
}

struct TargetDiagramMetadata {
    is_folder_only: bool,
    /// Shared by `nodes[].target_shape` and `diagram.shapes`. Ordinary
    /// diagrams store shapes by node index and publish them in `object_order`.
    node_shapes: Vec<Box<serde_json::value::RawValue>>,
    /// V2 stores shapes in target order, including generated headers. Source
    /// checkpoints have no target shape and therefore no index.
    sequence_shape_indices: Option<Vec<Option<usize>>>,
    object_order: Vec<d2_rs_core::NodeId>,
    nonfinite_shape_ratio: bool,
    nonfinite_tween_ratio: bool,
    board_name: String,
    font_family: &'static str,
    custom_fonts: BTreeMap<&'static str, String>,
    target_root: serde_json::Value,
    target_connections: serde_json::Value,
    legend: Option<serde_json::Value>,
    diagram_config: Option<serde_json::Value>,
    has_annotations: bool,
    canvas: Option<serde_json::Value>,
    /// d2lib.compileBoard's incoming step samples and their duration.
    tween: Option<(i64, Vec<Box<serde_json::value::RawValue>>)>,
    /// The post-layout transition fields that d2lib.sampleBoardTransitions
    /// writes on the target diagram, never on its d2graph.Graph.
    transitions: SampledTransitions,
    /// `Diagram.LayoutContinuity` from the TALA board continuation.
    layout_continuity: bool,
}

#[derive(Default)]
struct SampledTransitions {
    is_folder_only: Option<bool>,
    frame_ends_ms: Vec<i64>,
    grid_motion: bool,
    layout_continuity: bool,
}

#[derive(serde::Serialize)]
struct TargetBoard {
    path_parts: Vec<String>,
    parent_path: String,
    path: String,
    graph: TargetMetadata,
}

/// The root board's metadata followed by its child boards.
struct TargetResponse {
    root: TargetMetadata,
    boards: Vec<TargetBoard>,
    formatted_source: Option<String>,
}

impl TargetResponse {
    fn has_nonfinite_content_ratio(&self) -> bool {
        self.root.diagram.has_nonfinite_content_ratio()
            || self
                .boards
                .iter()
                .any(|board| board.graph.diagram.has_nonfinite_content_ratio())
    }
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PublicTargetResponse<'a> {
    fs: PublicRequestFiles<'a>,
    input_path: &'a str,
    options: serde_json::Map<String, serde_json::Value>,
    target: TargetResponse,
}

struct PublicRequestFiles<'a>(&'a HashMap<String, String>);

impl serde::Serialize for PublicRequestFiles<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.0.len() <= 1 {
            serializer.collect_map(self.0)
        } else {
            serialize_sorted_request_files(self.0, serializer)
        }
    }
}

// Match Go's JSON object key order when the request contains multiple files.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn serialize_sorted_request_files<S: serde::Serializer>(
    files: &HashMap<String, String>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&files.iter().collect::<BTreeMap<_, _>>(), serializer)
}

#[cold]
fn target_shape_encoding_error(error: serde_json::Error) -> String {
    format!("could not encode target shape: {error}")
}

fn target_diagram_metadata(
    (graph, layout, labels, styles, config): &SourceLayout,
    tween: Option<&TweenLayouts>,
    options: &SourceLayoutOptions,
    target: Option<&str>,
    (board_compiler, board_root): &SourceContext,
    public: bool,
) -> Result<TargetDiagramMetadata, String> {
    let mut nonfinite_shape_ratio = false;
    let mut encode_shape = |mut shape: serde_json::Value, node: Option<(NodeId, &Node)>| {
        if public
            && let Some((id, node)) = node
            && node.shape == d2_rs_core::ShapeKind::Cloud
        {
            nonfinite_shape_ratio |= source_target_ratios::retain(&mut shape, layout, styles, id);
        }
        let encoded =
            serde_json::value::to_raw_value(&shape).map_err(target_shape_encoding_error)?;
        debug_assert_eq!(
            serde_json::to_string(&[&*encoded]).unwrap(),
            serde_json::to_string(&[&shape]).unwrap()
        );
        Ok::<_, String>(encoded)
    };
    let (node_shapes, sequence_shape_indices) = if graph.sequence_v2.is_some() {
        // Export keeps checkpoints addressable in g.Objects and publishes
        // their repeated headers in Diagram.Shapes (d2exporter/export.go:141).
        let nodes_by_id = graph
            .nodes()
            .map(|(id, node)| (node.external_id.as_str(), (id, node)))
            .collect::<HashMap<_, _>>();
        let shapes = d2_rs_render::target_shapes_metadata(graph, layout, labels, styles)
            .map_err(target_shape_encoding_error)?;
        let mut indices = vec![None; graph.nodes.len()];
        let mut published = Vec::with_capacity(shapes.len());
        for shape in shapes {
            let node = shape["id"]
                .as_str()
                .and_then(|id| nodes_by_id.get(id).copied());
            if let Some((id, _)) = node {
                indices[id.0 as usize] = Some(published.len());
            }
            published.push((shape, node));
        }
        (published, Some(indices))
    } else {
        let mut published = Vec::with_capacity(graph.nodes.len());
        for (id, node) in graph.nodes() {
            let shape = d2_rs_render::target_shape_metadata(graph, layout, labels, styles, id)
                .map_err(target_shape_encoding_error)?
                .ok_or_else(|| "missing target shape".to_owned())?;
            published.push((shape, Some((id, node))));
        }
        (published, None)
    };
    let mut node_shapes = node_shapes;
    exported_annotations::finish(graph, &mut node_shapes);
    let node_shapes = node_shapes
        .into_iter()
        .map(|(shape, node)| encode_shape(shape, node))
        .collect::<Result<Vec<_>, String>>()?;
    let (board_name, root_label, is_root) =
        source_board_metadata_in(board_compiler, *board_root, target)?;
    let source_config = config.as_ref();
    let render_options = RenderOptions {
        target_root_label: root_label,
        theme_id: options
            .theme_id
            .or_else(|| source_config.and_then(|config| config.theme_id)),
        dark_theme_id: options
            .dark_theme_id
            .or_else(|| source_config.and_then(|config| config.dark_theme_id)),
        ..Default::default()
    };
    let sketch = options
        .sketch
        .or_else(|| source_config.and_then(|config| config.sketch))
        .unwrap_or(false);
    #[cfg(debug_assertions)]
    let empty = compiler::DiagramConfig::default();
    #[cfg(debug_assertions)]
    let previous_config = source_config.unwrap_or(&empty);
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        (
            render_options.theme_id,
            render_options.dark_theme_id,
            sketch
        ),
        (
            options.theme_id.or(previous_config.theme_id),
            options.dark_theme_id.or(previous_config.dark_theme_id),
            options.sketch.or(previous_config.sketch).unwrap_or(false),
        ),
    );
    let mut nonfinite_tween_ratio = false;
    let tween = tween
        .map(|tween| {
            tween_sample_json(
                tween,
                &render_options,
                sketch,
                &board_name,
                public,
                &mut nonfinite_tween_ratio,
            )
        })
        .transpose()?;
    let target_root =
        d2_rs_render::target_root_metadata(graph, &render_options).map_err(|e| e.to_string())?;
    let target_connections = d2_rs_render::target_connections_metadata(graph, layout, styles)
        .map_err(|e| e.to_string())?;
    let primary_mono = render_options
        .theme_id
        .and_then(d2_rs_core::theme::palette)
        .is_some_and(|p| p.special_rules.mono);
    let object_order = d2_rs_render::source_graph_object_order(graph);
    let custom_family = options.font_regular.is_some()
        || options.font_italic.is_some()
        || options.font_bold.is_some()
        || options.font_semibold.is_some();
    let font_family = if primary_mono {
        "SourceCodePro"
    } else if custom_family {
        "custom"
    } else if sketch {
        "HandDrawn"
    } else {
        "SourceSansPro"
    };
    // The D2.js wire format carries the original faces once, on the root.
    // These bytes are outside the diagram hash.
    let custom_fonts = if is_root && custom_family {
        target_custom_fonts(options)
    } else {
        BTreeMap::new()
    };
    let legend = match graph
        .legend
        .as_ref()
        .and_then(|legend| legend.source_graph.as_deref())
    {
        Some(legend) => d2_rs_render::target_legend_metadata(legend, render_options.theme_id)
            .map_err(|e| e.to_string())?,
        None => None,
    };
    let diagram_config = if is_root {
        let mut value =
            d2_rs_render::target_config_metadata(config.as_ref(), &render_options, sketch)
                .map_err(|e| e.to_string())?;
        if let Some(fields) = value.as_object_mut() {
            // d2lib retains authored render config on the root target.
            // d2compiler replaces the transition duration with its compile override.
            let duration = options
                .animate_duration
                .or_else(|| source_config.and_then(|config| config.animate_duration));
            #[cfg(debug_assertions)]
            let previous = {
                let mut previous = fields.clone();
                previous.extend(
                    [
                        (
                            "animateProgress",
                            serde_json::json!(previous_config.animate_progress),
                        ),
                        (
                            "animateProgressColor",
                            serde_json::json!(
                                previous_config
                                    .animate_progress_color
                                    .as_deref()
                                    .filter(|color| !color.is_empty())
                            ),
                        ),
                        (
                            "animateInterval",
                            serde_json::json!(previous_config.animate_interval),
                        ),
                        (
                            "animateDuration",
                            serde_json::json!(
                                options
                                    .animate_duration
                                    .or(previous_config.animate_duration)
                            ),
                        ),
                        ("scale", serde_json::json!(previous_config.scale)),
                        (
                            "forceAppendix",
                            serde_json::json!(previous_config.force_appendix),
                        ),
                    ]
                    .into_iter()
                    .filter(|(_, value)| !value.is_null())
                    .map(|(key, value)| (key.to_owned(), value)),
                );
                previous
            };
            if let Some(progress) = source_config.and_then(|config| config.animate_progress) {
                fields.insert("animateProgress".to_owned(), progress.into());
            }
            if let Some(color) = source_config
                .and_then(|config| config.animate_progress_color.as_deref())
                .filter(|color| !color.is_empty())
            {
                fields.insert("animateProgressColor".to_owned(), color.into());
            }
            if let Some(interval) = source_config.and_then(|config| config.animate_interval) {
                fields.insert("animateInterval".to_owned(), interval.into());
            }
            if let Some(duration) = duration {
                fields.insert("animateDuration".to_owned(), duration.into());
            }
            if let Some(scale) = source_config
                .and_then(|config| config.scale)
                .and_then(serde_json::Number::from_f64)
            {
                fields.insert("scale".to_owned(), scale.into());
            }
            if let Some(force_appendix) = source_config.and_then(|config| config.force_appendix) {
                fields.insert("forceAppendix".to_owned(), force_appendix.into());
            }
            #[cfg(debug_assertions)]
            debug_assert_eq!(
                serde_json::to_vec(fields).unwrap(),
                serde_json::to_vec(&previous).unwrap()
            );
        }
        Some(value)
    } else {
        None
    };
    Ok(TargetDiagramMetadata {
        is_folder_only: graph.nodes.is_empty(),
        node_shapes,
        sequence_shape_indices,
        object_order,
        nonfinite_shape_ratio,
        nonfinite_tween_ratio,
        board_name,
        font_family,
        custom_fonts,
        target_root,
        target_connections,
        legend,
        diagram_config,
        has_annotations: graph.root_annotation.is_some()
            || !graph.node_annotations.is_empty()
            || graph.edge_annotations.iter().any(Option::is_some),
        canvas: None,
        tween,
        transitions: SampledTransitions::default(),
        layout_continuity: graph.target_layout_continuity,
    })
}

/// d2lib.compileInput samples post-layout step transitions when the compiled
/// animate-duration is positive and the request animates: AnimateTweens when
/// set, otherwise a positive source interval (d2lib/d2.go:126-136).
fn board_transitions(
    animation: Option<&compiler::SourceAnimation>,
    options: &SourceLayoutOptions,
    config: Option<&compiler::DiagramConfig>,
) -> Option<d2_rs_render::BoardTransitions> {
    let duration_ms = options
        .animate_duration
        .or_else(|| config.and_then(|config| config.animate_duration))
        .filter(|duration| *duration > 0)?;
    let animated = animation
        .and_then(|animation| animation.enabled)
        .unwrap_or_else(|| {
            config
                .and_then(|config| config.animate_interval)
                .is_some_and(|interval| interval > 0)
        });
    if !animated {
        return None;
    }
    let engine = options
        .engine
        .as_deref()
        .or_else(|| config.and_then(|config| config.layout_engine.as_deref()));
    Some(d2_rs_render::BoardTransitions {
        duration_ms,
        sketch: options
            .sketch
            .or_else(|| config.and_then(|config| config.sketch))
            .unwrap_or(false),
        structural: engine.is_some_and(|engine| engine.eq_ignore_ascii_case("tala")),
        // d2lib's ink planner measures struck words with a fresh default
        // ruler (ink_transitions.go:42), not the request's custom fonts.
        custom_fonts: CustomFonts::default(),
    })
}

/// The board path of the selected render root; `*` and `.*` include children.
fn target_root_parts(target: Option<&str>) -> Result<Vec<String>, String> {
    match target {
        None | Some("") | Some("*") => Ok(Vec::new()),
        Some(target) => {
            let target = target.strip_suffix(".*").unwrap_or(target);
            d2_rs_language::parse_key(target.as_bytes())
                .ok()
                .and_then(|key| key.string_ida())
                .ok_or_else(|| format!("invalid board path {target:?}"))
        }
    }
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn sample_compile_transitions(
    target: Option<&str>,
    root: &mut TargetMetadata,
    boards: &mut [TargetBoard],
    transitions: Option<&d2_rs_render::BoardTransitions>,
    annotated: bool,
) -> Result<(), String> {
    let root_parts = target_root_parts(target)?;
    let graphs = if transitions.is_some() {
        std::iter::once((
            root_parts.clone(),
            d2_rs_render::transition_graph(&root.graph),
        ))
        .chain(boards.iter().map(|board| {
            (
                board.path_parts.clone(),
                d2_rs_render::transition_graph(&board.graph.graph),
            )
        }))
        .collect()
    } else {
        Vec::new()
    };
    sample_metadata_transitions(
        &root_parts,
        &mut root.diagram,
        boards
            .iter_mut()
            .map(|board| (board.path_parts.as_slice(), &mut board.graph.diagram))
            .collect(),
        graphs,
        transitions,
        annotated,
    )
}

/// d2lib.sampleBoardTransitions over the exported board tree. Boards are in
/// preorder with their full paths; the sampled transition fields are copied
/// back to each board's diagram (d2lib/grid_steps.go:37), the shared
/// `d2_rs_render::sampled_target_tree` sampler the CLI uses.
fn sample_metadata_transitions(
    root_parts: &[String],
    root: &mut TargetDiagramMetadata,
    boards: Vec<(&[String], &mut TargetDiagramMetadata)>,
    graphs: Vec<(
        Vec<String>,
        d2_rs_render::target::transitions::TransitionGraph,
    )>,
    transitions: Option<&d2_rs_render::BoardTransitions>,
    annotated: bool,
) -> Result<(), String> {
    // Each board's (wrapper, index) steps from the root, in the order
    // render_diagram_tree assembles the target tree.
    type Location = Vec<(String, usize)>;
    let mut locations: HashMap<&[String], Location> = HashMap::from([(&[][..], Vec::new())]);
    let mut sibling_counts: HashMap<(&[String], &str), usize> = HashMap::new();
    let mut board_locations = Vec::with_capacity(boards.len());
    for (parts, _) in &boards {
        let [parent @ .., kind, _] = &parts[..] else {
            return Err("board path has no components".to_owned());
        };
        let mut location = locations
            .get(parent)
            .cloned()
            .ok_or_else(|| format!("board {parts:?} has no parent"))?;
        let index = sibling_counts.entry((parent, kind)).or_default();
        location.push((kind.clone(), *index));
        *index += 1;
        locations.insert(parts, location.clone());
        board_locations.push(location);
    }
    let json = serde_json::to_vec(&render_diagram_tree(
        &*root,
        boards
            .iter()
            .map(|(parts, board)| (parts.to_vec(), &**board))
            .collect(),
    ))
    .map_err(|error| error.to_string())?;
    let has_nonfinite_ratio = root.has_nonfinite_content_ratio()
        || boards
            .iter()
            .any(|(_, board)| board.has_nonfinite_content_ratio());
    let mut diagram = if has_nonfinite_ratio {
        source_target_ratios::decode_diagram(&json)?
    } else {
        d2_rs_render::target::TargetDiagram::decode_json(&json)
            .map_err(|error| error.to_string())?
            .ok_or("null animation target")?
    };
    drop(json);
    if let Some(transitions) = transitions {
        sample_projected_diagram(&mut diagram, root_parts, graphs, transitions)?;
    }
    if annotated {
        diagram.align_annotation_canvas()?;
    }
    let apply = |board: &mut TargetDiagramMetadata, location: &Location| {
        let sampled = location
            .iter()
            .try_fold(&diagram, |node, (kind, index)| {
                node.wrapper_boards(kind).get(*index)?.as_ref()
            })
            .ok_or("sampled board missing")?;
        let (duration, ends, grid_motion, layout_continuity) = sampled.sampled_transition();
        board.transitions = SampledTransitions {
            is_folder_only: Some(sampled.is_folder_only()),
            frame_ends_ms: ends.to_vec(),
            grid_motion,
            layout_continuity,
        };
        if annotated {
            board.canvas = sampled.annotation_canvas_metadata();
            if let Some(caption) = sampled.annotation_root_metadata() {
                board.target_root["annotation"] = caption;
            }
        }
        match sampled
            .tween_samples()
            .map(serde_json::value::to_raw_value)
            .collect::<Result<Vec<_>, _>>()
        {
            Ok(frames) => {
                board.nonfinite_tween_ratio = false;
                board.tween = (!frames.is_empty()).then_some((duration, frames));
            }
            Err(error)
                if has_nonfinite_ratio
                    && error.to_string() == "unsupported nonfinite target float" =>
            {
                // A resampled frame still carries the ratio. Its outgoing
                // compile response will fail to marshal (d2wasm/api.go:89).
                board.nonfinite_tween_ratio = true;
            }
            Err(error) => return Err(error.to_string()),
        }
        Ok::<(), String>(())
    };
    apply(root, &Vec::new())?;
    for ((_, board), location) in boards.into_iter().zip(&board_locations) {
        apply(board, location)?;
    }
    Ok(())
}

fn sample_projected_diagram(
    diagram: &mut d2_rs_render::target::TargetDiagram,
    root_parts: &[String],
    graphs: Vec<(
        Vec<String>,
        d2_rs_render::target::transitions::TransitionGraph,
    )>,
    transitions: &d2_rs_render::BoardTransitions,
) -> Result<(), String> {
    let graph = d2_rs_render::target::transitions::TransitionGraph::tree(root_parts, graphs)
        .unwrap_or_default();
    d2_rs_render::target::transitions::sample_display_board_transitions(
        diagram,
        &graph,
        transitions,
    )
}

/// Encode a board's laid-out step-tween samples as d2target diagrams.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn tween_sample_json(
    (duration_ms, frames): &TweenLayouts,
    render_options: &RenderOptions,
    sketch: bool,
    board_name: &str,
    public: bool,
    nonfinite_tween_ratio: &mut bool,
) -> Result<(i64, Vec<Box<serde_json::value::RawValue>>), String> {
    let mut samples = Vec::with_capacity(frames.len());
    for (graph, result, labels, styles, _) in frames {
        let json = d2_rs_render::target_tween_sample_json(
            graph,
            result,
            labels,
            styles,
            render_options,
            sketch,
        )?;
        let mut sample: serde_json::Value =
            serde_json::from_slice(&json).map_err(|error| error.to_string())?;
        if let Some(fields) = sample.as_object_mut() {
            // A sample graph keeps its endpoint board's name. d2lib.Compile
            // attaches the render config to the root diagram only, and the
            // isometric stroke marker is not a d2target.Diagram field.
            fields.insert("name".to_owned(), serde_json::json!(board_name));
            fields.remove("config");
            fields.remove("explicitDefaultStrokeWidths");
            if public
                && graph
                    .nodes
                    .iter()
                    .any(|node| node.shape == d2_rs_core::ShapeKind::Cloud)
                && let Some(shapes) = fields
                    .get_mut("shapes")
                    .and_then(serde_json::Value::as_array_mut)
            {
                for (id, shape) in d2_rs_render::source_graph_object_order(graph)
                    .into_iter()
                    .zip(shapes)
                {
                    if graph.nodes[id.0 as usize].shape == d2_rs_core::ShapeKind::Cloud {
                        *nonfinite_tween_ratio |=
                            source_target_ratios::retain(shape, result, styles, id);
                    }
                }
            }
            // Diagram.LayoutContinuity of the continued sample (d2.go:276),
            // after the sample's last field.
            if graph.target_layout_continuity {
                fields.insert("layoutContinuity".to_owned(), serde_json::json!(true));
            }
        }
        samples.push(serde_json::value::to_raw_value(&sample).map_err(|error| error.to_string())?);
    }
    Ok((*duration_ms, samples))
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn target_custom_fonts(options: &SourceLayoutOptions) -> BTreeMap<&'static str, String> {
    [
        ("bold", &options.font_bold),
        ("italic", &options.font_italic),
        ("regular", &options.font_regular),
        ("semibold", &options.font_semibold),
    ]
    .into_iter()
    .filter_map(|(style, data)| data.as_ref().map(|data| (style, data.clone())))
    .collect()
}

fn target_metadata(
    (layout, tween): (SourceLayout, Option<TweenLayouts>),
    options: &SourceLayoutOptions,
    target: Option<&str>,
    context: &SourceContext,
    public: bool,
) -> Result<TargetMetadata, String> {
    let diagram =
        target_diagram_metadata(&layout, tween.as_ref(), options, target, context, public)?;
    drop(tween);
    let (graph, layout, labels, styles, config) = layout;
    let source_config = config.as_ref();
    let theme_id = options
        .theme_id
        .or_else(|| source_config.and_then(|config| config.theme_id))
        .unwrap_or(0);
    let source_graph_root = source_graph_metadata::root(&graph, &layout);
    let source_graph_theme = source_graph_metadata::theme(theme_id);
    let source_graph_data =
        source_config.map_or_else(BTreeMap::new, compiler::DiagramConfig::graph_data);
    let source_graph = source_graph_metadata::graph(
        &graph,
        &layout,
        &labels,
        &diagram.object_order,
        diagram.diagram_config.is_some(),
    )?;
    let source_render_options = options
        .public_render_options
        .as_ref()
        .map(|public_options| {
            serde_json::Value::Object(public_render_options::project(
                public_options,
                config.as_ref(),
            ))
        });
    Ok(TargetMetadata {
        graph,
        layout,
        labels,
        styles,
        config,
        diagram,
        source_graph_root,
        source_graph_theme,
        source_graph_data,
        source_graph,
        source_render_options,
        ast: None,
    })
}

impl TargetMetadata {
    fn set_ast(&mut self, ast: Box<serde_json::value::RawValue>) -> Result<(), String> {
        if ast.get().contains("\"single_quoted_string\"") {
            let formatted_ast = serde_json::from_str(ast.get())
                .map_err(|error| format!("could not decode compiled AST: {error}"))?;
            source_graph_metadata::apply_formatted_reference_spellings(
                &mut self.source_graph,
                &formatted_ast,
            );
        }
        self.ast = Some(ast);
        Ok(())
    }

    fn serialize_entries<M: serde::ser::SerializeMap>(&self, map: &mut M) -> Result<(), M::Error> {
        let graph = &self.graph;
        map.serialize_entry("nodes", &TargetNodes(self))?;
        map.serialize_entry("edges", &TargetEdges(graph))?;
        map.serialize_entry(
            "source_graph_object_indices",
            &SerializeIter(|| self.diagram.object_order.iter().map(|id| id.0)),
        )?;
        map.serialize_entry("source_graph_root", &self.source_graph_root)?;
        map.serialize_entry("source_graph_name", &self.diagram.board_name)?;
        map.serialize_entry("source_graph_theme", &self.source_graph_theme)?;
        map.serialize_entry("source_graph_data", &self.source_graph_data)?;
        map.serialize_entry("layout", self.layout.as_ref())?;
        map.serialize_entry("config", &self.config)?;
        map.serialize_entry("direction", &graph.direction)?;
        map.serialize_entry("root_sequence_diagram", &graph.root_sequence_diagram)?;
        map.serialize_entry("diagram", &self.diagram)?;
        map.serialize_entry("source_graph", &TargetSourceGraph(self))?;
        if let Some(value) = &self.source_render_options {
            map.serialize_entry("source_render_options", value)?;
        }
        if let Some(ast) = &self.ast {
            map.serialize_entry("ast", ast)?;
        }
        Ok(())
    }
}

impl serde::Serialize for TargetMetadata {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        self.serialize_entries(&mut map)?;
        map.end()
    }
}

impl serde::Serialize for TargetResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        self.root.serialize_entries(&mut map)?;
        map.serialize_entry("boards", &self.boards)?;
        if let Some(source) = &self.formatted_source {
            map.serialize_entry("formatted_source", source)?;
        }
        map.end()
    }
}

/// Serializes the sequence produced by a re-runnable iterator factory.
struct SerializeIter<F>(F);

impl<F, I> serde::Serialize for SerializeIter<F>
where
    F: Fn() -> I,
    I: IntoIterator,
    I::Item: serde::Serialize,
{
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq((self.0)())
    }
}

#[derive(serde::Serialize)]
struct TargetNodeEntry<'a> {
    target_shape: Option<&'a serde_json::value::RawValue>,
    index: usize,
    id: &'a str,
    parent: Option<u32>,
    label: Option<&'a String>,
    node: &'a d2_rs_core::Node,
    style: TargetNodeStyle<'a>,
}

struct TargetNodes<'a>(&'a TargetMetadata);

struct TargetNodeStyle<'a>(Option<&'a compiler::SourceNodeStyle>);

impl serde::Serialize for TargetNodeStyle<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(style) = self.0 {
            style.serialize(serializer)
        } else {
            serialize_default_node_style(serializer)
        }
    }
}

// A graph without a retained style still has the default style on the wire.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn serialize_default_node_style<S: serde::Serializer>(serializer: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&compiler::SourceNodeStyle::default(), serializer)
}

impl serde::Serialize for TargetNodes<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let metadata = self.0;
        #[cfg(debug_assertions)]
        let default_style = compiler::SourceNodeStyle::default();
        serializer.collect_seq(
            metadata
                .graph
                .nodes
                .iter()
                .enumerate()
                .map(|(index, node)| {
                    let id = d2_rs_core::NodeId(index as u32);
                    let style = TargetNodeStyle(metadata.styles.get(&id));
                    #[cfg(debug_assertions)]
                    debug_assert_eq!(
                        serde_json::to_vec(style.0.unwrap_or(&default_style)).unwrap(),
                        serde_json::to_vec(&style).unwrap(),
                    );
                    let target_shape_index = metadata
                        .diagram
                        .sequence_shape_indices
                        .as_ref()
                        .map_or(Some(index), |indices| indices[index]);
                    TargetNodeEntry {
                        target_shape: target_shape_index
                            .map(|index| metadata.diagram.node_shapes[index].as_ref()),
                        index,
                        id: &node.external_id,
                        parent: node.parent.map(|parent| parent.0),
                        label: metadata.labels.get(&id),
                        node,
                        style,
                    }
                }),
        )
    }
}

#[derive(serde::Serialize)]
struct TargetEdgeEntry<'a> {
    index: usize,
    source_index: Option<usize>,
    abs_id: Option<String>,
    source: u32,
    target: u32,
    arrows: d2_rs_core::EdgeArrows,
    arrowheads: std::borrow::Cow<'a, d2_rs_core::EdgeArrowheads>,
    label: Option<&'a d2_rs_core::EdgeLabel>,
    style: TargetEdgeStyle<'a>,
    link: Option<&'a String>,
    tooltip: Option<&'a String>,
    icon: Option<&'a String>,
    icon_position: Option<&'a d2_rs_core::LabelPosition>,
    table_columns: d2_rs_core::EdgeTableColumns,
    is_curve: bool,
}

struct TargetEdges<'a>(&'a Graph);

struct TargetEdgeStyle<'a>(Option<&'a d2_rs_core::EdgeStyle>);

impl serde::Serialize for TargetEdgeStyle<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(style) = self.0 {
            style.serialize(serializer)
        } else {
            serialize_default_edge_style(serializer)
        }
    }
}

// Legacy graph records can have fewer style entries than edges.
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn serialize_default_edge_style<S: serde::Serializer>(serializer: S) -> Result<S::Ok, S::Error> {
    serde::Serialize::serialize(&d2_rs_core::EdgeStyle::default(), serializer)
}

impl serde::Serialize for TargetEdges<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use std::borrow::Cow;
        let graph = self.0;
        fn present<T>(values: &[Option<T>], index: usize) -> Option<&T> {
            values.get(index).and_then(Option::as_ref)
        }
        serializer.collect_seq(graph.edges.iter().enumerate().map(|(index, edge)| {
            let id = d2_rs_core::EdgeId(index as u32);
            let entry = TargetEdgeEntry {
                index,
                source_index: graph.edge_index(id),
                abs_id: d2_rs_core::edge_abs_id(graph, id),
                source: edge.source.0,
                target: edge.target.0,
                arrows: graph.edge_arrows.get(index).copied().unwrap_or_default(),
                arrowheads: graph
                    .edge_arrowheads
                    .get(index)
                    .map_or_else(|| Cow::Owned(Default::default()), Cow::Borrowed),
                label: present(&graph.edge_labels, index),
                style: TargetEdgeStyle(graph.edge_styles.get(index)),
                link: present(&graph.edge_links, index),
                tooltip: present(&graph.edge_tooltips, index),
                icon: present(&graph.edge_icons, index),
                icon_position: present(&graph.edge_icon_positions, index),
                table_columns: graph
                    .edge_table_columns
                    .get(index)
                    .copied()
                    .unwrap_or_default(),
                is_curve: graph.edge_is_curves.get(index).copied().unwrap_or(false),
            };
            #[cfg(debug_assertions)]
            {
                let previous = graph
                    .edge_styles
                    .get(index)
                    .map_or_else(|| Cow::Owned(Default::default()), Cow::Borrowed);
                debug_assert_eq!(
                    serde_json::to_vec(previous.as_ref()).unwrap(),
                    serde_json::to_vec(&entry.style).unwrap()
                );
            }
            entry
        }))
    }
}

impl serde::Serialize for TargetDiagramMetadata {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        self.serialize_fields(&mut map)?;
        map.end()
    }
}

impl TargetDiagramMetadata {
    fn has_nonfinite_content_ratio(&self) -> bool {
        self.nonfinite_shape_ratio || self.nonfinite_tween_ratio
    }

    fn serialize_fields<M: serde::ser::SerializeMap>(&self, map: &mut M) -> Result<(), M::Error> {
        map.serialize_entry("name", &self.board_name)?;
        map.serialize_entry(
            "isFolderOnly",
            &self
                .transitions
                .is_folder_only
                .unwrap_or(self.is_folder_only),
        )?;
        map.serialize_entry("fontFamily", self.font_family)?;
        map.serialize_entry("monoFontFamily", "SourceCodePro")?;
        map.serialize_entry("root", &self.target_root)?;
        map.serialize_entry("connections", &self.target_connections)?;
        if self.sequence_shape_indices.is_some() {
            map.serialize_entry("shapes", &self.node_shapes)?;
        } else {
            map.serialize_entry(
                "shapes",
                &SerializeIter(|| {
                    self.object_order
                        .iter()
                        .map(|id| &self.node_shapes[id.0 as usize])
                }),
            )?;
        }
        if let Some(legend) = &self.legend {
            map.serialize_entry("legend", legend)?;
        }
        if let Some((duration_ms, frames)) = &self.tween {
            map.serialize_entry("tweenFrames", frames)?;
            map.serialize_entry("tweenDurationMS", duration_ms)?;
        }
        if !self.transitions.frame_ends_ms.is_empty() {
            map.serialize_entry("tweenFrameEndsMS", &self.transitions.frame_ends_ms)?;
        }
        if self.transitions.grid_motion {
            map.serialize_entry("gridMotion", &true)?;
        }
        if let Some(canvas) = &self.canvas {
            map.serialize_entry("canvas", canvas)?;
        }
        // Set by TALA's board continuation (compileBoard). The transition
        // sampler starts from that flag and then owns it: a scenario whose
        // parent is no longer on screen loses it (d2lib/grid_steps.go:68-85).
        let layout_continuity = match self.transitions.is_folder_only {
            Some(_) => self.transitions.layout_continuity,
            None => self.layout_continuity,
        };
        if layout_continuity {
            map.serialize_entry("layoutContinuity", &true)?;
        }
        if let Some(config) = &self.diagram_config {
            map.serialize_entry("config", config)?;
        }
        if !self.custom_fonts.is_empty() {
            map.serialize_entry("customFonts", &self.custom_fonts)?;
        }
        Ok(())
    }
}

struct TargetSourceGraph<'a>(&'a TargetMetadata);

impl serde::Serialize for TargetSourceGraph<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let metadata = self.0;
        let parts = &metadata.source_graph;
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("name", &metadata.diagram.board_name)?;
        map.serialize_entry("isFolderOnly", &metadata.diagram.is_folder_only)?;
        map.serialize_entry("ast", &metadata.ast)?;
        map.serialize_entry("root", &metadata.source_graph_root)?;
        map.serialize_entry("objects", &parts.objects)?;
        map.serialize_entry("edges", &parts.edges)?;
        if let Some(legend) = &parts.legend {
            map.serialize_entry("legend", legend)?;
        }
        if let Some(theme) = &metadata.source_graph_theme {
            map.serialize_entry("theme", theme)?;
        }
        if !metadata.source_graph_data.is_empty() {
            map.serialize_entry("data", &metadata.source_graph_data)?;
        }
        map.end()
    }
}

fn parse_source_map(
    source: &str,
    path: &str,
    utf16_positions: bool,
) -> Result<d2_rs_core::ast::Map, String> {
    parse_source_map_typed(source, path, utf16_positions).map_err(|error| error.to_string())
}

fn parse_source_map_typed(
    source: &str,
    path: &str,
    utf16_positions: bool,
) -> Result<d2_rs_core::ast::Map, SourceCompileError> {
    let parsed = parse(
        path.to_owned(),
        source.as_bytes(),
        Some(ParseOptions {
            utf16_positions,
            errors: None,
        }),
    );
    if let Some(error) = parsed.error {
        return Err(error.into());
    }
    Ok(parsed.map)
}

fn source_path(path: Option<&str>, has_files: bool) -> String {
    path.map_or_else(
        || {
            if has_files {
                "index".to_owned()
            } else {
                "-".to_owned()
            }
        },
        ToOwned::to_owned,
    )
}

fn source_import_opener(files: &HashMap<String, String>) -> Option<compiler::ImportOpener> {
    // d2wasm uses lib/memfs; an empty virtual FS still supports failed opens.
    Some(memory_import_opener(files))
}

fn parse_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<SourceOptions>(options_json, SourceOptions::default)?;
    let path = source_path(options.path.as_deref(), !options.files.is_empty());
    let map = parse_source_map(source, &path, options.utf16_positions)?;
    serde_json::to_string(&map).map_err(|error| format!("could not encode AST: {error}"))
}

fn format_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<SourceOptions>(options_json, SourceOptions::default)?;
    let path = source_path(options.path.as_deref(), !options.files.is_empty());
    let map = parse_source_map(source, &path, options.utf16_positions)?;
    String::from_utf8(d2_rs_language::format::format(&Child::Map(Shared::new(
        map,
    ))))
    .map_err(|error| format!("formatter returned invalid UTF-8: {error}"))
}

fn layout_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let (_, result, _, _, _) = source_layout_impl(source, options_json)?;
    serde_json::to_string(result.as_ref())
        .map_err(|error| format!("could not encode source layout result: {error}"))
}

fn layout_d2_source_with_cancellation_impl(
    source: &str,
    options_json: &str,
    token: &CancellationToken,
) -> Result<String, String> {
    let (_, result, _, _, _) =
        source_layout_impl_with_cancellation(source, options_json, Some(token))?;
    serde_json::to_string(result.as_ref())
        .map_err(|error| format!("could not encode source layout result: {error}"))
}

type SourceLayout = (
    Rc<Graph>,
    Rc<d2_rs_tala::LayoutResult>,
    BTreeMap<d2_rs_core::NodeId, String>,
    BTreeMap<d2_rs_core::NodeId, compiler::SourceNodeStyle>,
    Option<compiler::DiagramConfig>,
);

fn source_layout_impl(source: &str, options_json: &str) -> Result<SourceLayout, String> {
    source_layout_impl_with_cancellation(source, options_json, None)
}

fn source_layout_impl_with_cancellation(
    source: &str,
    options_json: &str,
    cancellation: Option<&CancellationToken>,
) -> Result<SourceLayout, String> {
    source_layout_typed(source, options_json, cancellation).map_err(|error| error.to_string())
}

fn source_layout_typed(
    source: &str,
    options_json: &str,
    cancellation: Option<&CancellationToken>,
) -> Result<SourceLayout, SourceCompileError> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    let context = compile_source_context_typed(source, &options)?;
    layout_source_board(
        &context,
        &options,
        options.target.as_deref(),
        cancellation,
        SourceLayoutMode::Native,
        true,
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SourceLayoutMode {
    Native,
    PublicCompile,
    PublicSvg,
}

fn layout_source_board(
    context: &SourceContext,
    options: &SourceLayoutOptions,
    target: Option<&str>,
    cancellation: Option<&CancellationToken>,
    mode: SourceLayoutMode,
    validate_root_for_target: bool,
) -> Result<SourceLayout, SourceCompileError> {
    let (config, graph_root) = resolve_source_board(context, target, validate_root_for_target)?;
    layout_board_node(&context.0, config, graph_root, options, cancellation, mode)
}

/// The root config and the board node a target names, after the checks
/// d2lib makes before it compiles the requested board.
fn resolve_source_board(
    (compiler, root): &SourceContext,
    target: Option<&str>,
    validate_root_for_target: bool,
) -> Result<(Option<compiler::DiagramConfig>, d2_rs_core::ir::NodeId), SourceCompileError> {
    let root = *root;
    if !compiler.errors.is_empty() {
        return Err(SourceCompileError::Diagnostics(Some(
            compiler.errors.clone(),
        )));
    }
    let config = compiler::extract_config_checked(compiler, root)
        .map_err(|errors| SourceCompileError::Diagnostics(Some(errors)))?;
    let graph_root = match target {
        None | Some("") | Some("*") => root,
        Some(target) => {
            let target = target.strip_suffix(".*").unwrap_or(target);
            compiler::resolve_board_target(compiler, root, target)
                .map_err(|error| error.to_string())?
        }
    };
    if graph_root != root && validate_root_for_target {
        // d2lib compiles every board before selecting the requested target.
        let used = compiler.variable_expansion_usage().1;
        compiler::board_is_renderable(compiler, root).map_err(SourceCompileError::from)?;
        compiler.restore_variable_expansion_used(used);
    }
    Ok((config, graph_root))
}

/// A board's laid-out step-tween samples and their duration.
type TweenLayouts = (i64, Vec<SourceLayout>);
type LaidOutBoard = (SourceLayout, Option<TweenLayouts>);

/// A laid-out board kept for the boards that follow it. The graph and layout
/// are shared with the request's export path.
type BoardGeometry = (
    Rc<Graph>,
    Rc<d2_rs_tala::LayoutResult>,
    d2_rs_layout::layout_reuse::LayoutSignature,
);

/// The board another board replays when their signatures are equal: its
/// graph, its layout and, when already computed, its signature.
type ReuseSource<'a> = (
    &'a Graph,
    &'a d2_rs_tala::LayoutResult,
    Option<&'a d2_rs_layout::layout_reuse::LayoutSignature>,
);

/// d2lib `LayoutReuse` (`d2lib/d2.go:196-306`, `d2lib/layout_reuse.go`),
/// which d2wasm sets for every compile (`d2js/d2wasm/functions.go:292`).
///
/// Under the exact `dagre` or `elk` spelling, a board whose layout inputs
/// equal those of the board it follows replays that board's geometry
/// instead of laying out again. A scenario and the first step follow their
/// parent board, a later step follows the previous step, and layers follow
/// nothing. A board's first step-tween sample follows the board's
/// predecessor, each later sample the sample before it, and a board with
/// samples follows its last sample.
struct LayoutReuse {
    engine: Option<&'static str>,
    /// The board each scenario and step follows.
    predecessors: HashMap<d2_rs_core::ir::NodeId, d2_rs_core::ir::NodeId>,
    /// The boards some board follows.
    followed: std::collections::HashSet<d2_rs_core::ir::NodeId>,
    /// Their geometry, or `None` when it cannot be replayed.
    retained: HashMap<d2_rs_core::ir::NodeId, Option<BoardGeometry>>,
}

impl LayoutReuse {
    fn new(
        (compiler, root): &SourceContext,
        config: Option<&compiler::DiagramConfig>,
        options: &SourceLayoutOptions,
        output_targets: Option<&[BoardTarget]>,
    ) -> Self {
        debug_assert_eq!(
            config,
            compiler::extract_config_checked(compiler, *root)
                .ok()
                .flatten()
                .as_ref()
        );
        // supportsLayoutReuse compares CompileOptions.Layout, which
        // applyDefaults sets to "dagre" when nothing names an engine.
        let engine = match configured_layout_engine(options, config).unwrap_or("dagre") {
            "dagre" => Some("dagre"),
            "elk" => Some("elk"),
            _ => None,
        };
        let predecessors = if engine.is_some() {
            match output_targets {
                Some(targets) => {
                    debug_assert_eq!(targets, compiler::board_targets(compiler, *root));
                    board_predecessors(targets, *root)
                }
                // Single-target compilation still needs the complete tree to
                // find the board's predecessors.
                None => board_predecessors(&compiler::board_targets(compiler, *root), *root),
            }
        } else {
            HashMap::new()
        };
        let followed = predecessors.values().copied().collect();
        Self {
            engine,
            predecessors,
            followed,
            retained: HashMap::new(),
        }
    }

    /// The geometry of the board `board` follows. A board this traversal has
    /// not laid out yet (the predecessors of a single requested target) is
    /// laid out here; if that fails, the board only forgoes reuse.
    fn predecessor(
        &mut self,
        context: &SourceContext,
        config: &Option<compiler::DiagramConfig>,
        options: &SourceLayoutOptions,
        mode: SourceLayoutMode,
        board: d2_rs_core::ir::NodeId,
    ) -> Option<&BoardGeometry> {
        self.engine?;
        let previous = *self.predecessors.get(&board)?;
        if !self.retained.contains_key(&previous) {
            let compiler = &context.0;
            let used = compiler.variable_expansion_usage().1;
            let _ =
                layout_board_chain(context, config.clone(), previous, options, None, mode, self);
            compiler.restore_variable_expansion_used(used);
            self.retained.entry(previous).or_insert(None);
        }
        self.retained.get(&previous)?.as_ref()
    }

    /// Keeps a laid-out board that a later board follows. `signature` is
    /// the board's signature if laying it out already computed it.
    fn retain(
        &mut self,
        board: d2_rs_core::ir::NodeId,
        layout: &SourceLayout,
        signature: Option<d2_rs_layout::layout_reuse::LayoutSignature>,
    ) {
        let Some(engine) = self.engine else {
            return;
        };
        if self.followed.contains(&board) && !self.retained.contains_key(&board) {
            let geometry = signature
                .or_else(|| d2_rs_layout::layout_reuse::LayoutSignature::of(&layout.0, engine))
                .map(|signature| (Rc::clone(&layout.0), Rc::clone(&layout.1), signature));
            self.retained.insert(board, geometry);
        }
    }
}

/// Go resolves the document config before compiling any board (d2lib/d2.go:104-125).
fn layout_initial_board_chain(
    context: &SourceContext,
    options: &SourceLayoutOptions,
    target: Option<&str>,
    mode: SourceLayoutMode,
    output_targets: Option<&[BoardTarget]>,
) -> Result<(LaidOutBoard, LayoutReuse), SourceCompileError> {
    let (config, graph_root) = resolve_source_board(context, target, true)?;
    let mut reuse = LayoutReuse::new(context, config.as_ref(), options, output_targets);
    let layout = layout_board_chain(context, config, graph_root, options, None, mode, &mut reuse);
    #[cfg(target_arch = "wasm32")]
    if mode == SourceLayoutMode::PublicCompile
        || (mode == SourceLayoutMode::PublicSvg && layout.is_err())
    {
        let errors = match &layout {
            Err(SourceCompileError::Diagnostics(Some(errors))) => errors.as_slice(),
            _ => &[],
        };
        emit_compile_warnings(&context.0, errors);
    }
    Ok((layout?, reuse))
}

/// The board each scenario and step follows under d2lib's traversal
/// (`d2lib/d2.go:289-304`): a scenario and the first step follow their
/// parent, a later step the previous step. Layers and the root follow
/// nothing. `targets` is `board_targets`' preorder, where each step comes
/// after the steps before it.
fn board_predecessors(
    targets: &[BoardTarget],
    root: d2_rs_core::ir::NodeId,
) -> HashMap<d2_rs_core::ir::NodeId, d2_rs_core::ir::NodeId> {
    if targets.is_empty() {
        return HashMap::new();
    }
    collect_board_predecessors(targets, root)
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn collect_board_predecessors(
    targets: &[BoardTarget],
    root: d2_rs_core::ir::NodeId,
) -> HashMap<d2_rs_core::ir::NodeId, d2_rs_core::ir::NodeId> {
    let boards: HashMap<&str, d2_rs_core::ir::NodeId> = targets
        .iter()
        .map(|(path, node)| (path.as_str(), *node))
        .chain(std::iter::once(("", root)))
        .collect();
    let mut last_steps = HashMap::<&str, d2_rs_core::ir::NodeId>::new();
    let mut predecessors = HashMap::new();
    for (path, node) in targets {
        let Some((parent, kind, _)) = split_board_path(path) else {
            continue;
        };
        let previous = if kind.eq_ignore_ascii_case("scenarios") {
            boards.get(parent).copied()
        } else if kind.eq_ignore_ascii_case("steps") {
            last_steps
                .insert(parent, *node)
                .or_else(|| boards.get(parent).copied())
        } else {
            None
        };
        if let Some(previous) = previous {
            predecessors.insert(*node, previous);
        }
    }
    predecessors
}

/// `parent.kind.name` (or `kind.name` under the root), splitting on dots
/// outside quotes.
fn split_board_path(path: &str) -> Option<(&str, &str, &str)> {
    let mut dots = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in path.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, ch) {
            (_, '\\') => escaped = true,
            (None, '"' | '\'') => quote = Some(ch),
            (Some(open), _) if ch == open => quote = None,
            (None, '.') => dots.push(index),
            _ => {}
        }
    }
    let (&last, rest) = dots.split_last()?;
    let kind_start = rest.last().map_or(0, |dot| dot + 1);
    let parent = rest.last().map_or("", |dot| &path[..*dot]);
    Some((parent, &path[kind_start..last], &path[last + 1..]))
}

/// Lay out a target board and its step-tween samples on the layout-reuse
/// chain (d2lib compileBoard, d2lib/d2.go:196-267).
fn layout_source_board_chain(
    context: &SourceContext,
    options: &SourceLayoutOptions,
    target: Option<&str>,
    mode: SourceLayoutMode,
    validate_root_for_target: bool,
    reuse: &mut LayoutReuse,
) -> Result<LaidOutBoard, SourceCompileError> {
    let (config, graph_root) = resolve_source_board(context, target, validate_root_for_target)?;
    layout_board_chain(context, config, graph_root, options, None, mode, reuse)
}

fn layout_board_chain(
    context: &SourceContext,
    config: Option<compiler::DiagramConfig>,
    graph_root: d2_rs_core::ir::NodeId,
    options: &SourceLayoutOptions,
    cancellation: Option<&CancellationToken>,
    mode: SourceLayoutMode,
    reuse: &mut LayoutReuse,
) -> Result<LaidOutBoard, SourceCompileError> {
    let compiler = &context.0;
    let engine = reuse.engine;
    let board = lower_board_node(compiler, config.as_ref(), graph_root, options, mode)?;
    // Lay out each incoming step sample the compiler recorded for this
    // board before the board itself, as d2lib.compileBoard does
    // (d2lib/d2.go:199-210).
    let (tween, last_signature) = if compiler.has_step_tweens()
        && let Some(step_tween) = compiler.step_tween(graph_root)
    {
        let (frames, last_signature) = layout_tween_samples(
            context, &config, graph_root, options, mode, reuse, step_tween,
        )?;
        (Some((step_tween.duration_ms, frames)), last_signature)
    } else {
        (None, None)
    };
    let source = match tween.as_ref().and_then(|(_, frames)| frames.last()) {
        Some(last) => Some((last.0.as_ref(), last.1.as_ref(), last_signature.as_ref())),
        None => reuse
            .predecessor(context, &config, options, mode, graph_root)
            .map(|(graph, result, signature)| (graph.as_ref(), result.as_ref(), Some(signature))),
    };
    let (layout, signature) =
        finish_board_node(board, config, options, cancellation, engine.zip(source))?;
    reuse.retain(graph_root, &layout, signature);
    Ok((layout, tween))
}

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn layout_tween_samples(
    context: &SourceContext,
    config: &Option<compiler::DiagramConfig>,
    graph_root: d2_rs_core::ir::NodeId,
    options: &SourceLayoutOptions,
    mode: SourceLayoutMode,
    reuse: &mut LayoutReuse,
    step_tween: &compiler::StepTween,
) -> Result<
    (
        Vec<SourceLayout>,
        Option<d2_rs_layout::layout_reuse::LayoutSignature>,
    ),
    SourceCompileError,
> {
    let compiler = &context.0;
    let engine = reuse.engine;
    let mut last_signature = None;
    // Go expands each sample once while compiling the IR. Lowering a
    // sample here re-reads shared substitutions, so give each sample the
    // budget its endpoint board had, as layout_child_boards does for
    // every board.
    let used = compiler.variable_expansion_usage().1;
    let mut frames: Vec<SourceLayout> = Vec::with_capacity(step_tween.frames.len());
    for frame in &step_tween.frames {
        compiler.restore_variable_expansion_used(used);
        let lowered = lower_board_node(compiler, config.as_ref(), *frame, options, mode)?;
        let source = match frames.last() {
            Some(previous) => Some((
                previous.0.as_ref(),
                previous.1.as_ref(),
                last_signature.as_ref(),
            )),
            None => reuse
                .predecessor(context, config, options, mode, graph_root)
                .map(|(graph, result, signature)| {
                    (graph.as_ref(), result.as_ref(), Some(signature))
                }),
        };
        let (sample, signature) =
            finish_board_node(lowered, config.clone(), options, None, engine.zip(source))?;
        frames.push(sample);
        last_signature = signature;
    }
    compiler.restore_variable_expansion_used(used);
    Ok((frames, last_signature))
}

/// The layout engine a request names: an explicit API option, then root
/// `vars.d2-config.layout-engine` (d2lib.applyConfigs/applyDefaults). D2.js
/// substitutes ELK for ASCII before it consults source config.
fn configured_layout_engine<'a>(
    options: &'a SourceLayoutOptions,
    config: Option<&'a compiler::DiagramConfig>,
) -> Option<&'a str> {
    let config_engine = config.and_then(|config| config.layout_engine.as_deref());
    let requested_engine = options.engine.as_deref();
    if options.ascii && matches!(requested_engine, None | Some("dagre")) {
        Some("elk")
    } else {
        requested_engine.or(config_engine)
    }
}

/// Lay out one compiled board, an endpoint or a tween sample, with the
/// document root's config.
fn layout_board_node(
    compiler: &compiler::Compiler,
    config: Option<compiler::DiagramConfig>,
    graph_root: d2_rs_core::ir::NodeId,
    options: &SourceLayoutOptions,
    cancellation: Option<&CancellationToken>,
    mode: SourceLayoutMode,
) -> Result<SourceLayout, SourceCompileError> {
    let lowered = lower_board_node(compiler, config.as_ref(), graph_root, options, mode)?;
    finish_board_node(lowered, config, options, cancellation, None).map(|(layout, _)| layout)
}

/// A board lowered and measured for layout, with its resolved engine.
struct LoweredBoard {
    graph: Graph,
    labels: BTreeMap<d2_rs_core::NodeId, String>,
    styles: BTreeMap<d2_rs_core::NodeId, compiler::SourceNodeStyle>,
    engine: EngineKind,
}

fn lower_board_node(
    compiler: &compiler::Compiler,
    config: Option<&compiler::DiagramConfig>,
    graph_root: d2_rs_core::ir::NodeId,
    options: &SourceLayoutOptions,
    mode: SourceLayoutMode,
) -> Result<LoweredBoard, SourceCompileError> {
    let effective_theme_id = options
        .theme_id
        .or_else(|| config.and_then(|config| config.theme_id));
    let palette = effective_theme_id.and_then(d2_rs_core::theme::palette);
    // d2lib.compileBoard applies the light theme before measuring or laying out the graph.
    if mode != SourceLayoutMode::Native
        && let Some(theme_id) = effective_theme_id.filter(|_| palette.is_none())
    {
        return Err(format!("theme {theme_id} not found").into());
    }
    let caps_lock = palette.is_some_and(|palette| palette.special_rules.caps_lock);
    let hand_drawn = options
        .sketch
        .or_else(|| config.and_then(|config| config.sketch))
        .unwrap_or(false);
    let theme_mono = palette.is_some_and(|palette| palette.special_rules.mono);
    let measurer = WasmFontGraphMeasurer::from_options_with_sketch(options, hand_drawn)?;
    // Match d2lib.applyConfigs/applyDefaults: an explicit API option wins,
    // then root vars.d2-config.layout-engine, then the v0.9.0 Dagre default.
    let configured_engine = configured_layout_engine(options, config);
    // SVG needs the measured graph and style records. Keep TALA's auxiliary
    // graph data, which its routing and placement refinements also read.
    let lower_graph = if mode == SourceLayoutMode::PublicSvg && configured_engine != Some("tala") {
        compiler::lower_render_graph_with_measurer
    } else {
        compiler::lower_graph_with_measurer_and_labels_theme_options
    };
    let (mut graph, labels, styles) =
        lower_graph(compiler, graph_root, &measurer, caps_lock, theme_mono)
            .map_err(SourceCompileError::from)?;
    graph.target_theme_id = effective_theme_id;
    let engine = if mode != SourceLayoutMode::Native {
        // d2lib.compileBoard only calls the d2wasm resolver for nonempty
        // Graph.Objects, after graph validation and SetDimensions.
        if graph.nodes.is_empty() {
            EngineKind::Dagre
        } else {
            match configured_engine.unwrap_or("dagre") {
                "dagre" => EngineKind::Dagre,
                "elk" => EngineKind::Elk,
                "tala" => EngineKind::Tala,
                engine => return Err(format!("layout option '{engine}' not recognized").into()),
            }
        }
    } else {
        configured_engine
            .map(EngineKind::from_str)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or(EngineKind::Dagre)
    };
    // Preserve invalid data until a core TALA invocation, including nested
    // scopes. Specialized layouts and other engines never consume it.
    if engine == EngineKind::Tala {
        graph.tala_seed_data = config.and_then(|config| config.tala_seeds().transpose());
    }
    Ok(LoweredBoard {
        graph,
        labels,
        styles,
        engine,
    })
}

/// Lay out a lowered board, or replay `reuse`'s geometry under its engine
/// spelling when the two boards' layout inputs are equal
/// (layoutGeometry.apply, d2lib/d2.go:225-255). Also returns the board's
/// layout signature when the comparison computed it.
fn finish_board_node(
    LoweredBoard {
        graph,
        labels,
        styles,
        engine,
    }: LoweredBoard,
    config: Option<compiler::DiagramConfig>,
    options: &SourceLayoutOptions,
    cancellation: Option<&CancellationToken>,
    reuse: Option<(&str, ReuseSource<'_>)>,
) -> Result<
    (
        SourceLayout,
        Option<d2_rs_layout::layout_reuse::LayoutSignature>,
    ),
    SourceCompileError,
> {
    use d2_rs_layout::layout_reuse::{LayoutSignature, replay};
    // d2lib replays only while the context is live (d2.go:238-240), so a
    // cancelled compile still reaches the layout's error path.
    let reuse = reuse.filter(|_| !cancellation.is_some_and(CancellationToken::is_cancelled));
    let signature = reuse.and_then(|(reuse_engine, _)| LayoutSignature::of(&graph, reuse_engine));
    let replayed = reuse.zip(signature.as_ref()).and_then(
        |((reuse_engine, (source_graph, source, source_signature)), current)| {
            let equal = match source_signature {
                Some(source_signature) => source_signature == current,
                None => LayoutSignature::of(source_graph, reuse_engine).as_ref() == Some(current),
            };
            equal
                .then(|| {
                    let result = replay(source_graph, source, &graph);
                    #[cfg(debug_assertions)]
                    {
                        let cloned = replay(&source_graph.clone(), &source.clone(), &graph);
                        debug_assert_eq!(
                            serde_json::to_vec(&result).unwrap(),
                            serde_json::to_vec(&cloned).unwrap()
                        );
                    }
                    result
                })
                .flatten()
        },
    );
    let result = match replayed {
        Some(result) => result,
        None => {
            let seeds = options
                .seeds
                .clone()
                .unwrap_or_else(|| D2Options::default().seeds);
            LayoutDispatcher
                .layout_compiled_with_cancellation(
                    &graph,
                    engine,
                    &LayoutOptions {
                        seeds,
                        max_concurrency: options.max_concurrency,
                    },
                    cancellation,
                )
                .map_err(|error| error.to_string())?
        }
    };
    Ok((
        (Rc::new(graph), Rc::new(result), labels, styles, config),
        signature,
    ))
}

fn render_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    let multi_target = options
        .target
        .as_deref()
        .is_some_and(|target| target == "*" || target.ends_with(".*"));
    if !multi_target {
        return render_single_board_svg_impl(source, options_json);
    }

    let target = options.target.as_deref().unwrap_or("*");
    let Some(interval_ms) = options.animate_interval.filter(|interval| *interval > 0) else {
        return Err(format!(
            "target '{target}' only supported for animated SVGs"
        ));
    };
    if options.ascii {
        return Err(if target == "*" {
            "ASCII rendering does not support multi-board animation".to_owned()
        } else {
            "ASCII rendering does not support multi-board targets".to_owned()
        });
    }

    // d2animate.renderBoards emits the selected board first, followed by
    // descendants in source order. The root is the selected board for `*`;
    // a `foo.*` target selects foo and only its descendants.
    let base_target = if target == "*" {
        None
    } else {
        Some(target.strip_suffix(".*").unwrap_or(target))
    };
    let mut board_targets = Vec::new();
    board_targets.push(base_target.map(ToOwned::to_owned));
    let base_parts = base_target
        .map(|target| {
            d2_rs_language::parse_key(target.as_bytes())
                .map_err(|e| compiler::BoardTargetError::InvalidKey(e.to_string()).to_string())?
                .string_ida()
                .ok_or_else(|| "board target has no components".to_owned())
        })
        .transpose()?;
    for path in source_board_targets(source, &options)? {
        let include = match &base_parts {
            None => true,
            Some(base) => d2_rs_language::parse_key(path.as_bytes())
                .ok()
                .and_then(|key| key.string_ida())
                .is_some_and(|parts| parts.len() > base.len() && parts.starts_with(base)),
        };
        if include {
            board_targets.push(Some(path));
        }
    }

    let mut child_options: serde_json::Value = if options_json.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(options_json)
            .map_err(|error| format!("invalid source options JSON: {error}"))?
    };
    let child_options = child_options
        .as_object_mut()
        .ok_or_else(|| "source options must be a JSON object".to_owned())?;
    let mut frames = Vec::with_capacity(board_targets.len());
    let mut root_render_options = None;
    for board_target in board_targets {
        match &board_target {
            Some(path) => {
                child_options.insert("target".to_owned(), serde_json::Value::String(path.clone()));
            }
            None => {
                child_options.remove("target");
            }
        }
        let board_options = serde_json::to_string(child_options)
            .map_err(|error| format!("could not encode board render options: {error}"))?;
        let board = prepare_source_board(source, &board_options)?;
        root_render_options.get_or_insert((board.render_options, board.sketch));
        frames.push((
            board_target.unwrap_or_default(),
            board.target_json,
            !board.is_folder_only,
        ));
    }
    let tree = d2_rs_render::target_diagram_tree_json(base_target.unwrap_or(""), &frames)?;
    let diagram = d2_rs_render::target::TargetDiagram::decode_json(&tree)
        .map_err(|error| error.to_string())?
        .ok_or("missing target diagram")?;
    let (render_options, sketch) = root_render_options.ok_or("missing root board")?;
    let output = diagram.render_d2svg_with_progress(
        &render_options,
        sketch,
        options.no_xml_tag,
        interval_ms,
        true,
        options.animate_progress,
    )?;
    String::from_utf8(output).map_err(|error| error.to_string())
}

struct PreparedBoard {
    ascii: Option<String>,
    target_json: Vec<u8>,
    render_options: RenderOptions,
    sketch: bool,
    is_folder_only: bool,
}

fn render_single_board_svg_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    let board = prepare_source_board(source, options_json)?;
    if let Some(ascii) = board.ascii {
        return Ok(ascii);
    }
    let diagram = d2_rs_render::target::TargetDiagram::decode_json(&board.target_json)
        .map_err(|error| error.to_string())?
        .ok_or("missing target diagram")?;
    let output = diagram.render_d2svg_with_progress(
        &board.render_options,
        board.sketch,
        options.no_xml_tag,
        options.animate_interval.unwrap_or(0),
        false,
        options.animate_progress,
    )?;
    String::from_utf8(output).map_err(|error| error.to_string())
}

fn prepare_source_board(source: &str, options_json: &str) -> Result<PreparedBoard, String> {
    let options = parse_options::<SourceLayoutOptions>(options_json, SourceLayoutOptions::default)?;
    let (graph, result, labels, styles, source_config) = source_layout_impl(source, options_json)?;
    let source_config = source_config.unwrap_or_default();
    if options.ascii {
        let ascii_options = RenderOptions {
            ascii_mode: options.ascii_mode.clone(),
            scale: options.scale,
            theme_id: options.theme_id.or(source_config.theme_id),
            ..Default::default()
        };
        let output = String::from_utf8(
            render_ascii_with_options(
                &graph,
                &result,
                &labels,
                &styles,
                &ascii_options,
                options.sketch.or(source_config.sketch).unwrap_or(false),
            )
            .map_err(|error| format!("ASCII rendering failed: {error}"))?,
        )
        .map_err(|error| format!("ASCII rendering returned invalid UTF-8: {error}"))?;
        return Ok(PreparedBoard {
            ascii: Some(output),
            target_json: Vec::new(),
            render_options: RenderOptions::default(),
            sketch: false,
            is_folder_only: graph.nodes.is_empty(),
        });
    }
    let pad = options
        .pad
        .or_else(|| source_config.pad.map(|value| value as f64))
        .unwrap_or(RenderOptions::default().pad);
    let scale = options.scale;
    let (target_root_label, include_config_in_hash) = source_board_hash_metadata(source, &options)?;
    let theme_id = options.theme_id.or(source_config.theme_id);
    let dark_theme_id = options.dark_theme_id.or(source_config.dark_theme_id);
    let center = options.center.or(source_config.center).unwrap_or(false);
    let sketch = options.sketch.or(source_config.sketch).unwrap_or(false);
    // Preserve the Go WASM API's pointer semantics: an omitted override map
    // inherits source config, while an explicitly supplied empty map clears it.
    let theme_overrides = options
        .theme_overrides
        .unwrap_or(source_config.theme_overrides);
    let dark_theme_overrides = options
        .dark_theme_overrides
        .unwrap_or(source_config.dark_theme_overrides);
    if !pad.is_finite() || pad < 0.0 {
        return Err("pad must be a finite non-negative number".into());
    }
    if scale.is_some_and(|value| !value.is_finite()) {
        return Err("scale must be finite".into());
    }
    if let Some(theme_id) = theme_id
        && d2_rs_core::theme::find(theme_id).is_none()
    {
        return Err(format!("unknown theme ID {theme_id}"));
    }
    if let Some(theme_id) = dark_theme_id
        && d2_rs_core::theme::find(theme_id).is_none()
    {
        return Err(format!("unknown dark theme ID {theme_id}"));
    }
    let asset_data = options
        .asset_data
        .into_iter()
        .map(|(key, value)| {
            base64::engine::general_purpose::STANDARD
                .decode(value.as_bytes())
                .map(|bytes| (key.clone(), bytes))
                .map_err(|error| format!("invalid base64 asset {key:?}: {error}"))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    let render_options = RenderOptions {
        pad,
        scale,
        ascii_mode: None,
        salt: options.salt,
        theme_id,
        center,
        // `sketch` is passed separately so the existing render options
        // JSON and Rust struct remain compatible for ordinary callers.
        theme_overrides,
        dark_theme_id,
        dark_theme_overrides,
        asset_data,
        unavailable_images: Default::default(),
        force_appendix: options.force_appendix,
        // Transparent page canvases are selected by native paged exports;
        // the existing WASM render API keeps an opaque canvas by default.
        transparent_background: false,
        target_root_label,
        include_config_in_hash,
        d2svg_hash_input: None,
        custom_fonts: Default::default(),
        hand_drawn_font: false,
    };
    let target_json = d2_rs_render::target_diagram_json(
        &graph,
        &result,
        &labels,
        &styles,
        &render_options,
        sketch,
    )?;
    Ok(PreparedBoard {
        ascii: None,
        target_json,
        render_options,
        sketch,
        is_folder_only: graph.nodes.is_empty(),
    })
}

fn complete_d2_source_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<CompletionOptions>(options_json, CompletionOptions::default)?;
    let encoding = if options.utf16_positions {
        PositionEncoding::Utf16
    } else {
        PositionEncoding::Utf8
    };
    serde_json::to_string(&completion_items(
        source,
        options.line,
        options.column,
        encoding,
    ))
    .map_err(|error| format!("could not encode completion items: {error}"))
}

fn board_at_position_json_impl(source: &str, options_json: &str) -> Result<String, String> {
    let options = parse_options::<CompletionOptions>(options_json, CompletionOptions::default)?;
    let encoding = if options.utf16_positions {
        PositionEncoding::Utf16
    } else {
        PositionEncoding::Utf8
    };
    let path = board_at_position(
        source,
        SourcePosition {
            line: options.line,
            column: options.column,
        },
        encoding,
    )
    .map_err(|error| {
        let path = error
            .path
            .as_ref()
            .map(|path| format!("{path:?}"))
            .unwrap_or_else(|| "null".to_owned());
        format!("{} (partial board path: {path})", error)
    })?;
    serde_json::to_string(&path).map_err(|error| format!("could not encode board path: {error}"))
}

fn reference_ranges_json_impl(source: &str, key: &str) -> Result<String, String> {
    serde_json::to_string(&reference_ranges(source, key).map_err(|error| error.to_string())?)
        .map_err(|error| format!("could not encode reference ranges: {error}"))
}

#[derive(Default, serde::Deserialize)]
struct ReferenceFilesRequest {
    path: String,
    files: HashMap<String, String>,
    #[serde(default)]
    board_path: Vec<String>,
    key: String,
}

#[derive(serde::Deserialize)]
struct SourceEditsRequest {
    source: String,
    #[serde(default)]
    edits: Vec<SourceEdit>,
    #[serde(default)]
    encoding: Option<String>,
    #[serde(default, alias = "utf16_positions", alias = "utf16")]
    utf16_positions: bool,
}

fn apply_source_edits_json_impl(request_json: &str) -> Result<String, String> {
    let request: SourceEditsRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid source-edits request JSON: {error}"))?;
    let encoding = match request
        .encoding
        .as_deref()
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("utf8") | Some("utf-8") => PositionEncoding::Utf8,
        Some("utf16") | Some("utf-16") => PositionEncoding::Utf16,
        Some(other) => return Err(format!("unsupported source edit encoding '{other}'")),
        None if request.utf16_positions => PositionEncoding::Utf16,
        None => PositionEncoding::Utf8,
    };
    let source = apply_edits(&request.source, &request.edits, encoding)
        .map_err(|error| format!("could not apply source edits: {error}"))?;
    serde_json::to_string(&serde_json::json!({"source": source}))
        .map_err(|error| format!("could not encode edited source: {error}"))
}

#[derive(serde::Deserialize)]
struct CreateRootFieldRequest {
    source: String,
    key: String,
}

fn create_root_field_json_impl(request_json: &str) -> Result<String, String> {
    let request: CreateRootFieldRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid create-root-field request JSON: {error}"))?;
    let result = create_root_field(&request.source, &request.key)
        .map_err(|error| format!("could not create root field: {error}"))?;
    serde_json::to_string(&result)
        .map_err(|error| format!("could not encode created root field: {error}"))
}

#[derive(serde::Deserialize)]
struct SetRootFieldRequest {
    source: String,
    key: String,
    #[serde(default)]
    value: Option<String>,
}

fn set_root_field_json_impl(request_json: &str) -> Result<String, String> {
    let request: SetRootFieldRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid set-root-field request JSON: {error}"))?;
    serde_json::to_string(
        &set_root_field(&request.source, &request.key, request.value.as_deref())
            .map_err(|error| format!("could not set root field: {error}"))?,
    )
    .map_err(|error| format!("could not encode set root field: {error}"))
}

#[derive(serde::Deserialize)]
struct DeleteRootFieldRequest {
    source: String,
    key: String,
}

fn delete_root_field_json_impl(request_json: &str) -> Result<String, String> {
    let request: DeleteRootFieldRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid delete-root-field request JSON: {error}"))?;
    serde_json::to_string(
        &delete_root_field(&request.source, &request.key)
            .map_err(|error| format!("could not delete root field: {error}"))?,
    )
    .map_err(|error| format!("could not encode delete root field: {error}"))
}

#[derive(serde::Deserialize)]
struct RenameRootFieldRequest {
    source: String,
    #[serde(alias = "oldKey")]
    old_key: String,
    #[serde(alias = "newKey")]
    new_key: String,
}

fn rename_root_field_json_impl(request_json: &str) -> Result<String, String> {
    let request: RenameRootFieldRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid rename-root-field request JSON: {error}"))?;
    serde_json::to_string(
        &rename_root_field(&request.source, &request.old_key, &request.new_key)
            .map_err(|error| format!("could not rename root field: {error}"))?,
    )
    .map_err(|error| format!("could not encode rename root field: {error}"))
}

#[derive(serde::Deserialize)]
struct ReconnectEdgeRequest {
    source: String,
    #[serde(alias = "edgeKey")]
    edge_key: String,
    #[serde(default, alias = "newSrc")]
    new_src: Option<String>,
    #[serde(default, alias = "newDst")]
    new_dst: Option<String>,
}

fn reconnect_edge_json_impl(request_json: &str) -> Result<String, String> {
    let request: ReconnectEdgeRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid reconnect-edge request JSON: {error}"))?;
    serde_json::to_string(
        &reconnect_edge(
            &request.source,
            &request.edge_key,
            request.new_src.as_deref(),
            request.new_dst.as_deref(),
        )
        .map_err(|error| format!("could not reconnect edge: {error}"))?,
    )
    .map_err(|error| format!("could not encode reconnect edge: {error}"))
}

#[derive(serde::Deserialize)]
struct MoveObjectRequest {
    source: String,
    #[serde(alias = "oldKey")]
    old_key: String,
    #[serde(alias = "newKey")]
    new_key: String,
    #[serde(default, alias = "includeDescendants")]
    include_descendants: bool,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    files: std::collections::HashMap<String, String>,
    #[serde(default, alias = "boardPath")]
    board_path: Vec<String>,
}

fn move_object_json_impl(request_json: &str) -> Result<String, String> {
    let request: MoveObjectRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid move-object request JSON: {error}"))?;
    serde_json::to_string(
        &move_object_with_options(
            &request.source,
            &request.old_key,
            &request.new_key,
            request.include_descendants,
            &MoveOptions {
                path: request.path.unwrap_or_else(|| "-".into()),
                files: request.files,
                board_path: request.board_path,
            },
        )
        .map_err(|error| format!("could not move object: {error}"))?,
    )
    .map_err(|error| format!("could not encode moved object: {error}"))
}

fn reference_ranges_files_json_impl(request_json: &str) -> Result<String, String> {
    let request: ReferenceFilesRequest = serde_json::from_str(request_json)
        .map_err(|error| format!("invalid reference-ranges request JSON: {error}"))?;
    serde_json::to_string(
        &reference_ranges_with_files(
            &request.path,
            &request.files,
            &request.board_path,
            &request.key,
        )
        .map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("could not encode reference ranges: {error}"))
}

mod url_codec;

fn decode_impl(encoded: &str) -> Result<String, String> {
    let script = url_codec::decode(encoded)?;
    Ok(legacy_ok(serde_json::json!({"result": script})))
}

fn parse_options<T>(input: &str, default: impl FnOnce() -> T) -> Result<T, String>
where
    T: serde::de::DeserializeOwned,
{
    if input.trim().is_empty() {
        Ok(default())
    } else {
        serde_json::from_str(input).map_err(|error| format!("invalid options JSON: {error}"))
    }
}

fn js_error(message: String) -> JsValue {
    JsValue::from_str(&message)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn source_layout_keeps_all_original_compiler_diagnostics() {
        let fixtures: serde_json::Value = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-language"),
            "tests/fixtures/public-compiler-memfs-diagnostics-v090.json",
        ))
        .unwrap();
        let mut compared = 0;
        for (request, source) in fixtures["requests"]
            .as_array()
            .unwrap()
            .iter()
            .zip(fixtures["source"].as_array().unwrap())
        {
            let decode = |hex: &str| {
                (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect::<Vec<_>>()
            };
            let input = String::from_utf8(decode(request["hex"].as_str().unwrap())).unwrap();
            let files = request["files_hex"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        String::from_utf8(decode(v.as_str().unwrap())).unwrap(),
                    )
                })
                .collect::<HashMap<_, _>>();
            let options =
                serde_json::json!({"path":request["path"],"utf16":request["utf16"],"files":files});
            let error = source_layout_impl(&input, &options.to_string()).unwrap_err();
            assert_eq!(error, source["error"].as_str().unwrap(), "{request}");
            compared += 1;
        }
        assert_eq!(compared, 28);
    }

    use d2_rs_tala::{Direction, Edge, Node, Size};

    fn serialized_graph() -> String {
        let mut graph = Graph::with_direction(Direction::Right);
        let a = graph.add_node(Node::new(
            "a",
            Size {
                width: 80.0,
                height: 40.0,
            },
        ));
        let b = graph.add_node(Node::new(
            "b",
            Size {
                width: 80.0,
                height: 40.0,
            },
        ));
        graph.add_edge(Edge {
            source: a,
            target: b,
        });
        serde_json::to_string(&graph).unwrap()
    }

    #[test]
    fn lays_out_core_graph_json() {
        let output = layout_graph_json_impl(&serialized_graph(), r#"{"seeds":[1]}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["boxes"].as_object().unwrap().len(), 2);
        assert_eq!(output["routes"].as_object().unwrap().len(), 1);
    }

    #[test]
    fn cancelled_wasm_layouts_return_a_clean_error() {
        let token = WasmCancellationToken::new();
        token.cancel();
        let error = layout_graph_json_with_cancellation_impl(
            &serialized_graph(),
            r#"{"seeds":[1]}"#,
            &token.inner,
        )
        .unwrap_err();
        assert!(error.contains("canceled") || error.contains("cancelled"));
    }

    #[test]
    fn reports_invalid_options() {
        let error = layout_graph_json_impl(&serialized_graph(), "not JSON").unwrap_err();
        assert!(error.starts_with("invalid options JSON:"));
    }

    #[test]
    fn lays_out_d2_json() {
        let input = include_str!("../../d2-rs-lib/tests/fixtures/simple.json");
        let output = layout_d2_json_impl(input, r#"{"seeds":[1]}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["objects"].as_array().unwrap().len(), 3);
        assert_eq!(output["edges"].as_array().unwrap().len(), 2);
        assert!(output["objects"][0]["box"].is_object());
        assert!(output["edges"][0]["route"].is_array());
    }

    #[test]
    fn compiles_d2_source_to_ordered_ir_json() {
        let output = compile_d2_source_impl("a -> b\n", "").unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(output["errors"].as_array().unwrap().is_empty());
        assert!(
            output["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|node| { node["kind"] == "edge" && node["path"] == "root.\"(a -> b)[0]\"" })
        );
    }

    #[test]
    fn public_compile_formats_the_compiled_markdown_ast() {
        let source = "vars: { service: Kube }\na: |md\n  ${service} is a service\n|\n";
        let target = compile_d2_target_json_with_policy(source, "{}", true).unwrap();
        let target: serde_json::Value = serde_json::from_str(&target).unwrap();
        assert_eq!(
            target["formatted_source"],
            "vars: {service: Kube}\na: |md\n  Kube is a service\n|\n"
        );
    }

    #[test]
    fn compiles_source_target_metadata_with_styles_and_layout() {
        let output = compile_d2_target_json_impl(
            "a: {shape: circle; style.fill: red; tooltip: hi}\n",
            r#"{"seeds":[1]}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["nodes"][0]["id"], "a");
        assert_eq!(output["nodes"][0]["node"]["shape"], "circle");
        assert_eq!(output["nodes"][0]["style"]["fill"], "red");
        assert!(output["layout"]["boxes"]["0"].is_object());
        assert!(output["ast"]["nodes"].is_array());
    }

    #[test]
    fn sequence_v2_checkpoint_publishes_repeat_shapes() {
        let source = "shape: sequence-diagram {numbered: true}\na -> b: Before\ncheckpoint: {shape: sequence-diagram-checkpoint}\na -> b: After\n";
        let output =
            compile_d2_target_json_with_policy(source, r#"{"layout":"dagre"}"#, true).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        let shapes = output["diagram"]["shapes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|shape| {
                (
                    shape["id"].as_str().unwrap(),
                    shape["sequenceRole"].as_str().unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            shapes,
            [
                ("a", "actor"),
                ("a.checkpoint", "repeat"),
                ("b.checkpoint", "repeat"),
                ("b", "actor"),
            ]
        );
        let checkpoint = output["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == "checkpoint")
            .unwrap();
        assert!(checkpoint["target_shape"].is_null());

        // The v0.10.1 source graph retains the checkpoint as well as the
        // two generated actor copies and all four indexed lifeline segments.
        let graph = &output["source_graph"];
        assert_eq!(graph["root"]["attributes"]["sequence"]["numbered"], true);
        let objects = graph["objects"].as_array().unwrap();
        assert_eq!(objects.len(), 5);
        for (object, order) in objects[1..3].iter().zip([[8, 0, 1, 0], [8, 0, 1, 5]]) {
            assert_eq!(object["id"], "checkpoint");
            assert_eq!(object["attributes"]["shape"]["value"], "actor");
            assert_eq!(
                object["attributes"]["sequenceOrder"],
                serde_json::json!(order)
            );
            assert_eq!(object["zIndex"], 6);
            assert!(object.get("references").is_none());
        }
        let edges = graph["edges"].as_array().unwrap();
        assert_eq!(edges.len(), 6);
        assert_eq!(edges[0]["attributes"]["labelDimensions"]["width"], 66);
        assert_eq!(edges[0]["sequenceNumber"], 1);
        assert_eq!(edges[1]["sequenceNumber"], 2);
        for (edge, index) in edges[2..].iter().zip([0, 1, 0, 1]) {
            assert_eq!(edge["index"], index);
            assert_eq!(edge["zIndex"], 2);
            assert_eq!(edge["attributes"]["style"]["strokeWidth"]["value"], "1");
        }
    }

    #[test]
    fn compiles_root_board_metadata_in_source_order() {
        let output = compile_d2_target_json_impl(
            "root\nlayers: { one: { child }; two: { other } }\nscenarios: { alt: { variant } }\nsteps: { first: { step } }\n",
            r#"{"seeds":[1]}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        let paths = output["boards"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            paths,
            ["layers.one", "layers.two", "scenarios.alt", "steps.first"]
        );
        assert_eq!(output["boards"][0]["graph"]["nodes"][0]["id"], "child");
        assert!(output["boards"][0]["graph"]["ast"]["nodes"].is_array());
    }

    #[test]
    fn mapless_board_metadata_preserves_empty_graph_ast_and_label() {
        let output = compile_d2_target_json_impl(
            "root\nlayers: {empty; caption: Title; drawn: {child}}",
            r#"{"layout":"dagre"}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        let boards = output["boards"].as_array().unwrap();
        assert_eq!(boards.len(), 3);
        for (board, name, label) in [
            (&boards[0], "empty", "empty"),
            (&boards[1], "caption", "Title"),
        ] {
            assert_eq!(board["path"], format!("layers.{name}"));
            assert_eq!(board["graph"]["diagram"]["name"], name);
            assert_eq!(board["graph"]["diagram"]["root"]["label"], label);
            assert!(board["graph"]["nodes"].as_array().unwrap().is_empty());
            assert!(board["graph"]["ast"]["nodes"].is_null());
            assert!(board["graph"]["ast"]["range"].is_string());
        }
    }

    #[test]
    fn rejects_invalid_custom_font_data() {
        let error = compile_d2_target_json_impl("a\n", r#"{"font_regular":"AQID"}"#).unwrap_err();
        assert!(error.contains("regular font"));
    }

    #[test]
    fn source_compilation_accepts_utf16_alias() {
        let output = compile_d2_source_impl("a: café\n", r#"{"utf16":true}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(output["errors"].as_array().unwrap().is_empty());
    }

    #[test]
    fn source_compilation_reports_parse_errors() {
        let error = compile_d2_source_impl("a: {\n", "").unwrap_err();
        assert!(!error.is_empty());
    }

    #[test]
    fn parses_source_to_ast_json() {
        let output = parse_d2_source_impl("a: hello\n", "").unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(
            output["nodes"][0]["map_key"]["key"]["path"][0]["unquoted_string"]["value"][0]["string"],
            "a"
        );
    }

    #[test]
    fn formats_source_in_wasm_boundary() {
        let output = format_d2_source_impl("a:   hello\n", "").unwrap();
        assert_eq!(output, "a: hello\n");
    }

    #[test]
    fn applies_utf16_source_edits_from_json() {
        let output = apply_source_edits_json_impl(
            r#"{"source":"a: 😀\nb -> c\n","encoding":"utf16","edits":[{"start":{"line":0,"column":3},"end":{"line":0,"column":5},"replacement":"X"},{"start":{"line":1,"column":0},"end":{"line":1,"column":1},"replacement":"d"}]}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["source"], "a: X\nd -> c\n");
    }

    #[test]
    fn source_edit_json_rejects_unknown_encoding() {
        let error = apply_source_edits_json_impl(r#"{"source":"a","encoding":"utf32","edits":[]}"#)
            .unwrap_err();
        assert!(error.contains("unsupported source edit encoding"));
    }

    #[test]
    fn creates_root_field_from_json() {
        let output = create_root_field_json_impl(r#"{"source":"a\n","key":"b"}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["key"], "b");
        assert_eq!(output["source"], "a\nb\n");
    }

    #[test]
    fn edits_root_fields_from_json() {
        let set =
            set_root_field_json_impl(r#"{"source":"a: one\n","key":"a","value":"two"}"#).unwrap();
        let set: serde_json::Value = serde_json::from_str(&set).unwrap();
        assert_eq!(set["source"], "a: two\n");
        let rename = rename_root_field_json_impl(
            &serde_json::json!({"source": set["source"], "old_key": "a", "new_key": "b"})
                .to_string(),
        )
        .unwrap();
        let rename: serde_json::Value = serde_json::from_str(&rename).unwrap();
        assert_eq!(rename["source"], "b: two\n");
        let delete = delete_root_field_json_impl(
            &serde_json::json!({"source": rename["source"], "key": "b"}).to_string(),
        )
        .unwrap();
        let delete: serde_json::Value = serde_json::from_str(&delete).unwrap();
        assert_eq!(delete["source"], "");
        assert_eq!(delete["deleted"], true);
    }

    #[test]
    fn reconnects_edge_from_json() {
        let output = reconnect_edge_json_impl(
            r#"{"source":"a -> b: label\nc\nd\n","edgeKey":"(a -> b)[0]","newSrc":"c","newDst":"d"}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["source"], "c -> d: label\nc\nd\n");
        assert_eq!(output["changed"], true);
    }

    #[test]
    fn moves_objects_from_json() {
        let output = move_object_json_impl(
            r#"{"source":"a: { b }\nx: {}\na.b -> x\n","old_key":"a.b","new_key":"x.b","include_descendants":true}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["key"], "x.b");
        assert!(output["source"].as_str().unwrap().contains("x.b -> x"));

        let split = move_object_json_impl(
            r#"{"source":"a.b: {\n  shape: hexagon\n  child\n}\n","old_key":"a.b","new_key":"b","include_descendants":false}"#,
        )
        .unwrap();
        let split: serde_json::Value = serde_json::from_str(&split).unwrap();
        assert!(split["source"].as_str().unwrap().contains("a: {"));
        assert!(split["source"].as_str().unwrap().contains("shape: hexagon"));
        assert!(split["source"].as_str().unwrap().contains("child"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn moves_objects_with_board_and_virtual_file_context() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-editor"),
            "tests/fixtures/move-transplant-v090.json",
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 392);
        let mut checked = 0;
        for case in &cases[354..] {
            for camel_case in [false, true] {
                let mut request = case["input"].clone();
                if camel_case {
                    if let Some(board) = request.as_object_mut().unwrap().remove("board_path") {
                        request["boardPath"] = board;
                    }
                }
                let result = move_object_json_impl(&request.to_string());
                let expected_error = case["error"].as_str().unwrap();
                if expected_error.is_empty() {
                    let output: serde_json::Value = serde_json::from_str(&result.unwrap()).unwrap();
                    assert_eq!(output["source"], case["source"], "{}", request["name"]);
                } else {
                    assert_eq!(
                        result.unwrap_err(),
                        format!("could not move object: {expected_error}"),
                        "{}",
                        request["name"]
                    );
                }
                checked += 1;
            }
        }
        assert_eq!(checked, 76);
    }

    #[test]
    fn lays_out_source_without_filesystem_access() {
        let output = layout_d2_source_impl("a -> b\n", r#"{"seeds":[7]}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["report"]["selected_seed"], 7);
        assert_eq!(output["boxes"].as_object().unwrap().len(), 2);
        assert_eq!(output["routes"].as_object().unwrap().len(), 1);
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_cancellation_matches_original_invocation_boundaries() {
        // Current master engine/router callbacks, after active compilation.
        // The unchanged v0.9.0 fixtures remain historical inputs/evidence.
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/layout-context-admission-master.json"
        ))
        .unwrap();
        let cases = fixture["cancellation"].as_array().unwrap();
        assert_eq!(cases.len(), 304);
        let mut mismatches = Vec::new();
        for case in cases {
            let input = &case["input"];
            let token = CancellationToken::new();
            if input["cancel"].as_bool().unwrap() {
                token.cancel();
            }
            let actual = source_layout_impl_with_cancellation(
                input["source"].as_str().unwrap(),
                &input.to_string(),
                Some(&token),
            )
            .err()
            .unwrap_or_default();
            if actual != case["error"].as_str().unwrap() {
                mismatches.push(format!(
                    "{}: actual={actual:?}; source={}",
                    input["name"], case["error"]
                ));
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} / 304 mismatches:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_deadlines_match_original_invocation_boundaries() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/layout-context-admission-master.json"
        ))
        .unwrap();
        let cases = fixture["deadlines"].as_array().unwrap();
        assert_eq!(cases.len(), 340);
        let mut mismatches = Vec::new();
        for case in cases {
            let input = &case["input"];
            let token = CancellationToken::new();
            match input["reason"].as_str().unwrap() {
                "active" => {}
                "deadline" => token.expire(),
                "cancel" => token.cancel(),
                "cancel-then-deadline" => {
                    token.cancel();
                    token.expire();
                }
                "deadline-then-cancel" => {
                    token.expire();
                    token.cancel();
                }
                reason => panic!("unknown cause {reason}"),
            }
            let actual = source_layout_impl_with_cancellation(
                input["source"].as_str().unwrap(),
                &input.to_string(),
                Some(&token),
            )
            .err()
            .unwrap_or_default();
            if actual != case["error"].as_str().unwrap() {
                mismatches.push(format!(
                    "{}: actual={actual:?}; source={}",
                    input["name"], case["error"]
                ));
            }
        }
        assert!(
            mismatches.is_empty(),
            "{} / 340 mismatches:\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    }

    #[test]
    fn cancelled_source_layouts_stop_before_engine_work() {
        let token = WasmCancellationToken::new();
        token.cancel();
        let error = layout_d2_source_with_cancellation_impl(
            "a -> b\n",
            r#"{"engine":"tala"}"#,
            &token.inner,
        )
        .unwrap_err();
        assert_eq!(error, "context canceled");
        // Master checks the context before entering its Dagre solver.
        assert_eq!(
            layout_d2_source_with_cancellation_impl("a -> b\n", "", &token.inner).unwrap_err(),
            "failed to dagre layout: context canceled"
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_sketch_precedence_matches_original_measurements_on_every_board() {
        // Original d2lib.applyConfigs preserves a non-nil caller Sketch value,
        // including false, before applyDefaults selects the measuring font.
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/sketch-precedence-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 36);
        let mut failures = Vec::new();
        for case in cases {
            let (graph, _, _, _, _) = source_layout_impl(
                case["source"].as_str().unwrap(),
                &case["options"].to_string(),
            )
            .unwrap();
            let actual: Vec<_> = graph
                .nodes()
                .map(|(_, node)| {
                    let label = node.label_size.unwrap();
                    (
                        node.external_id.clone(),
                        [node.size.width, node.size.height, label.width, label.height]
                            .map(f64::to_bits),
                    )
                })
                .collect();
            let expected: Vec<_> = case["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|node| {
                    (
                        node["id"].as_str().unwrap().to_owned(),
                        ["width", "height", "label_width", "label_height"]
                            .map(|key| node[key].as_f64().unwrap().to_bits()),
                    )
                })
                .collect();
            if actual != expected {
                failures.push(format!(
                    "{}: actual {actual:?}; expected {expected:?}",
                    case["name"]
                ));
            }
        }
        assert!(
            failures.is_empty(),
            "{} / 36 failed: {failures:#?}",
            failures.len()
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_tala_seed_config_matches_original_engine_boundary() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/tala-seed-config-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 72);
        let mut failures = Vec::new();
        for case in cases {
            let input = &case["input"];
            let result = source_layout_impl(input["source"].as_str().unwrap(), &input.to_string());
            let expected_error = case["error"].as_str().unwrap();
            match result {
                Err(error) if error == expected_error => {}
                Ok((_, layout, _, _, _)) if expected_error.is_empty() => {
                    if !case["seeds"].is_null() {
                        let actual = serde_json::json!(
                            layout
                                .report
                                .candidates
                                .iter()
                                .map(|candidate| candidate.seed)
                                .collect::<Vec<_>>()
                        );
                        if actual != case["seeds"] {
                            failures.push(format!(
                                "{}: seeds {actual}, want {}",
                                input["name"], case["seeds"]
                            ));
                        }
                    }
                }
                other => failures.push(format!(
                    "{}: result {other:?}, want error {expected_error:?}",
                    input["name"]
                )),
            }
        }
        assert!(
            failures.is_empty(),
            "{} / 72 failed: {failures:#?}",
            failures.len()
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_tala_seed_config_overrides_options_through_nested_layouts_and_boards() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/tala-seed-nesting-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 5);
        for case in cases {
            let source = case["source"].as_str().unwrap();
            let first: serde_json::Value = serde_json::from_str(
                &compile_d2_target_json_impl(source, r#"{"engine":"tala","seeds":[1]}"#).unwrap(),
            )
            .unwrap();
            let second: serde_json::Value = serde_json::from_str(
                &compile_d2_target_json_impl(source, r#"{"engine":"tala","seeds":[7]}"#).unwrap(),
            )
            .unwrap();
            assert_eq!(first, second, "{}", case["name"]);
        }
    }

    #[test]
    fn source_layout_selects_dagre_engine() {
        let output =
            layout_d2_source_impl("a -> b\n", r#"{"engine":"dagre","seeds":[9]}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["report"]["selected_seed"], 9);
        assert_eq!(output["boxes"].as_object().unwrap().len(), 2);
        assert_eq!(output["routes"].as_object().unwrap().len(), 1);
        assert!(
            output["report"]["warnings"][0]
                .as_str()
                .unwrap()
                .contains("Dagre")
        );
    }

    #[test]
    fn source_layout_defaults_to_dagre_like_v090() {
        let implicit = layout_d2_source_impl("a -> b\n", r#"{"seeds":[9]}"#).unwrap();
        let explicit =
            layout_d2_source_impl("a -> b\n", r#"{"engine":"dagre","seeds":[9]}"#).unwrap();
        let implicit: serde_json::Value = serde_json::from_str(&implicit).unwrap();
        let explicit: serde_json::Value = serde_json::from_str(&explicit).unwrap();
        assert_eq!(implicit["boxes"], explicit["boxes"]);
        assert_eq!(implicit["routes"], explicit["routes"]);
        assert_eq!(implicit["report"], explicit["report"]);
    }

    #[test]
    fn source_layout_applies_root_layout_config_before_default() {
        let output = layout_d2_source_impl(
            "vars: {d2-config: {layout-engine: elk}}\na -> b\n",
            r#"{"seeds":[9]}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(
            output["report"]["warnings"]
                .as_array()
                .is_some_and(|warnings| warnings.iter().any(|warning| {
                    warning
                        .as_str()
                        .is_some_and(|warning| warning.contains("ELK"))
                })),
            "source layout did not apply vars.d2-config.layout-engine: {output}"
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_tala_seed_validation_follows_actual_core_invocations() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/tala-deferred-seeds-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 100);
        for case in cases {
            let input = &case["input"];
            let result = source_layout_impl(input["source"].as_str().unwrap(), &input.to_string());
            assert_eq!(
                result.err().unwrap_or_default(),
                case["error"].as_str().unwrap(),
                "{}",
                input["name"]
            );
        }
    }

    #[test]
    fn source_layout_applies_root_tala_seeds_when_api_omits_them() {
        let output = layout_d2_source_impl(
            "vars: {d2-config: {data: {tala-seeds: [17]}}}\na -> b\n",
            r#"{"engine":"tala"}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["report"]["selected_seed"], 17);
    }

    #[test]
    fn source_layout_rejects_invalid_theme_override_after_ir_compilation() {
        let error = layout_d2_source_impl(
            "vars: {d2-config: {theme-overrides: {B1: potato}}}\na\n",
            "",
        )
        .unwrap_err();
        assert!(
            error.contains(
                "expected \"B1\" to be a valid named color (\"orange\") or a hex code (\"#f0ff3a\")"
            ),
            "{error}"
        );
    }

    #[test]
    fn source_layout_rejects_ir_config_errors_before_dispatch() {
        let error =
            layout_d2_source_impl("vars: {d2-config: {sketch: nope}}\na\n", "").unwrap_err();
        assert!(
            error.contains("expected a boolean for \"sketch\", got \"nope\""),
            "{error}"
        );
    }

    #[test]
    fn source_layout_selects_a_nested_board() {
        let output = layout_d2_source_impl(
            "layers: { one: { service: api } }\n",
            r#"{"target":"layers.one","seeds":[7]}"#,
        )
        .unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(output["boxes"].as_object().unwrap().len(), 1);
        assert!(
            output["node_labels"]["0"]["size"]["width"]
                .as_f64()
                .unwrap()
                > 0.0
        );
    }

    #[test]
    fn source_layout_reports_original_empty_virtual_fs_error() {
        let error = layout_d2_source_impl("x: @missing\n", r#"{"path":"input.d2"}"#).unwrap_err();
        assert_eq!(
            error,
            "input.d2:1:4: failed to import \"missing.d2\": file does not exist"
        );
    }

    #[test]
    fn source_layout_accepts_virtual_import_files() {
        let options =
            r#"{"path":"index","files":{"import.d2":"x: {shape: circle}\n"},"seeds":[7]}"#;
        let output = layout_d2_source_impl("a: @import\n", options).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(output["boxes"].as_object().unwrap().len() >= 2);
        assert!(output["node_labels"].as_object().unwrap().len() >= 2);
    }

    #[test]
    fn legacy_elk_graph_keeps_measured_children_and_edges() {
        let response = get_elk_graph(Some(r#"{"fs":{"index":"a -> b\n"}}"#.to_owned()));
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"], serde_json::Value::Null);
        assert_eq!(response["data"]["children"].as_array().unwrap().len(), 2);
        assert_eq!(response["data"]["edges"].as_array().unwrap().len(), 1);
        assert_eq!(response["data"]["edges"][0]["sources"][0], "a");
    }

    #[test]
    fn legacy_elk_graph_applies_authored_options_to_root_and_containers() {
        // Go ConvertGraph resolves Graph.Data before emitting either profile.
        let request = serde_json::json!({"fs": {"index": r#"
vars.d2-config.data: {
  elk-algorithm: org.eclipse.elk.FORCE
  elk-forceRepulsion: 2
  elk-forceNodeModelOrder: true
  elk-nodeNode: 0
  elk-nodeNodeBetweenLayers: 14
  elk-nodeSelfLoop: 17
  elk-padding: "[top=13,left=23,bottom=31,right=42]"
}
outer: { a; b; a -> b }
"#}});
        let response: serde_json::Value =
            serde_json::from_str(&get_elk_graph(Some(request.to_string()))).unwrap();
        let root = response["data"]["layoutOptions"].as_object().unwrap();
        let child = response["data"]["children"][0]["layoutOptions"]
            .as_object()
            .unwrap();
        assert_eq!(root["elk.algorithm"], "org.eclipse.elk.force");
        assert_eq!(root["elk.force.repulsion"], 2);
        assert_eq!(
            root["elk.layered.crossingMinimization.forceNodeModelOrder"],
            true
        );
        assert!(!root.contains_key("elk.spacing.edgeNode"));
        assert!(!child.contains_key("elk.layered.crossingMinimization.forceNodeModelOrder"));
        assert_eq!(child["elk.spacing.edgeNode"], 40);
        assert_eq!(child["elk.padding"], "[top=46,left=23,bottom=31,right=42]");
        for options in [root, child] {
            assert_eq!(options["elk.spacing.nodeNode"], 0);
            assert_eq!(options["spacing.nodeNodeBetweenLayers"], 14);
            assert_eq!(options["elk.spacing.nodeSelfLoop"], 17);
        }

        let invalid =
            serde_json::json!({"fs": {"index": "vars.d2-config.data.elk-nodeNode: -1\nx"}});
        let response: serde_json::Value =
            serde_json::from_str(&get_elk_graph(Some(invalid.to_string()))).unwrap();
        assert_eq!(
            response["error"],
            serde_json::json!({
                "message": "failed to ELK layout: elk-nodeNode=\"-1\": expected a nonnegative number",
                "code": 400,
            })
        );
    }

    #[test]
    fn legacy_elk_graph_matches_sql_table_ports() {
        let source = "users: {\n  shape: sql_table\n  id: int\n  name: string\n}\norders: {\n  shape: sql_table\n  user_id: int\n}\norders.user_id -> users.id\n";
        let response: serde_json::Value = serde_json::from_str(&get_elk_graph(Some(format!(
            r#"{{"fs":{{"index":{}}}}}"#,
            serde_json::to_string(source).unwrap()
        ))))
        .unwrap();
        let children = response["data"]["children"].as_array().unwrap();
        let users = children.iter().find(|node| node["id"] == "users").unwrap();
        assert_eq!(users["labels"], serde_json::Value::Null);
        assert_eq!(users["ports"].as_array().unwrap().len(), 4);
        assert_eq!(users["ports"][0]["id"], "users.id.src");
        assert_eq!(users["ports"][0]["y"], 54.0);
        assert_eq!(users["ports"][0]["layoutOptions"]["elk.port.side"], "EAST");
        let edge = &response["data"]["edges"][0];
        assert_eq!(edge["sources"][0], "orders.user_id.src");
        assert_eq!(edge["targets"][0], "users.id.dst");
    }

    #[test]
    fn legacy_elk_graph_distributes_whole_table_ports() {
        let source = "users: {\n  shape: sql_table\n  id: int\n}\norders: {\n  shape: sql_table\n  id: int\n}\nusers -> orders\nusers -> orders\n";
        let request = format!(
            r#"{{"fs":{{"index":{}}}}}"#,
            serde_json::to_string(source).unwrap()
        );
        let response: serde_json::Value =
            serde_json::from_str(&get_elk_graph(Some(request))).unwrap();
        let children = response["data"]["children"].as_array().unwrap();
        let users = children.iter().find(|node| node["id"] == "users").unwrap();
        let width = users["width"].as_f64().unwrap();
        assert_eq!(users["ports"][2]["id"], "users.__root__.src.0");
        assert_eq!(users["ports"][2]["x"].as_f64().unwrap(), width / 3.0);
        assert_eq!(users["ports"][3]["id"], "users.__root__.src.1");
        assert_eq!(users["ports"][3]["x"].as_f64().unwrap(), width * 2.0 / 3.0);
        assert_eq!(
            response["data"]["edges"][0]["sources"][0],
            "users.__root__.src.0"
        );
        assert_eq!(
            response["data"]["edges"][0]["targets"][0],
            "orders.__root__.dst.0"
        );
    }

    #[test]
    fn legacy_elk_graph_marks_edge_labels_inline_and_scales_self_loops() {
        let labeled = get_elk_graph(Some(
            r#"{"fs":{"index":"a -> b: hello world\n"}}"#.to_owned(),
        ));
        let labeled: serde_json::Value = serde_json::from_str(&labeled).unwrap();
        assert_eq!(
            labeled["data"]["edges"][0]["labels"][0]["layoutOptions"]["elk.edgeLabels.inline"],
            true
        );

        let looped = get_elk_graph(Some(
            r#"{"fs":{"index":"a -> a: this is a deliberately wide self loop label\n"}}"#
                .to_owned(),
        ));
        let looped: serde_json::Value = serde_json::from_str(&looped).unwrap();
        assert!(
            looped["data"]["layoutOptions"]["elk.spacing.nodeSelfLoop"]
                .as_f64()
                .unwrap()
                > 50.0
        );
    }

    #[test]
    fn legacy_elk_size_preparation_matches_degree_and_icon_rules() {
        // Pinned d2elklayout.ConvertGraph: 40px per port on the flow
        // cross-axis for degree >= 2, then the icon label row and the
        // SpacingOpt margins (values from the pinned Go getELKGraph).
        for (source, hub) in [
            (
                "hub -> a; hub -> b; hub -> c; hub.icon: https://example.com/icon.svg",
                (120.0, 118.0),
            ),
            (
                "direction: right; hub -> a; hub -> b; hub -> c; hub.icon: https://example.com/icon.svg",
                (98.0, 146.0),
            ),
        ] {
            let request = serde_json::json!({"fs": {"index": source}});
            let response: serde_json::Value =
                serde_json::from_str(&get_elk_graph(Some(request.to_string()))).unwrap();
            let node = &response["data"]["children"][0];
            assert_eq!(node["id"], "hub");
            assert_eq!(
                (
                    node["width"].as_f64().unwrap(),
                    node["height"].as_f64().unwrap()
                ),
                hub,
                "{source}"
            );
        }
    }

    #[test]
    fn legacy_elk_container_padding_accounts_for_default_label_lane() {
        let response = get_elk_graph(Some(
            r#"{"fs":{"index":"container: {\n  label-position: inside_middle_left\n  child\n}\n"}}"#
                .to_owned(),
        ));
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        let container = &response["data"]["children"][0];
        let padding = container["layoutOptions"]["elk.padding"].as_str().unwrap();
        assert_ne!(padding, "[top=50,left=50,bottom=50,right=50]");
        assert!(padding.contains("top="));
    }

    #[test]
    fn legacy_elk_container_padding_matches_go_label_lanes() {
        let request =
            serde_json::json!({"fs": {"index": "container: {label.near: center-left; child}"}});
        let response: serde_json::Value =
            serde_json::from_str(&get_elk_graph(Some(request.to_string()))).unwrap();
        let container = &response["data"]["children"][0];
        assert_eq!(
            (container["width"].as_f64(), container["height"].as_f64()),
            (Some(157.0), Some(81.0))
        );
        assert_eq!(
            container["layoutOptions"]["elk.padding"],
            "[top=50,left=122,bottom=50,right=50]"
        );
    }

    #[test]
    fn renders_source_to_svg_in_wasm_boundary() {
        let output = render_d2_source_impl("a -> b\n", r#"{"seeds":[7]}"#).unwrap();
        assert!(output.starts_with("<?xml version=\"1.0\" encoding=\"utf-8\"?><svg "));
        assert!(output.contains("<path d=\"M "));
        assert!(output.contains("<rect"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn wasm_source_svg_is_byte_identical_to_pinned_go() {
        let svg = render_d2_source_impl("a -> b\n", r#"{"pad":0}"#).unwrap();
        assert_eq!(
            svg,
            d2_rs_testdata::load_str(
                concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-cli"),
                "tests/fixtures/sanity-basic-dagre-v090.svg"
            )
            .trim_end_matches('\n')
        );
        let no_xml = render_d2_source_impl("a -> b\n", r#"{"pad":0,"no_xml_tag":true}"#).unwrap();
        assert_eq!(
            no_xml,
            svg.strip_prefix("<?xml version=\"1.0\" encoding=\"utf-8\"?>")
                .unwrap()
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn multi_board_animation_matches_original_go_folder_bounds_and_hashes() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/animation-multi-board-source-v090.json"
        ))
        .unwrap();
        assert_eq!(cases.len(), 32);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut options = case["compile_options"].as_object().unwrap().clone();
            options.extend(case["options"].as_object().unwrap().clone());
            let interval = options.remove("animateInterval").unwrap();
            options.insert("animate_interval".into(), interval);
            let output = render_d2_source_impl(
                case["input"].as_str().unwrap(),
                &serde_json::to_string(&options).unwrap(),
            )
            .unwrap();
            if case["attributes"].is_null() {
                assert!(
                    output.is_empty(),
                    "{name}: folder-only tree must return empty output"
                );
                continue;
            }
            let doc = roxmltree::Document::parse(&output).unwrap();
            let root = doc.root_element();
            let inner = root
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "svg")
                .unwrap();
            for (node, key) in [(root, "attributes"), (inner, "inner_attributes")] {
                for (attribute, expected) in case[key].as_object().unwrap() {
                    assert_eq!(
                        node.attribute(attribute.as_str()),
                        expected.as_str(),
                        "{name} {key} {attribute}"
                    );
                }
            }
            assert_eq!(
                output.matches("animation: d2Transition-").count(),
                case["transitions"].as_u64().unwrap() as usize,
                "{name}"
            );
            assert!(
                output.contains(&format!(
                    "d2Transition-{}-0",
                    case["hash"].as_str().unwrap()
                )),
                "{name}: hash differs"
            );
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn single_board_animation_matches_original_go_targets_and_bounds() {
        let cases: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/animation-single-board-source-v090.json"
        ))
        .unwrap();
        assert_eq!(cases.len(), 20);
        for case in cases {
            let name = case["name"].as_str().unwrap();
            let mut options = case["compile_options"].as_object().unwrap().clone();
            options.extend(case["options"].as_object().unwrap().clone());
            let interval = options.remove("animateInterval").unwrap();
            let interval_again = interval.clone();
            options.insert("animate_interval".into(), interval);
            let options_json = serde_json::to_string(&options).unwrap();
            let source = case["input"].as_str().unwrap();
            let output = render_d2_source_impl(source, &options_json).unwrap();
            let document = roxmltree::Document::parse(&output).unwrap();
            let root = document.root_element();
            let inner = root
                .children()
                .find(|n| n.is_element() && n.tag_name().name() == "svg")
                .unwrap();
            for (node, key) in [(root, "attributes"), (inner, "inner_attributes")] {
                for (attribute, expected) in case[key].as_object().unwrap() {
                    assert_eq!(
                        node.attribute(attribute.as_str()),
                        expected.as_str(),
                        "{name} {key} {attribute}"
                    );
                }
            }
            assert_eq!(
                output.matches("animation: d2Transition-").count(),
                case["transitions"].as_u64().unwrap() as usize,
                "{name}"
            );
            assert!(
                output.contains(&format!(
                    "d2Transition-{}-0",
                    case["hash"].as_str().unwrap()
                )),
                "{name}: animation hash differs"
            );
            // Nested Markdown/equation SVG and their labels must survive the
            // conversion of the board wrapper to an animation group.
            options.insert("animate_interval".into(), serde_json::json!(0));
            let ordinary =
                render_single_board_svg_impl(source, &serde_json::to_string(&options).unwrap())
                    .unwrap();
            let ordinary_doc = roxmltree::Document::parse(&ordinary).unwrap();
            // The playback footer adds its own elements; compare board content.
            options.insert("animate_interval".into(), interval_again.clone());
            options.insert("animate_progress".into(), serde_json::json!(false));
            let bare =
                render_single_board_svg_impl(source, &serde_json::to_string(&options).unwrap())
                    .unwrap();
            let document = roxmltree::Document::parse(&bare).unwrap();
            for tag in ["svg", "text", "foreignObject", "path", "rect"] {
                let count = |doc: &roxmltree::Document<'_>| {
                    doc.descendants()
                        .filter(|n| {
                            n.is_element()
                                && n.tag_name().name() == tag
                                && !n.ancestors().any(|parent| parent.has_tag_name("defs"))
                        })
                        .count()
                };
                assert_eq!(
                    count(&document),
                    count(&ordinary_doc),
                    "{name}: incomplete {tag} inventory"
                );
            }
        }
    }

    #[test]
    fn wasm_source_render_matches_v090_multiboard_contract() {
        let source = "x -> y\nlayers: { n: { a -> b } }\n";
        let error = render_d2_source_impl(source, r#"{"target":"*"}"#).unwrap_err();
        assert!(error.contains("only supported for animated SVGs"));
        let output = render_d2_source_impl(
            source,
            r#"{"target":"*","animate_interval":1000,"seeds":[7]}"#,
        )
        .unwrap();
        assert!(output.starts_with("<?xml version=\"1.0\""));
        assert!(output.contains("d2Transition-"));
        // HashID is Diagram.Bytes over the root plus descendants. This is the
        // pinned D2.js v0.10.0 value for this witness. WrapTimed shares the
        // frames' artwork under the root hash, so (as in D2.js output) it is
        // the only diagram class left; v0.9.0 also kept the layer's own.
        assert!(output.contains("d2Transition-d2-912644653-0"));
        let classes: std::collections::BTreeSet<_> = output
            .match_indices("d2-")
            .map(|(at, _)| {
                let digits = output[at + 3..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                &output[at..at + 3 + digits]
            })
            .filter(|class| class.len() > 3)
            .collect();
        assert_eq!(classes, std::collections::BTreeSet::from(["d2-912644653"]));
        assert!(output.matches("animation: d2Transition-").count() >= 2);
        assert!(output.contains("n") || output.contains("a"));
        let tala_output = render_d2_source_impl(
            source,
            r#"{"target":"*","animate_interval":100,"engine":"tala","seeds":[1]}"#,
        )
        .unwrap();
        assert!(tala_output.contains("d2Transition-d2-3671043608-0"));
    }

    #[test]
    fn wasm_source_render_rejects_ascii_multiboard_output() {
        let source = "x -> y\nlayers: { numbers: { 1 -> 2 } }\n";
        let error = render_d2_source_impl(
            source,
            r#"{"target":"*","animate_interval":1000,"ascii":true}"#,
        )
        .unwrap_err();
        assert!(error.contains("ASCII rendering does not support multi-board animation"));
    }

    #[test]
    fn renders_source_to_ascii_in_wasm_boundary() {
        let extended = render_d2_source_impl("a -> b\n", r#"{"ascii":true}"#).unwrap();
        assert!(!extended.contains("<svg"));
        assert!(extended.contains('a') && extended.contains('b'));
        let standard =
            render_d2_source_impl("a -> b\n", r#"{"ascii":true,"ascii_mode":"standard"}"#).unwrap();
        assert!(
            !['┌', '┐', '└', '┘', '│', '─']
                .iter()
                .any(|character| standard.contains(*character))
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_ascii_caller_matches_complete_original_go_outcomes() {
        let rows: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-export"),
            "tests/fixtures/ascii-callers-source-v090.json",
        ))
        .unwrap();
        assert_eq!(rows.len(), 192);
        for row in rows {
            let options = serde_json::json!({"ascii":true,"engine":row["engine"],"ascii_mode":row["mode"],"scale":row["scale"]});
            let output =
                render_d2_source_impl(row["source"].as_str().unwrap(), &options.to_string())
                    .unwrap();
            assert_eq!(output, row["output"].as_str().unwrap(), "{}", row["name"]);
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn wasm_source_render_applies_padding_and_scale_options() {
        let default_output = render_d2_source_impl("a\n", "").unwrap();
        let padded_output = render_d2_source_impl("a\n", r#"{"pad":0}"#).unwrap();
        let scaled_output = render_d2_source_impl("a\n", r#"{"scale":2}"#).unwrap();
        let view_box_width = |output: &str| {
            output
                .split("viewBox=\"")
                .nth(1)
                .and_then(|value| value.split('"').next())
                .and_then(|value| value.split_whitespace().nth(2))
                .and_then(|value| value.parse::<f64>().ok())
                .expect("numeric viewBox width")
        };
        assert_eq!(
            view_box_width(&default_output) - view_box_width(&padded_output),
            200.0
        );
        assert_eq!(
            view_box_width(&scaled_output),
            view_box_width(&default_output)
        );
        // Original d2svg.Render scales the outer width/height and retains
        // the coordinate-system viewBox. The source fixture binds both.
        assert_original_render_options("default", &default_output);
        assert_original_render_options("pad", &padded_output);
        assert_original_render_options("scale", &scaled_output);
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn wasm_target_render_preserves_explicit_scale_presence() {
        let cases: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-scale-presence-source-v090.json"
        ))
        .unwrap();
        let compiled: serde_json::Value =
            serde_json::from_str(&compile_d2_target_json_impl("a -> b\n", "{}").unwrap()).unwrap();
        let target = compiled["diagram"].to_string();
        for case in cases.as_array().unwrap() {
            let result = target_render::render(&target, &case["options"].to_string());
            if let Some(error) = case["error"]["message"].as_str() {
                assert_eq!(result.unwrap_err(), error, "{}", case["options"]);
                continue;
            }
            let svg = result.unwrap();
            let root = svg
                .split("<svg ")
                .nth(1)
                .unwrap()
                .split('>')
                .next()
                .unwrap();
            for (name, expected) in case["svg_attributes"].as_object().unwrap() {
                let prefix = format!("{name}=\"");
                let actual = root.split(&prefix).nth(1).and_then(|s| s.split('"').next());
                assert_eq!(
                    actual,
                    expected.as_str(),
                    "options={} {name}",
                    case["options"]
                );
            }
        }
    }

    #[test]
    fn wasm_source_render_applies_theme_palette() {
        let output = render_d2_source_impl("a\n", r#"{"theme":1}"#).unwrap();
        assert!(output.contains("fill=\"#EEF1F8\""));
        assert!(output.contains("stroke=\"#0A0F25\""));
    }

    #[test]
    fn wasm_source_render_applies_center_option() {
        let output = render_d2_source_impl("a\n", r#"{"center":true}"#).unwrap();
        assert!(output.contains("preserveAspectRatio=\"xMidYMid meet\""));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn wasm_source_render_applies_sketch_option() {
        let output = render_d2_source_impl("a: box\n", r#"{"sketch":true}"#).unwrap();
        assert_original_render_options("sketch", &output);
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn wasm_source_render_hydrates_root_render_config() {
        let output = render_d2_source_impl(
            "vars: {d2-config: {theme-id: 1; center: true; sketch: true; pad: 7}}\na: box\n",
            "",
        )
        .unwrap();
        assert!(output.contains("preserveAspectRatio=\"xMidYMid meet\""));
        assert_original_render_options("config", &output);
        assert!(output.contains("fill-B6"));
        assert!(output.contains("#EEF1F8"));
        assert!(output.contains("viewBox=\""));
    }

    #[cfg(feature = "oracle-fixtures")]
    fn assert_original_render_options(name: &str, output: &str) {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/render-options-source-v090.json"
        ))
        .unwrap();
        let case = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|case| case["name"] == name)
            .unwrap();
        let outer_svg = output
            .split("<svg ")
            .nth(1)
            .unwrap()
            .split('>')
            .next()
            .unwrap();
        for (key, value) in case["svg_attributes"].as_object().unwrap() {
            let attribute = format!("{key}=\"{}\"", value.as_str().unwrap());
            assert!(
                outer_svg.contains(&attribute),
                "{name}: missing {attribute}"
            );
        }
        // d2svg now preserves the pinned Go rough path bytes themselves.
        let document = roxmltree::Document::parse(output).unwrap();
        let expected_paths = case["shape_paths"].as_array().unwrap();
        for path in expected_paths {
            assert!(
                document.descendants().any(|node| {
                    node.has_tag_name("path") && node.attribute("d") == path.as_str()
                }),
                "{name}: missing original rough path {path}"
            );
        }
    }

    #[test]
    fn wasm_source_render_salts_fragment_ids() {
        // Keep this target-identity witness on TALA: the test asserts the
        // salted ID rewrite, while the public source default follows D2's
        // Dagre selection and has a different layout hash.
        let output =
            render_d2_source_impl("a -> b\n", r#"{"engine":"tala","salt":"worker-2"}"#).unwrap();
        assert!(output.contains("<g class=\"YQ==\">"));
        assert!(output.contains("<g class=\"Yg==\">"));
        assert!(output.contains("<g class=\"KGEgLSZndDsgYilbMF0=\">"));
        // d2svg.arrowheadMarkerID compact form (v0.10.1): trim "d2-", base 36, trailing "_".
        assert!(output.contains("id=\"mk-3951373038-1low1sm_\""));
        assert!(output.contains("marker-end=\"url(#mk-3951373038-1low1sm_)\""));
        assert!(output.contains("mask=\"url(#d2-3951373038)\""));
        assert!(output.contains("<mask id=\"d2-3951373038\""));
    }

    #[test]
    fn wasm_source_render_applies_theme_overrides() {
        let output = render_d2_source_impl(
            "a -> b\n",
            r##"{"theme_overrides":{"B1":"#123456","B6":"#abcdef","N1":"#010203"}}"##,
        )
        .unwrap();
        assert!(output.contains("stroke=\"#123456\""));
        assert!(output.contains("fill=\"#abcdef\""));
        assert!(output.contains("fill=\"#010203\""));
    }

    #[test]
    fn explicit_empty_theme_override_maps_clear_source_config() {
        let source = "vars: {d2-config: {theme-overrides: {B1: '#123456'}; dark-theme-overrides: {N1: '#abcdef'}}}\na -> b\n";
        let inherited = render_d2_source_impl(source, r#"{"dark_theme_id":200}"#).unwrap();
        assert!(inherited.contains("#123456"));
        assert!(inherited.contains("#abcdef"));

        let cleared = render_d2_source_impl(
            source,
            r#"{"dark_theme_id":200,"theme_overrides":{},"dark_theme_overrides":{}}"#,
        )
        .unwrap();
        assert!(!cleared.contains("#123456"));
        assert!(!cleared.contains("#abcdef"));
    }

    #[test]
    fn wasm_source_render_embeds_supplied_asset_data() {
        let encoded = base64::engine::general_purpose::STANDARD.encode(b"<svg></svg>");
        let options = format!(r##"{{"asset_data":{{"asset.svg":"{encoded}"}}}}"##);
        let output =
            render_d2_source_impl("a: {shape: image; icon: asset.svg}\n", &options).unwrap();
        assert!(output.contains("href=\"data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=\""));
    }

    #[test]
    fn wasm_source_render_applies_dark_theme_palette_and_overrides() {
        let output = render_d2_source_impl(
            "a -> b\n",
            r##"{"dark_theme_id":200,"dark_theme_overrides":{"N1":"#ffffff"}}"##,
        )
        .unwrap();
        assert!(output.contains("prefers-color-scheme:dark"));
        assert!(output.contains("#CBA6f7"));
        assert!(output.contains("#ffffff"));
    }

    #[test]
    fn renders_markdown_html_in_wasm_boundary() {
        let output = render_markdown_html("**bold** [link](https://example.com)");
        assert!(output.contains("<strong>bold</strong>"));
        assert!(output.contains("href=\"https://example.com\""));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn sequence_outside_actor_exported_geometry_matches_original_successful_targets() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/sequence-outside-actor-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 18);
        for case in cases {
            let (graph, result, _, _, _) =
                source_layout_impl_with_cancellation(case["source"].as_str().unwrap(), "{}", None)
                    .unwrap();
            let expected = case["diagram"]["shapes"].as_array().unwrap();
            assert_eq!(graph.nodes().count(), expected.len());
            for shape in expected {
                let (id, _) = graph
                    .nodes()
                    .find(|(_, node)| node.external_id == shape["id"].as_str().unwrap())
                    .unwrap();
                let actual = result.boxes[&id];
                // Original d2exporter.toShape casts the layout box to int;
                // raw float geometry is a distinct, unqualified contract.
                for (name, value) in [("width", actual.size.width), ("height", actual.size.height)]
                {
                    assert_eq!(
                        value.trunc(),
                        shape[name].as_f64().unwrap(),
                        "{} {name}: {}",
                        shape["id"],
                        case["source"]
                    );
                }
                for (name, value) in [("x", actual.origin.x), ("y", actual.origin.y)] {
                    assert_eq!(
                        value.trunc(),
                        shape["pos"][name].as_f64().unwrap(),
                        "{} {name}: {}",
                        shape["id"],
                        case["source"]
                    );
                }
            }
        }
    }

    #[test]
    fn wasm_markdown_measurer_preserves_source_font_roles_and_line_layout() {
        let measurer = WasmFontGraphMeasurer::bundled().expect("bundled fonts");
        for (label, mono, width, height) in [
            ("# mono heading", true, 231.0, 51.0),
            ("[inner](https://inner.example)", false, 36.0, 24.0),
            ("Kubernetes Integrations", false, 162.0, 24.0),
            (
                "a := 5\nb := a + 7\nfmt.Printf(\"%d\", b)",
                false,
                225.0,
                24.0,
            ),
        ] {
            assert_eq!(
                measurer.markdown_dimensions(label, 16, false, false, mono),
                d2_rs_core::Size { width, height },
                "{label}"
            );
        }
    }

    #[test]
    fn wasm_markdown_measurer_matches_raw_inline_native_dimensions() {
        let measurer = WasmFontGraphMeasurer::bundled().expect("bundled fonts");
        let dimensions = compiler::GraphMeasurer::measure_markdown_label_at_size(
            &measurer,
            "<b>bold</b> <em>italic</em> <s>gone</s> <strike>old</strike><br />line",
            16,
        );
        assert_eq!(dimensions.width, 129.0);
        assert_eq!(dimensions.height, 48.0);
    }

    #[test]
    fn wasm_markdown_measurer_matches_unfetched_image_dimensions() {
        let measurer = WasmFontGraphMeasurer::bundled().expect("bundled fonts");
        let dimensions = compiler::GraphMeasurer::measure_markdown_label_at_size(
            &measurer,
            "before ![build passing](https://example.invalid/status.svg) after",
            16,
        );
        assert_eq!(dimensions.width, 83.0);
        assert_eq!(dimensions.height, 24.0);
    }

    #[test]
    fn returns_source_completions_in_wasm_boundary() {
        let output =
            complete_d2_source_impl("node: {shape: }", r#"{"line":0,"column":14}"#).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(
            output
                .as_array()
                .unwrap()
                .iter()
                .any(|item| item["label"] == "rectangle")
        );
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn legacy_completion_export_uses_utf16_columns() {
        let master: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/render-regressions-master.json"
        ))
        .unwrap();
        let expected = |name: &str| {
            master["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["kind"] == "completion" && row["name"] == name)
                .unwrap()["got"]
                .clone()
        };
        assert!(!completion_items("node: {shape: }", 0, 14, PositionEncoding::Utf16).is_empty());
        let output: serde_json::Value = serde_json::from_str(&get_completions(
            Some("node: {shape: }".to_owned()),
            Some(0),
            Some(14),
        ))
        .unwrap();
        assert_eq!(output, expected("ascii-completion"));

        let unicode_source = "\"😀\".node: {shape: }";
        let output: serde_json::Value = serde_json::from_str(&get_completions(
            Some(unicode_source.to_owned()),
            Some(0),
            Some(unicode_source.encode_utf16().count() as u32 - 1),
        ))
        .unwrap();
        assert_eq!(output, expected("unicode-completion"));
    }

    #[test]
    fn returns_board_path_in_wasm_boundary() {
        let output = board_at_position_json_impl(
            "layers: {\n  one: { service: api }\n}\n",
            r#"{"line":1,"column":15}"#,
        )
        .unwrap();
        assert_eq!(output, r#"["layers","one"]"#);
    }

    #[test]
    fn preserves_nil_board_path_in_both_wasm_boundaries() {
        let source = "x -> y\nlayers: { basic: { a -> b } }\n";
        let output = board_at_position_json_impl(source, r#"{"line":0,"column":0}"#).unwrap();
        assert_eq!(output, "null");

        let legacy: serde_json::Value = serde_json::from_str(&get_board_at_position(
            Some(source.to_owned()),
            Some(0.0),
            Some(0.0),
        ))
        .unwrap();
        assert!(legacy["data"]["boardPath"].is_null());
        assert_eq!(legacy["data"]["err"], "");
    }

    // Expected responses are the pinned Go d2.wasm getBoardAtPosition and
    // getRefRanges outputs for the same calls.
    #[test]
    fn legacy_board_position_matches_go_positions_and_diagnostics() {
        let call = |source: &str, line: f64, column: f64| {
            serde_json::from_str::<serde_json::Value>(&get_board_at_position(
                Some(source.to_owned()),
                Some(line),
                Some(column),
            ))
            .unwrap()
        };
        assert_eq!(
            call("a: {", 0.0, 0.0),
            serde_json::json!({"data": {"boardPath": null, "err": "1:4: maps must be terminated with }"}})
        );
        // UTF-8 byte columns: `{` follows three bytes of 雪.
        assert_eq!(
            call("雪: {", 0.0, 0.0)["data"]["err"],
            "1:6: maps must be terminated with }"
        );
        assert_eq!(
            call("layers: {\"雪雪\": {b}}", 0.0, 20.0)["data"]["boardPath"],
            serde_json::json!(["layers", "雪雪"])
        );
        // Signed, truncated coordinates: column -1 precedes `one`'s map.
        let source = "layers: {\n one: {\n  b\n }\n}";
        assert!(call(source, 1.0, -1.0)["data"]["boardPath"].is_null());
        assert_eq!(
            call(source, 2.7, -1.0)["data"]["boardPath"],
            serde_json::json!(["layers", "one"])
        );
    }

    #[test]
    fn legacy_reference_ranges_return_go_lookup_errors() {
        let call = |files: &str, path: &str, key: &str, board: &str| {
            serde_json::from_str::<serde_json::Value>(&get_ref_ranges(
                Some(files.to_owned()),
                Some(path.to_owned()),
                Some(key.to_owned()),
                Some(board.to_owned()),
            ))
            .unwrap()["error"]["message"]
                .clone()
        };
        assert_eq!(call(r#"{"index":"a"}"#, "", "a", "[]"), "\"\" not found");
        assert_eq!(
            call(r#"{"index":"a: {"}"#, "index", "a", "[]"),
            "index:1:4: maps must be terminated with }"
        );
        assert_eq!(
            call(r#"{"index":"...@x"}"#, "index", "a", "[]"),
            "index:1:1: failed to import \"x.d2\": file does not exist"
        );
        // The board is resolved before the key is parsed.
        assert_eq!(
            call(r#"{"index":"a"}"#, "index", "", r#"["x","y"]"#),
            "board \"[x y]\" not found"
        );
        assert_eq!(
            call(r#"{"index":"a"}"#, "index", "(a)", "[]"),
            // v0.10.0 parseEdgeGroup rejects a group without a connection,
            // and ParseMapKey reports parse errors before the empty key.
            "failed to parse map key \"(a)\": 1:1: edge groups must contain a connection"
        );
    }

    #[test]
    fn returns_reference_ranges_in_wasm_boundary() {
        let output = reference_ranges_json_impl("a: hello\nb: a\n", "a").unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(!output["references"].as_array().unwrap().is_empty());
        assert!(output["imports"].is_null());
    }

    #[test]
    fn preserves_nil_reference_slices_in_both_wasm_boundaries() {
        let output = reference_ranges_json_impl("a: hello\n", "missing").unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(output["references"].is_null());
        assert!(output["imports"].is_null());

        let legacy: serde_json::Value = serde_json::from_str(&get_ref_ranges(
            Some(r#"{"index.d2":"a: hello\n"}"#.to_owned()),
            Some("index.d2".to_owned()),
            Some("missing".to_owned()),
            Some("[]".to_owned()),
        ))
        .unwrap();
        assert!(legacy["data"]["ranges"].is_null());
        assert!(legacy["data"]["importRanges"].is_null());
    }

    #[test]
    fn returns_virtual_filesystem_reference_ranges_in_wasm_boundary() {
        let request = serde_json::json!({
            "path": "index.d2",
            "files": {
                "index.d2": "...@ok\nhi\nhey: @ok\n",
                "ok.d2": "what\nlala\nokay\n"
            },
            "key": "okay"
        });
        let output = reference_ranges_files_json_impl(&request.to_string()).unwrap();
        let output: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert!(
            output["references"][0]
                .as_str()
                .unwrap()
                .starts_with("ok.d2,")
        );
        assert_eq!(output["imports"].as_array().unwrap().len(), 1);
    }
}

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod sequence_actor_label_policy_tests;

#[cfg(all(test, feature = "oracle-fixtures"))]
mod sequence_target_export_tests;

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod sequence_span_export_tests;

#[cfg(all(test, feature = "oracle-fixtures"))]
mod sequence_fault_tests;

#[cfg(all(test, feature = "oracle-fixtures"))]
mod math_nil_child_tests;

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod root_structured_tests;

#[cfg(test)]
mod public_diagnostic_tests;

#[cfg(test)]
mod legacy_helper_tests;

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod public_option_tests;

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod public_graph_root_tests;

// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod public_graph_inheritance_tests;
// Reads regenerated oracle fixtures (docs/FIXTURES.md).
#[cfg(all(test, feature = "oracle-fixtures"))]
mod public_graph_object_tests;

#[cfg(test)]
mod board_fault_tests {
    use super::*;
    #[test]
    fn former_go_panics_compile_as_in_v0_10_0() {
        // v0.10.0 stepBase skips a mapless step (d2ir/compile.go stepBase),
        // so a step after a scalar step builds on the board.
        assert!(compile_d2_target_json_impl("steps: { a: 1; b: { x } }", "{}").is_ok());
        // v0.10.0 parse.go resets the stale lastPatternIndex; the input now
        // fails with an ordinary compile diagnostic instead of a recovered panic.
        let source = "a: x*${x}a*";
        let fault = compile_d2_target_json_typed(source, "{}").unwrap_err();
        assert!(!matches!(fault, SourceCompileError::Other(_)));
        let message = fault.public_message();
        assert!(message.contains("could not resolve variable"), "{message}");
        assert!(compile_d2_target_json_impl("a -> b", "{}").is_ok());
    }
}

#[cfg(test)]
mod public_compile_motion_tests {
    use super::*;

    fn compile(source: &str) -> serde_json::Value {
        let request = serde_json::json!({"fs": {"index": source}, "options": {}});
        let json = compile_d2_public_request_json_impl(&request.to_string()).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    fn collect<'a>(
        value: &'a serde_json::Value,
        found: &mut Vec<&'a serde_json::Map<String, serde_json::Value>>,
        keep: &dyn Fn(&serde_json::Map<String, serde_json::Value>) -> bool,
    ) {
        match value {
            serde_json::Value::Object(fields) => {
                if keep(fields) {
                    found.push(fields);
                }
                fields
                    .values()
                    .for_each(|child| collect(child, found, keep));
            }
            serde_json::Value::Array(items) => {
                items.iter().for_each(|child| collect(child, found, keep));
            }
            _ => {}
        }
    }

    fn compile_with(source: &str, options: serde_json::Value) -> serde_json::Value {
        let request = serde_json::json!({"fs": {"index": source}, "options": options});
        let json = compile_d2_public_request_json_impl(&request.to_string()).unwrap();
        serde_json::from_str(&json).unwrap()
    }

    #[test]
    fn public_render_svg_keeps_the_linked_layer_transition() {
        // d2wasm.RenderSVG renders the compiled root with its Config, where
        // d2animate.LayerDuration finds animate-duration (functions.go
        // RenderSVG and render), from the request or from the source.
        let render = |config: &str, options: serde_json::Value| {
            let request = serde_json::json!({
                "fs": {"index": format!("{config}a: {{link: layers.l}}\nlayers: {{l: {{b}}}}\n")},
                "options": options,
            });
            render_d2_public_request_svg_impl(&request.to_string())
                .unwrap()
                .unwrap()
        };
        let cut = render(
            "",
            serde_json::json!({"target": "*", "animateInterval": 1000}),
        );
        let requested = render(
            "",
            serde_json::json!({"target": "*", "animateInterval": 1000, "animateDuration": 300}),
        );
        assert!(
            requested != cut,
            "animateDuration did not reach the renderer"
        );
        let authored = "vars: {d2-config: {animate-duration: 300}}\n";
        let configured = render(
            authored,
            serde_json::json!({"target": "*", "animateInterval": 1000}),
        );
        let overridden = render(
            authored,
            serde_json::json!({"target": "*", "animateInterval": 1000, "animateDuration": 0}),
        );
        assert!(
            configured != overridden,
            "animate-duration did not reach the renderer"
        );
    }

    #[test]
    fn sampled_scenario_loses_continuity_when_a_layer_intervenes() {
        // d2lib sampleBoardTransitions clears a scenario's LayoutContinuity
        // when a layer was shown after its parent (grid_steps.go:68-85).
        let continued = |source: &str| -> Vec<String> {
            let response = compile_with(
                source,
                serde_json::json!({
                    "layout": "tala", "target": "*", "animateInterval": 900, "animateDuration": 200,
                }),
            );
            let mut boards = Vec::new();
            collect(&response, &mut boards, &|fields| {
                fields.get("layoutContinuity") == Some(&serde_json::json!(true))
                    && !fields.contains_key("tweenFrames")
            });
            let mut names: Vec<_> = boards
                .iter()
                .filter_map(|board| board["name"].as_str().map(str::to_owned))
                .collect();
            names.sort();
            names.dedup();
            names
        };
        assert_eq!(
            continued(
                "a -> b\nlayers: {l1: {c -> d}}\nscenarios: {s1: {a.style.fill: red}}\nsteps: {st1: {b -> c}}\n"
            ),
            ["st1"]
        );
        assert_eq!(
            continued("a -> b\nscenarios: {s1: {a.style.fill: red}}\n"),
            ["s1"]
        );
    }

    #[test]
    fn compile_joins_class_lassos_and_marks_caption_cues() {
        // d2exporter.Export runs groupLassos and then marks the shapes a
        // caption names (export.go:39-78, 152-173).
        let marks = |source: &str| -> Vec<(String, serde_json::Value)> {
            let response = compile_with(source, serde_json::json!({}));
            let mut shapes = Vec::new();
            collect(&response, &mut shapes, &|fields| {
                fields.contains_key("pos") && fields.get("id").is_some_and(|id| id != "")
            });
            let mut marks: Vec<_> = shapes
                .iter()
                .map(|shape| {
                    let mut mark = shape.get("annotation").cloned().unwrap_or_default();
                    if let Some(fields) = mark.as_object_mut() {
                        fields.retain(|key, _| !key.starts_with("label"));
                    }
                    (shape["id"].as_str().unwrap().to_owned(), mark)
                })
                .collect();
            marks.sort_by(|a, b| a.0.cmp(&b.0));
            marks.dedup();
            marks
        };
        assert_eq!(
            marks(
                "classes: {async: {annotation: note {shape: lasso}}}\n\
                 q: {class: async}\nw: {class: async}\nq -> w\n"
            ),
            [
                (
                    "q".to_owned(),
                    serde_json::json!({"shape": "lasso", "members": ["w"]})
                ),
                ("w".to_owned(), serde_json::Value::Null),
            ]
        );
        assert_eq!(
            marks("a -> b\nc: {d}\nannotation: |md Ask [a](a), then [c](c). |\n"),
            [
                ("a".to_owned(), serde_json::json!({"shape": "circle"})),
                ("b".to_owned(), serde_json::Value::Null),
                ("c".to_owned(), serde_json::json!({"shape": "brace"})),
                ("c.d".to_owned(), serde_json::Value::Null),
            ]
        );
    }

    #[test]
    fn public_compile_replays_geometry_along_the_board_chain() {
        // d2wasm compiles with LayoutReuse (functions.go:292). ELK's
        // self-loop label move reads the border radius, which the layout
        // signature leaves out, so each step replays the geometry of the
        // board it follows: s1 the root's last sample, s2 its own last
        // sample, which replayed s1 (d2.go:196-306).
        let body = "a -> a: a fairly long loop label text\nb\n";
        let source = format!(
            "vars: {{d2-config: {{animate-interval: 800ms; animate-duration: 300ms}}}}\n{body}\
             steps: {{\n  s1: {{(a -> a)[0].style.border-radius: 0}}\n  \
             s2: {{(a -> a)[0].style.border-radius: 20}}\n}}\n"
        );
        // Every diagram, with its samples: the root, s1 and s2.
        let geometries = |response: &serde_json::Value| {
            let mut diagrams = Vec::new();
            collect(response, &mut diagrams, &|fields| {
                fields.contains_key("shapes")
                    && fields
                        .get("connections")
                        .is_some_and(|edges| edges[0].get("route").is_some())
            });
            diagrams
                .into_iter()
                .map(|diagram| {
                    let edge = &diagram["connections"][0];
                    (edge["route"].clone(), edge["labelPercentage"].clone())
                })
                .collect::<Vec<_>>()
        };
        let chain = geometries(&compile_with(&source, serde_json::json!({"layout": "elk"})));
        assert!(chain.len() > 3, "{chain:?}");
        assert!(
            chain.iter().all(|geometry| *geometry == chain[0]),
            "{chain:?}"
        );
        // Laid out on its own, the s2 board's label moves.
        let fresh = geometries(&compile_with(
            &format!("{body}(a -> a)[0].style.border-radius: 20\n"),
            serde_json::json!({"layout": "elk"}),
        ));
        assert_eq!(fresh.len(), 1);
        assert_ne!(fresh[0], chain[0]);
        // A single requested target follows the same chain.
        let target = geometries(&compile_with(
            &source,
            serde_json::json!({"layout": "elk", "target": "steps.s2"}),
        ));
        assert!(!target.is_empty());
        assert!(
            target.iter().all(|geometry| *geometry == chain[0]),
            "{target:?}"
        );
    }

    #[test]
    fn board_predecessors_follow_d2lib_traversal() {
        let context = compile_source_context(
            "x\nlayers: {l: {y}}\nscenarios: {c: {z}}\nsteps: {a: {u}; b: {v; steps: {i: {w}}}}\n",
            &SourceLayoutOptions::default(),
        )
        .unwrap();
        let targets = compiler::board_targets(&context.0, context.1);
        let board = |path: &str| targets.iter().find(|(p, _)| p == path).unwrap().1;
        let predecessors = board_predecessors(&targets, context.1);
        let predecessor = |path: &str| predecessors.get(&board(path)).copied();
        assert_eq!(predecessor("layers.l"), None);
        assert_eq!(predecessor("scenarios.c"), Some(context.1));
        assert_eq!(predecessor("steps.a"), Some(context.1));
        assert_eq!(predecessor("steps.b"), Some(board("steps.a")));
        assert_eq!(predecessor("steps.b.steps.i"), Some(board("steps.b")));
        assert_eq!(predecessors.get(&context.1), None);
        assert_eq!(predecessors.len(), 4);
    }

    #[test]
    fn public_compile_exports_incoming_step_samples() {
        // d2wasm.Compile requests tweens (functions.go:260) and
        // d2lib.compileBoard exports each sample with its step (d2.go:199).
        let response = compile(
            "vars: {d2-config: {animate-interval: 1000; animate-duration: 80}; w: 100}\n\
             a: {width: ${w}}\n\
             steps: {grow: {vars: {w: 300}}}\n",
        );
        let mut boards = Vec::new();
        collect(&response, &mut boards, &|fields| {
            fields.contains_key("tweenFrames")
        });
        assert!(!boards.is_empty(), "{response}");
        for board in boards {
            assert_eq!(board["tweenDurationMS"], 80);
            let frames = board["tweenFrames"].as_array().unwrap();
            // Pinned Go d2target.TweenFrameCount rounds 80 ms up to five
            // samples at 60 Hz.
            assert_eq!(frames.len(), 5);
            for frame in frames {
                assert_eq!(frame["name"], "grow");
                assert!(frame.get("config").is_none());
                assert!(frame.get("explicitDefaultStrokeWidths").is_none());
                assert_eq!(frame["shapes"].as_array().unwrap().len(), 1);
            }
            let widths: Vec<_> = frames
                .iter()
                .map(|f| f["shapes"][0]["width"].as_i64().unwrap())
                .collect();
            // Go d2ir.appendGeometryChange eases the resolved width endpoints.
            assert_eq!(widths, [100, 106, 151, 249, 294]);
        }
    }

    #[test]
    fn public_compile_keeps_fractional_pins_and_their_wire_ports() {
        // d2lib/pin_motion_test.go checks an aliased left pin and a direct
        // top pin, both sampled on the eased geometry clock.
        let source = "vars: {x: 10; x-alias: ${x}; d2-config: {animate-duration: 100ms; animate-interval: 150ms}}
            a: \"\" {left: \"${x-alias}\"; top: 20; width: 40; height: 40}
            b: \"\" {left: 210; top: 20; width: 40; height: 40}
            a -> b
            steps: {move: {vars.x: 13; b.top: 23}}";
        let frames = |engine| {
            let response = compile_with(source, serde_json::json!({"layout": engine}));
            let mut boards = Vec::new();
            collect(&response, &mut boards, &|fields| {
                fields.contains_key("tweenFrames")
            });
            assert_eq!(boards.len(), 1, "{response}");
            assert!(
                boards[0]["shapes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|s| s.get("motionOffset").is_none())
            );
            boards[0]["tweenFrames"].as_array().unwrap().clone()
        };
        let tala = frames("tala");
        let dagre = frames("dagre");
        assert_eq!(tala.len(), 6);
        assert_eq!(dagre.len(), 6);
        let first_route = tala[0]["connections"][0]["route"].as_array().unwrap();
        for (frame, distance) in
            tala.iter()
                .zip([0.0, 1.0 / 18.0, 4.0 / 9.0, 1.5, 23.0 / 9.0, 53.0 / 18.0])
        {
            let coord = |point: &serde_json::Value, axis: &str| point[axis].as_f64().unwrap();
            let a = &frame["shapes"][0];
            let b = &frame["shapes"][1];
            assert_eq!(a["id"], "a");
            assert_eq!(b["id"], "b");
            assert!(
                (coord(&a["pos"], "x") + coord(&a["motionOffset"], "x") - 10.0 - distance).abs()
                    < 1e-9
            );
            assert!(
                (coord(&b["pos"], "y") + coord(&b["motionOffset"], "y") - 20.0 - distance).abs()
                    < 1e-9
            );
        }
        // The second sample rounds to the first layout's pins. Its only
        // geometric change is the exported subpixel movement at each port.
        let second_route = tala[1]["connections"][0]["route"].as_array().unwrap();
        for (first, second, axis) in [
            (&first_route[0], &second_route[0], "x"),
            (
                first_route.last().unwrap(),
                second_route.last().unwrap(),
                "y",
            ),
        ] {
            let movement = second[axis].as_f64().unwrap() - first[axis].as_f64().unwrap();
            assert!((movement - 1.0 / 18.0).abs() < 1e-9);
        }
        assert!(dagre.iter().all(|frame| {
            frame["shapes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|s| s.get("motionOffset").is_none())
        }));
    }

    #[test]
    fn public_compile_samples_grid_step_motion_after_layout() {
        // d2lib.compileInput runs sampleBoardTransitions on the laid-out
        // diagram (d2.go:126-136): a cell leaving a grid moves the survivors,
        // so the step gains grid motion samples (grid_steps.go:51).
        let response = compile(
            "vars: {d2-config: {animate-interval: 1s; animate-duration: 400ms}}\n\
             grid-columns: 1\na\nb\nsteps: {s: {a: null}}\n",
        );
        let mut boards = Vec::new();
        collect(&response, &mut boards, &|fields| {
            fields.get("gridMotion") == Some(&serde_json::json!(true))
        });
        assert_eq!(boards.len(), 1, "{response}");
        let step = boards[0];
        assert_eq!(step["name"], "s");
        assert_eq!(step["tweenDurationMS"], 400);
        assert!(!step["tweenFrames"].as_array().unwrap().is_empty());
        // The sampler marks diagrams only; the source graph keeps its own
        // folder flag and the root board has no incoming transition.
        assert!(response["diagram"].get("gridMotion").is_none());
    }

    #[test]
    fn public_render_svg_samples_only_animated_targets() {
        // d2wasm.RenderSVG requests tweens only for `*`/`.*` targets
        // (functions.go:241-247); request options carry the target.
        let options = |extra: serde_json::Value| {
            let mut request = serde_json::json!({"fs": {"index": "a"}, "options": {}});
            request["options"] = extra;
            public_compile_request::prepare_request(&request.to_string(), true)
                .unwrap()
                .into_source_options()
                .0
        };
        let enabled = |extra: serde_json::Value| public_svg_animation(&options(extra)).enabled;
        assert_eq!(enabled(serde_json::json!({})), Some(false));
        assert_eq!(enabled(serde_json::json!({"target": "x"})), Some(false));
        assert_eq!(enabled(serde_json::json!({"target": "*"})), None);
        assert_eq!(
            enabled(serde_json::json!({"target": "*", "animateInterval": 1500})),
            Some(true)
        );
        assert_eq!(
            enabled(serde_json::json!({"target": "a.*", "animateInterval": 0})),
            Some(false)
        );
    }

    #[test]
    fn ascii_public_compile_skips_step_samples() {
        let request = serde_json::json!({
            "fs": {"index": "vars: {d2-config: {animate-interval: 1000; animate-duration: 80}; w: 100}\na: {width: ${w}}\nsteps: {grow: {vars: {w: 300}}}\n"},
            "options": {"ascii": true},
        });
        let json = compile_d2_public_request_json_impl(&request.to_string()).unwrap();
        assert!(!json.contains("tweenFrames"), "{json}");
    }

    #[test]
    fn public_compile_render_options_include_animate_progress() {
        // d2js RenderOptions always emits animateProgress. The color is
        // omitempty and sits between that boolean and salt.
        let options = |response: &serde_json::Value| {
            response["target"]["source_render_options"]
                .as_object()
                .unwrap()
                .clone()
        };
        let absent = options(&compile("x"));
        assert_eq!(absent["animateProgress"], serde_json::Value::Null);
        assert!(absent.get("animateProgressColor").is_none());
        let keys: Vec<_> = absent.keys().cloned().collect();
        let interval = keys
            .iter()
            .position(|key| key == "animateInterval")
            .unwrap();
        assert_eq!(keys[interval + 1], "animateProgress");
        assert_eq!(keys[interval + 2], "salt");
        let set = options(&compile_with(
            "x",
            serde_json::json!({"animateProgress": false, "animateProgressColor": "#abc"}),
        ));
        assert_eq!(set["animateProgress"], false);
        assert_eq!(set["animateProgressColor"], "#abc");
        let keys: Vec<_> = set.keys().cloned().collect();
        let interval = keys
            .iter()
            .position(|key| key == "animateInterval")
            .unwrap();
        assert_eq!(
            &keys[interval..interval + 4],
            [
                "animateInterval".to_owned(),
                "animateProgress".to_owned(),
                "animateProgressColor".to_owned(),
                "salt".to_owned(),
            ]
        );
        let error = compile_d2_public_request_json_impl(
            &serde_json::json!({
                "fs": {"index": "x"},
                "options": {"animateProgressColor": "transparent"}
            })
            .to_string(),
        )
        .unwrap_err();
        assert_eq!(
            error.public_message(),
            "animateProgressColor: expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"transparent\""
        );
    }

    #[test]
    fn graph_objects_carry_the_grid_fit_cloud_aspect_ratio() {
        // FitToGraph replaces the compiler's cloud ratio (d2layouts.go:848);
        // the graph object and the exported shape share that value.
        let response = compile("c: {shape: cloud; grid-columns: 2; a; b; c; d}\n");
        let mut records = Vec::new();
        collect(&response, &mut records, &|fields| {
            fields.contains_key("contentAspectRatio")
        });
        assert!(
            records.iter().any(|fields| fields.contains_key("box")),
            "{response}"
        );
        assert!(
            records.iter().any(|fields| fields.contains_key("pos")),
            "{response}"
        );
        let ratios: std::collections::BTreeSet<_> = records
            .iter()
            .map(|fields| fields["contentAspectRatio"].to_string())
            .collect();
        assert_eq!(ratios.len(), 1, "{ratios:?}");
    }
}

#[cfg(test)]
mod public_validate_tests {
    use super::*;

    fn report(request: serde_json::Value) -> Result<serde_json::Value, String> {
        let json = validate_d2_public_request_json_impl(&request.to_string())?;
        Ok(serde_json::from_str(&json).unwrap())
    }

    #[test]
    fn validate_returns_utf16_source_diagnostics() {
        assert_eq!(
            validate_d2_public_request_json_impl(r#"{"fs":{"index":"x -> y"}}"#).unwrap(),
            r#"{"format_version":"1.0","valid":true,"error_count":0,"warning_count":0,"diagnostics":[]}"#
        );
        // d2compiler.Validate with UTF16Pos. `🚀` is two UTF-16 units and four
        // UTF-8 bytes, so the CLI column is 7 and this column is 5.
        assert_eq!(
            report(serde_json::json!({"fs": {"index": "🚀: {\n"}})).unwrap(),
            serde_json::json!({
                "format_version": "1.0",
                "valid": false,
                "error_count": 1,
                "warning_count": 0,
                "diagnostics": [{
                    "severity": "error",
                    "file": "index",
                    "line": 1,
                    "column": 5,
                    "end_line": 2,
                    "end_column": 1,
                    "message": "maps must be terminated with }"
                }]
            })
        );
        // `🚀` shifts the CLI's UTF-8 column 21 down by two code units.
        let opacity =
            report(serde_json::json!({"fs": {"index": "🚀.style.opacity: 2\n"}})).unwrap();
        assert_eq!(opacity["diagnostics"][0]["column"], 19);
        assert_eq!(opacity["diagnostics"][0]["end_column"], 20);
        assert_eq!(
            opacity["diagnostics"][0]["message"],
            "expected \"opacity\" to be a number between 0.0 and 1.0"
        );
        // `é` is one UTF-16 unit and two UTF-8 bytes: CLI column 22, here 21.
        let cafe = report(serde_json::json!({"fs": {"index": "café.style.opacity: 2\n"}})).unwrap();
        assert_eq!(cafe["diagnostics"][0]["column"], 21);
        assert_eq!(cafe["diagnostics"][0]["end_column"], 22);
    }

    #[test]
    fn validate_reports_source_warnings() {
        // d2compiler.Validate sets CheckSourceWarnings and collects what
        // emitWarnings delivers (validate.go:73-78).
        let codes = |report: &serde_json::Value| -> Vec<(String, i64)> {
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .map(|diagnostic| {
                    (
                        diagnostic
                            .get("code")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or("error")
                            .to_owned(),
                        diagnostic["line"].as_i64().unwrap(),
                    )
                })
                .collect()
        };
        assert_eq!(
            report(serde_json::json!({"fs": {"index": "t: {shape: sql_table}\n"}})).unwrap(),
            serde_json::json!({
                "format_version": "1.0",
                "valid": true,
                "error_count": 0,
                "warning_count": 1,
                "diagnostics": [{
                    "severity": "warning",
                    "code": "deprecated-shape-name",
                    "file": "index",
                    "line": 1,
                    "column": 12,
                    "end_line": 1,
                    "end_column": 21,
                    "message": "shape \"sql_table\" is deprecated and will be removed in D2 1.0. Use \"sql-table\" instead."
                }]
            })
        );
        // Graph errors keep the deprecations that do not overlap them
        // (d2compiler/warnings.go:146-183).
        let mixed = report(serde_json::json!({"fs": {"index":
            "a: {shape: sql_table; near: zzz}\nb.shape: stored_data\nb.near: nope\nc: {shape: sql_table}\n"
        }}))
        .unwrap();
        assert_eq!(mixed["valid"], false);
        assert_eq!(mixed["error_count"], 2);
        assert_eq!(mixed["warning_count"], 3);
        assert_eq!(
            codes(&mixed),
            [
                ("deprecated-shape-name".to_owned(), 1),
                ("error".to_owned(), 1),
                ("deprecated-shape-name".to_owned(), 2),
                ("error".to_owned(), 3),
                ("deprecated-shape-name".to_owned(), 4),
            ]
        );
        // An IR error returns before emitWarnings runs.
        let failed = report(serde_json::json!({"fs": {"index":
            "a: {shape: sql_table}\nb: @missing\n"
        }}))
        .unwrap();
        assert_eq!(failed["warning_count"], 0);
        assert_eq!(codes(&failed), [("error".to_owned(), 2)]);
    }

    #[test]
    fn validate_reports_authored_grid_gaps_only_when_unused_across_boards() {
        // d2compiler/warn_objects_test.go checks that a scenario can use its
        // inherited gap, while an independent layer needs its own setting.
        let source = "panel.grid-gap: 32\nscenarios.tiled: {panel.grid-columns: 1}\nlayers.other.panel.grid-gap: 7\n";
        let actual = report(serde_json::json!({"fs": {"index": source}})).unwrap();
        assert_eq!(
            actual,
            serde_json::json!({
                "format_version": "1.0",
                "valid": true,
                "error_count": 0,
                "warning_count": 1,
                "diagnostics": [{
                    "severity": "warning",
                    "code": "grid-gap-without-grid",
                    "file": "index",
                    "line": 3,
                    "column": 1,
                    "end_line": 3,
                    "end_column": 31,
                    "message": "grid-gap has no effect here. Set grid-columns or grid-rows on this container, or remove grid-gap."
                }]
            })
        );
    }

    #[test]
    fn validate_rejects_request_failures_and_resolves_memory_imports() {
        assert_eq!(
            validate_d2_public_request_json_impl("{}").unwrap_err(),
            "missing 'fs' field in input JSON"
        );
        assert_eq!(
            validate_d2_public_request_json_impl(r#"{"fs":{}}"#).unwrap_err(),
            "missing 'index' file in input fs"
        );
        assert_eq!(
            validate_d2_public_request_json_impl(
                r#"{"fs":{"index":"a"},"options":{"layout":"missing"}}"#
            )
            .unwrap_err(),
            "layout option 'missing' not recognized"
        );
        assert_eq!(
            validate_d2_public_request_json_impl(
                r#"{"fs":{"index":"a"},"options":{"warn":["missing"]}}"#
            )
            .unwrap_err(),
            "unknown opt-in warning \"missing\" (choose unmatched-glob or overwritten-style)"
        );
        // Known opt-in names are accepted.
        assert_eq!(
            report(serde_json::json!({
                "fs": {"index": "x -> y"},
                "options": {"layout": "elk", "warn": ["unmatched-glob", "overwritten-style"]}
            }))
            .unwrap()["valid"],
            true
        );
        assert_eq!(
            report(serde_json::json!({
                "fs": {
                    "index": "...@shared\nx -> y\n",
                    "shared.d2": "x.shape: circle\n"
                }
            }))
            .unwrap()["valid"],
            true
        );
        let missing =
            report(serde_json::json!({"fs": {"index": "...@missing\nx -> y\n"}})).unwrap();
        assert_eq!(missing["valid"], false);
        assert_eq!(
            missing["diagnostics"][0]["message"],
            "failed to import \"missing.d2\": file does not exist"
        );
    }
}
