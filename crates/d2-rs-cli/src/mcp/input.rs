// SPDX-License-Identifier: MPL-2.0
//! D2 d2cli/mcp_input.go and mcp_check.go.
use super::{failure, plural, quote, status, text};
use d2_rs_core::ast::{self, Child, Shared};
use d2_rs_language::{ParseContextError, compiler, format, parse_with_context};
use d2_rs_scenebuild::ImageLocalFiles;
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

const MAX_SOURCE: usize = 1 << 20;
const EXPECT_D2: &str = "localfile: access denied: expected a .d2 file";

pub(super) struct Source {
    pub path: String,
    pub bytes: Vec<u8>,
    pub inline: bool,
}

pub(super) fn root_policy(root: &str) -> Result<ImageLocalFiles, String> {
    if root.is_empty() {
        return Ok(ImageLocalFiles::Denied);
    }
    let invalid = || super::command_line::usage(format!("--root: {root} is not a directory"));
    let root = std::env::current_dir().map_err(|_| invalid())?.join(root);
    let root = super::super::clean_asset_path(&root);
    if !root.is_dir() {
        return Err(invalid());
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return ImageLocalFiles::rooted(&root).map_err(|error| error.to_string());
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    Err("rooted MCP source access is unavailable on this platform".into())
}

pub(super) fn resolve(files: &ImageLocalFiles, args: &Value) -> Result<Source, String> {
    let root = files.root_path().unwrap_or_else(|| Path::new(""));
    let (source, path) = match (args["source"].as_str(), args["path"].as_str()) {
        (None, None) => return Err(r#"pass the D2 text in "source" or a file in "path""#.into()),
        (Some(_), Some(_)) => return Err(r#"pass only one of "source" and "path""#.into()),
        (Some(source), None) => {
            if source.len() > MAX_SOURCE {
                return Err("source is larger than 1 MiB".into());
            }
            return Ok(Source {
                path: root.join("inline.d2").to_string_lossy().into_owned(),
                bytes: source.as_bytes().to_vec(),
                inline: true,
            });
        }
        (None, Some(path)) if files.root_path().is_some() => (path, root.join(path)),
        (None, Some(_)) => {
            return Err(r#"file access is disabled. Pass the D2 text in "source", or start the server with --root DIR"#.into());
        }
    };
    let path = super::super::clean_asset_path(&path);
    let fail = |error: String| format!("cannot read {source}: {error}");
    let file = open_source(files, &path).map_err(fail)?;
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| fail(error.to_string()))?;
    if bytes.len() > MAX_SOURCE {
        return Err("file is larger than 1 MiB".into());
    }
    if let Some(body) = bytes.strip_prefix(b"\xff\xfe") {
        let mut decoded = Vec::new();
        Utf16::new(body)
            .read_to_end(&mut decoded)
            .map_err(|error| fail(error.to_string()))?;
        bytes = decoded;
    }
    Ok(Source {
        path: path.to_string_lossy().into_owned(),
        bytes,
        inline: false,
    })
}

fn d2_extension(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("d2"))
        || path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".d2"))
}

fn open_source(files: &ImageLocalFiles, path: &Path) -> Result<File, String> {
    let root = files
        .root_path()
        .ok_or("localfile: access denied: local-file access is disabled")?;
    let relative = path.strip_prefix(root).map_err(|_| {
        format!(
            "localfile: access denied: {} is outside configured root {}",
            quote(&path.to_string_lossy()),
            quote(&root.to_string_lossy())
        )
    })?;
    if !d2_extension(relative) {
        return Err(EXPECT_D2.into());
    }
    let file = files.open(path).map_err(|error| {
        if error.unavailable {
            format!("statat {}: no such file or directory", relative.display())
        } else {
            error.to_string()
        }
    })?;
    // Verify the descriptor actually acquired under the retained root. A
    // requested .d2 path may be a symlink to a file of a different type.
    let opened = opened_path(&file).map_err(|_| "localfile: access denied".to_owned())?;
    if !d2_extension(&opened) {
        return Err(EXPECT_D2.into());
    }
    Ok(file)
}

#[cfg(target_os = "linux")]
fn opened_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_os = "macos")]
fn opened_path(file: &File) -> io::Result<PathBuf> {
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
    let mut path = [0u8; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH writes at most MAXPATHLEN bytes to the supplied buffer.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) };
    if result == -1 {
        return Err(io::Error::last_os_error());
    }
    let len = path
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(path.len());
    Ok(PathBuf::from(std::ffi::OsStr::from_bytes(&path[..len])))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn opened_path(_: &File) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

// The D2 parser otherwise counts UTF-16 columns when it sees a BOM. Decode
// imported files as a stream so the compiler still controls how much it reads.
struct Utf16<R> {
    input: io::Bytes<R>,
    next: Option<u16>,
    utf8: [u8; 4],
    start: usize,
    end: usize,
}

impl<R: BufRead> Utf16<R> {
    fn new(input: R) -> Self {
        Self {
            input: input.bytes(),
            next: None,
            utf8: [0; 4],
            start: 0,
            end: 0,
        }
    }

    fn word(&mut self) -> io::Result<Option<u16>> {
        let Some(low) = self.input.next().transpose()? else {
            return Ok(None);
        };
        Ok(Some(match self.input.next().transpose()? {
            Some(high) => u16::from_le_bytes([low, high]),
            None => 0xfffd,
        }))
    }

    fn character(&mut self) -> io::Result<Option<char>> {
        let first = match self.next.take() {
            Some(word) => word,
            None => match self.word()? {
                Some(word) => word,
                None => return Ok(None),
            },
        };
        if let Some(c) = char::from_u32(u32::from(first)) {
            return Ok(Some(c));
        }
        if (0xd800..0xdc00).contains(&first)
            && let Some(second) = self.word()?
        {
            if (0xdc00..0xe000).contains(&second) {
                let scalar =
                    ((u32::from(first) - 0xd800) << 10) + u32::from(second) - 0xdc00 + 0x10000;
                return Ok(char::from_u32(scalar));
            }
            self.next = Some(second);
        }
        Ok(Some(char::REPLACEMENT_CHARACTER))
    }
}

impl<R: BufRead> Read for Utf16<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let mut written = 0;
        while written < out.len() {
            if self.start == self.end {
                let Some(c) = self.character()? else { break };
                self.start = 0;
                self.end = c.encode_utf8(&mut self.utf8).len();
            }
            let n = (out.len() - written).min(self.end - self.start);
            out[written..written + n].copy_from_slice(&self.utf8[self.start..self.start + n]);
            written += n;
            self.start += n;
        }
        Ok(written)
    }
}

pub(super) enum CompileFailure {
    Diagnostics(Vec<ast::Error>),
    Other(String),
}

impl From<compiler::GraphCompileError> for CompileFailure {
    fn from(error: compiler::GraphCompileError) -> Self {
        match error {
            compiler::GraphCompileError::InvalidAttributes(errors) => Self::Diagnostics(errors),
            error => Self::Other(error.to_string()),
        }
    }
}

impl CompileFailure {
    pub fn response(self, tool: &str, mut info: Value) -> Value {
        let Self::Diagnostics(errors) = self else {
            let Self::Other(message) = self else {
                unreachable!()
            };
            return result_failure(message, info);
        };
        let mut message = format!(
            "D2 failed to compile ({}):\n",
            plural(errors.len(), "error")
        );
        let diagnostics = errors.into_iter().map(|error| {
            let range = error.range;
            let detail = error.message.strip_prefix(&format!("{range}: ")).unwrap_or(&error.message);
            let file = Path::new(&range.path).file_name().unwrap_or_default().to_string_lossy();
            let (line, column) = (range.start.line + 1, range.start.column + 1);
            let _ = writeln!(message, "{file}:{line}:{column}: {detail}");
            let mut diagnostic = json!({"line":line,"column":column,"end_line":range.end.line + 1,
                "end_column":range.end.column + 1,"message":detail,"severity":"error"});
            if !range.path.is_empty() {
                diagnostic["file"] = json!(range.path);
            }
            diagnostic
        }).collect::<Vec<_>>();
        let _ = write!(message, "Fix the source and call {tool} again.");
        if tool == "render" {
            message.push_str(" Call guide if you are unsure about the syntax.");
        }
        info["diagnostics"] = json!(diagnostics);
        result_failure(message, info)
    }
}

fn result_failure(message: String, info: Value) -> Value {
    let mut result = failure(message);
    result["structuredContent"] = info;
    result
}

pub(super) fn parse_source(source: &Source) -> Result<ast::Map, CompileFailure> {
    let context = super::super::watch::active_cancellation_token()
        .map(|token| Box::new(move || token.error()) as d2_rs_language::parser::ParseContext);
    let output = parse_with_context(&source.path, &source.bytes, None, context);
    match output.error {
        None => Ok(output.map),
        Some(ParseContextError::Parse(error)) if error.fault.is_none() => Err(
            CompileFailure::Diagnostics(error.errors.unwrap_or_default()),
        ),
        Some(error) => Err(CompileFailure::Other(error.to_string())),
    }
}

pub(super) fn compile(
    files: &ImageLocalFiles,
    root: Shared<ast::Map>,
) -> Result<(compiler::Compiler, d2_rs_core::ir::NodeId), CompileFailure> {
    compile_checked(files, root, None)
}

/// `checks` is Go CompileOptions.CheckSourceWarnings with its opt-in rules.
fn compile_checked(
    files: &ImageLocalFiles,
    root: Shared<ast::Map>,
    checks: Option<compiler::SourceCheckOptions>,
) -> Result<(compiler::Compiler, d2_rs_core::ir::NodeId), CompileFailure> {
    let files = files.clone();
    let import_opener: super::super::ImportOpener = Box::new(move |name| {
        let mut input = BufReader::new(open_source(&files, Path::new(name))?);
        if input
            .fill_buf()
            .map_err(|error| error.to_string())?
            .starts_with(b"\xff\xfe")
        {
            input.consume(2);
            Ok(Box::new(Utf16::new(input)))
        } else {
            Ok(Box::new(input))
        }
    });
    let context = super::super::watch::active_cancellation_token()
        .map(|token| Box::new(move || token.error()) as compiler::CompileContext);
    let options = compiler::CompileOptions {
        import_opener: Some(import_opener),
        utf16_positions: false,
    };
    let limits = compiler::CompileLimits::default();
    let resolver: Option<compiler::imports::ImportPathResolver> =
        Some(Box::new(compiler::imports::native_import_path));
    let (mut compiled, root) = match checks {
        Some(checks) => compiler::compile_ir_with_source_checks(
            root, options, limits, context, resolver, checks,
        ),
        None => compiler::compile_ir_with_import_resolver(root, options, limits, context, resolver),
    }
    .map_err(|error| CompileFailure::Other(error.to_string()))?;
    if let Some(error) = compiled.context_error.take() {
        return Err(CompileFailure::Other(error.to_string()));
    }
    if !compiled.errors.is_empty() {
        return Err(CompileFailure::Diagnostics(compiled.errors));
    }
    let used = compiled.variable_expansion_usage().1;
    compiled
        .validate_graph_materialization(root)
        .map_err(CompileFailure::from)?;
    compiled.restore_variable_expansion_used(used);
    Ok((compiled, root))
}

pub(super) fn check(files: &ImageLocalFiles, args: &Value) -> Value {
    // mcp_check.go compiles with CheckSourceWarnings, the setting d2 validate
    // uses, and reports each warning its handler receives. The opt-in rules
    // (EnableWarning) run in the compiler; a schema-valid layout adds nothing.
    let mut checks = compiler::SourceCheckOptions::default();
    for name in args["warn"].as_array().into_iter().flatten() {
        if let Some(Err(message)) = name.as_str().map(|name| checks.enable(name)) {
            return failure(message);
        }
    }
    let source = match resolve(files, args) {
        Ok(source) => source,
        Err(error) => return failure(error),
    };
    let mut info = status(false);
    let root = match parse_source(&source) {
        Ok(root) => Shared::new(root),
        Err(error) => return error.response("check", info),
    };
    if args["fmt"] == true {
        let formatted = format::format(&Child::Map(root.clone()));
        info["changed"] = json!(formatted != source.bytes);
        info["formatted"] = json!(String::from_utf8_lossy(&formatted));
    }
    let checked =
        compile_checked(files, root.clone(), Some(checks)).and_then(|(compiled, root_id)| {
            let graph = compiler::lower_graph(&compiled, root_id).map_err(CompileFailure::from)?;
            // d2 validate's successful path: emitWarnings, then graph-dependent
            // grid gap warnings once the whole document has validated.
            let grid = compiled
                .grid_gap_warnings(root_id, &root)
                .map_err(CompileFailure::from)?;
            let warnings = super::super::visible_source_warnings(&compiled)
                .chain(&grid)
                .map(warning_diagnostic)
                .collect::<Vec<_>>();
            Ok((graph, warnings))
        });
    let (graph, warnings) = match checked {
        Ok(checked) => checked,
        Err(error) => return error.response("check", info),
    };
    let (shapes, connections) = (graph.nodes().len(), graph.edges().len());
    let lines = warnings
        .iter()
        .map(|diagnostic| {
            let file = Path::new(diagnostic["file"].as_str().unwrap_or_default())
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            format!(
                "{file}:{}:{}: [{}] {}",
                diagnostic["line"],
                diagnostic["column"],
                diagnostic["code"].as_str().unwrap_or_default(),
                diagnostic["message"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>();
    info["ok"] = json!(true);
    info["diagnostics"] = json!(warnings);
    info["warnings"] = json!(lines);
    info["shapes"] = json!(shapes);
    info["connections"] = json!(connections);
    let mut summary = format!(
        "No errors. {}, {}.",
        plural(shapes, "shape"),
        plural(connections, "connection")
    );
    if !lines.is_empty() {
        let _ = write!(
            summary,
            " {}:\n{}",
            plural(lines.len(), "warning"),
            lines.join("\n")
        );
    }
    let mut content = vec![text(summary)];
    if info["changed"] == true {
        content.push(text(info["formatted"].as_str().unwrap()));
    }
    json!({"content":content,"structuredContent":info})
}

/// mcp_input.go mcpSourceDiagnostic(w, "warning"), in mcpDiagnostic field order.
fn warning_diagnostic(warning: &compiler::SourceWarning) -> Value {
    let range = &warning.range;
    let mut diagnostic = json!({"code": warning.code});
    if !range.path.is_empty() {
        diagnostic["file"] = json!(range.path);
    }
    diagnostic["line"] = json!(range.start.line + 1);
    diagnostic["column"] = json!(range.start.column + 1);
    diagnostic["end_line"] = json!(range.end.line + 1);
    diagnostic["end_column"] = json!(range.end.column + 1);
    diagnostic["message"] = json!(
        warning
            .message
            .strip_prefix(&format!("{range}: "))
            .unwrap_or(&warning.message)
    );
    diagnostic["severity"] = json!("warning");
    diagnostic
}
