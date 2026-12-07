// SPDX-License-Identifier: MPL-2.0
// D2 v0.9.0 d2cli/main.go, help.go and util-go/xmain/opts.go.
// The ordered flag declarations and help template come from the pinned source.

use d2_rs_core::stable_sort::StableSort;

/// Installed d2-rs release and its D2 compatibility version.
pub fn version_line() -> String {
    format!(
        "v{} (d2 {})\n",
        env!("CARGO_PKG_VERSION"),
        d2_rs_render::D2_VERSION
    )
}

#[derive(Clone)]
struct Flag {
    kind: String,
    env: String,
    name: String,
    short: String,
    default: String,
    usage: String,
    hidden: bool,
    /// An environment variable read by a d2cli helper (rather than
    /// xmain.Opts) to choose the flag's default, e.g. privateNetworkEnvDefault.
    default_env: String,
}

/// The pinned declarations, initialized once per process: one invocation reads
/// them from several argument scans.
fn flags() -> &'static [Flag] {
    static FLAGS: std::sync::OnceLock<Vec<Flag>> = std::sync::OnceLock::new();
    FLAGS.get_or_init(|| include!("command_line_flags.rs"))
}

pub fn usage(detail: impl std::fmt::Display) -> String {
    format!("bad usage: {detail}\nRun with --help to see usage.")
}

fn quote(value: &str) -> String {
    d2_rs_core::quote_go_bytes(value.as_bytes())
}

// pflag indexes shorthand names by byte and formats the byte as a Go rune.
pub fn quote_shorthand(value: &str) -> String {
    let quoted = quote(&char::from(value.as_bytes()[0]).to_string());
    format!(
        "'{}'",
        quoted[1..quoted.len() - 1]
            .replace("\\\"", "\"")
            .replace('\'', "\\'")
    )
}

fn boolean(value: &str) -> Option<bool> {
    match value {
        "1" | "true" | "TRUE" | "True" | "t" | "T" => Some(true),
        "0" | "false" | "FALSE" | "False" | "f" | "F" => Some(false),
        _ => None,
    }
}

/// d2cli/layout_elk.go elkLayoutFlags, in registration order. Their bool
/// values are lower-cased before strconv.ParseBool (elkBoolValue).
const ELK_FLAG_OPTIONS: &[&str] = &[
    "elk-nodeNode",
    "elk-edgeNode",
    "elk-edgeEdge",
    "elk-edgeRouting",
    "elk-wrappingStrategy",
    "elk-forceNodeModelOrder",
    "elk-feedbackEdges",
    "elk-mergeEdges",
    "elk-forceModel",
    "elk-forceRepulsion",
    "elk-stressDesiredEdgeLength",
    "elk-mrtreeSearchOrder",
    "elk-mrtreeWeighting",
    "elk-radialRadius",
    "elk-radialWedgeCriteria",
    "elk-radialCompactor",
];

fn flag_boolean(flag: &Flag, value: &str) -> Option<bool> {
    if ELK_FLAG_OPTIONS.contains(&flag.name.as_str()) {
        boolean(&d2_rs_core::ir::go_lowercase_text(value))
    } else {
        boolean(value)
    }
}

/// pflag float64Value.String: strconv.FormatFloat(v, 'g', -1, 64).
fn go_format_g(value: f64) -> String {
    if value.is_nan() {
        return "NaN".into();
    }
    if value.is_infinite() {
        return if value > 0.0 { "+Inf" } else { "-Inf" }.into();
    }
    let scientific = format!("{value:e}");
    let (mantissa, exponent) = scientific.split_once('e').expect("scientific float");
    let exponent: i32 = exponent.parse().expect("float exponent");
    if (-4..6).contains(&exponent) {
        return format!("{value}");
    }
    let sign = if exponent < 0 { '-' } else { '+' };
    format!("{mantissa}e{sign}{:02}", exponent.unsigned_abs())
}

pub fn validate_lsp_stdio(value: &str) -> Result<(), String> {
    boolean(value)
        .map(|_| ())
        .ok_or_else(|| invalid_argument("--stdio", value, "must be true or false"))
}

// strconv.ParseInt(..., 0, 64), including base prefixes and Go underscore rules.
fn integer(value: &str, infer_base: bool) -> Result<i64, &'static str> {
    let (negative, unsigned) = if let Some(s) = value.strip_prefix('-') {
        (true, s)
    } else {
        (false, value.strip_prefix('+').unwrap_or(value))
    };
    let (base, digits, prefix) = if infer_base && unsigned.len() >= 2 && unsigned.starts_with('0') {
        match unsigned.as_bytes()[1] {
            b'x' | b'X' => (16, &unsigned[2..], true),
            b'b' | b'B' => (2, &unsigned[2..], true),
            b'o' | b'O' => (8, &unsigned[2..], true),
            _ => (8, &unsigned[1..], true),
        }
    } else {
        (10, unsigned, false)
    };
    if digits.is_empty() {
        return Err("invalid syntax");
    }
    let mut previous_digit = prefix;
    let mut count = 0;
    let mut magnitude = Some(0u64);
    for c in digits.chars() {
        if c == '_' && infer_base && previous_digit {
            previous_digit = false;
            continue;
        }
        let digit = c
            .to_digit(base)
            .filter(|_| c.is_ascii())
            .ok_or("invalid syntax")?;
        count += 1;
        previous_digit = true;
        magnitude = magnitude.and_then(|n| {
            n.checked_mul(u64::from(base))?
                .checked_add(u64::from(digit))
        });
    }
    if !previous_digit || count == 0 {
        return Err("invalid syntax");
    }
    let magnitude = magnitude.ok_or("value out of range")?;
    if negative {
        if magnitude == 1u64 << 63 {
            Ok(i64::MIN)
        } else {
            i64::try_from(magnitude)
                .map(|n| -n)
                .map_err(|_| "value out of range")
        }
    } else {
        i64::try_from(magnitude).map_err(|_| "value out of range")
    }
}

fn validate(flag: &Flag, value: &str) -> Result<(), String> {
    // pflag v1.1.0 replaces strconv errors for scalar flags. Int64Slice
    // still exposes the underlying diagnostic and names the failing item.
    let reason = match flag.kind.as_str() {
        "Bool" if flag_boolean(flag, value).is_none() => "must be true or false",
        "Int64" if integer(value, true).is_err() => "must be an integer",
        "Float64" if d2_rs_core::parse_d2_float_result(value).is_err() => "must be a number",
        "Duration" if d2_rs_language::compiler::go_duration_ns(value).is_none() => {
            "must be a duration like \"30s\" or \"5m\""
        }
        "Int64Slice" => {
            for item in value.split(',') {
                if let Err(reason) = integer(item, true) {
                    return Err(invalid_argument(
                        &flag_name(flag),
                        value,
                        &format!("strconv.ParseInt: parsing {}: {reason}", quote(item)),
                    ));
                }
            }
            return Ok(());
        }
        _ => return Ok(()),
    };
    Err(invalid_argument(&flag_name(flag), value, reason))
}

fn flag_name(flag: &Flag) -> String {
    if flag.short.is_empty() {
        format!("--{}", flag.name)
    } else {
        format!("-{}, --{}", flag.short, flag.name)
    }
}

fn invalid_argument(name: &str, value: &str, reason: &str) -> String {
    usage(format!(
        "failed to parse flags: invalid argument {} for {} flag: {reason}",
        quote(value),
        quote(name),
    ))
}

fn defaults(flags: &[Flag]) -> Result<Vec<String>, String> {
    flags
        .iter()
        .map(|flag| {
            if !flag.default_env.is_empty() {
                // d2cli.privateNetworkEnvDefault: exact spellings only.
                return match std::env::var(&flag.default_env)
                    .unwrap_or_default()
                    .as_str()
                {
                    "" | "0" | "false" => Ok("false".to_owned()),
                    "1" | "true" => Ok("true".to_owned()),
                    value => Err(usage(format!(
                        "invalid environment variable {}. Expected bool. Found \"{value}\".",
                        flag.default_env
                    ))),
                };
            }
            let value = std::env::var(&flag.env).ok().filter(|v| !v.is_empty());
            let Some(value) = value else {
                return Ok(flag.default.clone());
            };
            let parsed = match flag.kind.as_str() {
                "Bool" if matches!(value.as_str(), "true" | "1") => "true".to_owned(),
                "Bool" if matches!(value.as_str(), "false" | "0") => "false".to_owned(),
                "Bool" if flag.env == "DEBUG" => {
                    eprintln!("warn: Invalid DEBUG flag value ignored");
                    return Ok(flag.default.clone());
                }
                "Bool" => {
                    return Err(usage(format!(
                        "invalid environment variable {}. Expected bool. Found \"{}\".",
                        flag.env, value
                    )));
                }
                "Int64" => integer(&value, false)
                    .map(|n| n.to_string())
                    .map_err(|reason| {
                        usage(format!(
                            "invalid environment variable {}. Expected int64. Found \"{}\".",
                            flag.env,
                            if reason == "value out of range" {
                                if value.starts_with('-') {
                                    i64::MIN
                                } else {
                                    i64::MAX
                                }
                            } else {
                                0
                            }
                        ))
                    })?,
                "Float64" => {
                    let n = d2_rs_core::parse_d2_float_result(&value).map_err(|reason| {
                        let found = if reason == "value out of range" {
                            if value.starts_with('-') {
                                "-Inf"
                            } else {
                                "+Inf"
                            }
                        } else {
                            "0"
                        };
                        usage(format!(
                            "invalid environment variable {}. Expected float64. Found \"{found}\".",
                            flag.env
                        ))
                    })?;
                    n.to_string()
                }
                _ => value,
            };
            Ok(parsed)
        })
        .collect()
}

fn initialized() -> Result<(Vec<Flag>, Vec<String>), String> {
    let mut flags = flags().to_vec();
    let mut values = defaults(&flags)?;
    // xmain.Bool returns before registering the flag when DEBUG is invalid;
    // Run warns and continues. The absent declaration affects parsing/help.
    if std::env::var("DEBUG").ok().is_some_and(|value| {
        !value.is_empty() && !matches!(value.as_str(), "0" | "1" | "true" | "false")
    }) {
        let index = flags.iter().position(|flag| flag.name == "debug").unwrap();
        flags.remove(index);
        values.remove(index);
    }
    Ok((flags, values))
}

fn help_with(flags: &[Flag], values: &[String], program: &str) -> Vec<u8> {
    let visible = flags
        .iter()
        .zip(values)
        .filter(|(flag, _)| !flag.hidden)
        .collect::<Vec<_>>();
    let text = flag_table(&visible);
    include!("command_line_help.rs")
        .replace("{program}", program)
        .replace("{version}", version_line().trim_end())
        .replace("{flags}", &text)
        .into_bytes()
}

/// xmain.Opts.Defaults over one flag set: measure the two sentinel-delimited
/// columns, then Fprintln separates each fragment with a space; multiline
/// usage is indented.
fn flag_table(flags: &[(&Flag, &String)]) -> String {
    let columns: Vec<_> = flags
        .iter()
        .map(|(flag, _)| {
            let mut label = if flag.short.is_empty() {
                format!("      --{}", flag.name)
            } else {
                format!("  -{}, --{}", flag.short, flag.name)
            };
            label.push_str(match flag.kind.as_str() {
                "String" => " string",
                "Int64" => " int",
                "Float64" => " float",
                "Duration" => " duration",
                "Int64Slice" => " int64Slice",
                "StringArray" => " stringArray",
                _ => "",
            });
            let env = if flag.env.is_empty() {
                String::new()
            } else {
                format!("${}", flag.env)
            };
            (label, env)
        })
        .collect();
    let max_label = columns
        .iter()
        .map(|(label, _)| label.len() + 1)
        .max()
        .unwrap_or(0);
    let max_combined = columns
        .iter()
        .map(|(label, env)| label.len() + env.len() + 2)
        .max()
        .unwrap_or(0);
    let mut text = String::new();
    for ((flag, value), (label, env)) in flags.iter().zip(columns) {
        let value = match flag.kind.as_str() {
            "String" => quote(value),
            "Int64Slice" => format!("[{value}]"),
            // pflag prints a nil StringArray default as [].
            "StringArray" => "[]".to_owned(),
            _ => (*value).clone(),
        };
        let description = format!("{} (default {value})", flag.usage)
            .replace('\n', &format!("\n{}", " ".repeat(max_combined + 3)));
        text.push_str(&format!(
            "{label} {} {env} {} {description}\n",
            " ".repeat(max_label - label.len()),
            " ".repeat(max_combined - max_label - env.len() - 1)
        ));
    }
    text
}

/// The Defaults() table of one bundled layout plugin's own xmain.Opts
/// (d2plugin plugin_{dagre,elk,tala}.go), whose flags are the hidden
/// `<engine>-` declarations of the pinned CLI.
pub fn layout_flags(engine: &str) -> String {
    let flags = flags();
    let prefix = format!("{engine}-");
    let selected = flags
        .iter()
        .filter(|flag| flag.hidden && flag.name.starts_with(&prefix))
        .map(|flag| (flag, &flag.default))
        .collect::<Vec<_>>();
    flag_table(&selected)
}

pub fn help() -> Result<Vec<u8>, String> {
    let (flags, values) = initialized()?;
    Ok(help_with(&flags, &values, &program()))
}

pub(super) struct McpFlags {
    pub root: String,
    pub no_ui: bool,
    pub timeout: i64,
}

/// The protocol server parses only its own flags (d2cli/mcp.go).
pub(super) fn mcp_flags(args: &[String]) -> Result<Result<McpFlags, Vec<u8>>, String> {
    let flags = [
        (
            "String",
            "D2_MCP_ROOT",
            "root",
            "",
            "directory that diagrams may read; unset disables local file access",
        ),
        (
            "Bool",
            "D2_MCP_NO_UI",
            "no-ui",
            "false",
            "do not advertise the inline diagram viewer",
        ),
        (
            "Int64",
            "D2_MCP_TIMEOUT",
            "timeout",
            "60",
            "seconds allowed for one tool call",
        ),
    ]
    .map(|(kind, env, name, default, usage)| Flag {
        kind: kind.into(),
        env: env.into(),
        name: name.into(),
        default: default.into(),
        usage: usage.into(),
        short: String::new(),
        hidden: false,
        default_env: String::new(),
    });
    let defaults = defaults(&flags)?;
    let mut values = defaults.clone();
    let mut positionals = false;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        if argument == "--" {
            positionals |= args.next().is_some();
            break;
        }
        let error = |detail: String| usage(format!("failed to parse flags: {detail}"));
        let name_value = if let Some(name_value) = argument.strip_prefix("--") {
            if name_value.starts_with(['-', '=']) {
                return Err(error(format!("bad flag syntax: {argument}")));
            }
            name_value
        } else if argument == "-" || !argument.starts_with('-') {
            positionals = true;
            continue;
        } else if argument.starts_with("-test.") {
            continue;
        } else if argument.starts_with("-h") {
            "help"
        } else {
            return Err(error(format!(
                "unknown shorthand flag: {} in {argument}",
                quote_shorthand(&argument[1..])
            )));
        };
        let (name, value) = name_value
            .split_once('=')
            .map_or((name_value, None), |(n, v)| (n, Some(v)));
        if name == "help" {
            return Ok(Err(format!(
                "Usage:\n  {} mcp [--root dir] [--no-ui] [--timeout seconds]\n\nFlags:\n{}\n",
                program(),
                flag_table(&flags.iter().zip(&defaults).collect::<Vec<_>>()),
            )
            .into_bytes()));
        }
        let Some(slot) = flags.iter().position(|flag| flag.name == name) else {
            return Err(error(format!("unknown flag: --{name}")));
        };
        let flag = &flags[slot];
        let value = match value {
            Some(value) => value,
            None if flag.kind == "Bool" => "true",
            None => args
                .next()
                .map(String::as_str)
                .ok_or_else(|| error(format!("flag needs an argument: --{name}")))?,
        };
        validate(flag, value)?;
        values[slot] = value.into();
    }
    if positionals {
        return Err(usage("mcp takes no arguments"));
    }
    let timeout = integer(&values[2], true).unwrap();
    if !(1..=600).contains(&timeout) {
        return Err(usage("--timeout must be between 1 and 600 seconds"));
    }
    let [root, no_ui, _] = values.try_into().unwrap();
    Ok(Ok(McpFlags {
        root,
        no_ui: boolean(&no_ui).unwrap(),
        timeout,
    }))
}

pub fn program() -> String {
    std::env::args()
        .next()
        .and_then(|name| {
            std::path::Path::new(&name)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "d2-rs".into())
}

/// d2cli.resolveThemeFlag and d2themescatalog.Resolve in v0.10.0.
pub fn resolve_theme(name: &str, explicit: Option<&str>) -> Result<Option<i64>, String> {
    use d2_rs_core::theme;

    let env = if name == "theme" {
        "D2_THEME"
    } else {
        "D2_DARK_THEME"
    };
    let environment = super::go_env(env);
    let Some(value) = explicit.or(environment.as_deref()) else {
        return Ok(None);
    };
    // The catalog also attempts decimal parsing when base inference fails.
    let id = integer(value, explicit.is_some()).or_else(|_| integer(value, false));
    if name == "dark-theme" && id == Ok(-1) {
        return Ok(None);
    }
    let selected = if let Ok(id) = id {
        theme::find(id)
    } else {
        let name = value.replace('-', " ");
        theme::LIGHT_CATALOG
            .iter()
            .chain(theme::DARK_CATALOG)
            .find(|theme| d2_rs_core::ir::equal_fold(theme.name.as_bytes(), name.as_bytes()))
            .copied()
    };
    selected.map(|theme| Some(theme.id)).ok_or_else(|| {
        let catalog = theme::catalog_text();
        let catalog = catalog.strip_prefix("Available themes:\n").unwrap_or(&catalog);
        usage(format!(
            "--{name} could not be found. The available options are:\n{catalog}\nYou provided: {value}"
        ))
    })
}

// lib/font/font.go Sfnt2Woff (v0.10.1) admission: hasSFNTDirectory, then each
// table's padded extent and head length in directory order, then aligned
// checksums in tag order. Version has no font output, but must still perform
// that validation. Mirrors d2-rs-wasm validate_font_woff.
fn validate_font_data(bytes: &[u8]) -> Result<(), String> {
    const HEADER: usize = 12;
    const TABLE: usize = 16;
    const BAD_DIRECTORY: &str = "incomplete SFNT table directory";
    if bytes.len() < HEADER {
        return Err(BAD_DIRECTORY.into());
    }
    let table_count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    let directory = bytes
        .get(HEADER..HEADER + table_count * TABLE)
        .ok_or(BAD_DIRECTORY)?;
    let mut entries = Vec::with_capacity(table_count);
    for entry in directory.chunks_exact(TABLE) {
        let tag = &entry[..4];
        let checksum = u32::from_be_bytes(entry[4..8].try_into().unwrap());
        let offset = u64::from(u32::from_be_bytes(entry[8..12].try_into().unwrap()));
        let length = u64::from(u32::from_be_bytes(entry[12..16].try_into().unwrap()));
        let end = offset + ((length + 3) & !3);
        if end > bytes.len() as u64 || (tag == b"head" && length < 12) {
            return Err(format!(
                "invalid SFNT table {}",
                d2_rs_core::quote_go_bytes(tag)
            ));
        }
        entries.push((tag, checksum, &bytes[offset as usize..end as usize]));
    }
    entries.stable_sort_by_key(|entry| entry.0);
    for (tag, expected, data) in entries {
        if tag == b"head" {
            continue;
        }
        let actual = data.chunks_exact(4).fold(0u32, |sum, word| {
            sum.wrapping_add(u32::from_be_bytes(word.try_into().unwrap()))
        });
        if actual != expected {
            return Err(format!(
                "checksum error in table: {}",
                String::from_utf8_lossy(tag)
            ));
        }
    }
    Ok(())
}

pub enum Boundary {
    Output(Vec<u8>),
    Document(Vec<String>),
}

/// Rewrite pflag shorthand clusters (`-l tala`, `-sw`, `-t=1`) into the long
/// `--name=value` spellings the render parser accepts. Unknown shorthands,
/// long flags, `-` and everything after `--` pass through untouched so the
/// existing parser reports them.
pub fn expand_shorthands(args: &[String]) -> Vec<String> {
    let flags = flags();
    let mut output = Vec::with_capacity(args.len());
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        index += 1;
        if argument == "--" {
            output.extend(args[index - 1..].iter().cloned());
            break;
        }
        if argument == "-" || argument.starts_with("--") || !argument.starts_with('-') {
            output.push(argument.clone());
            continue;
        }
        let mut expanded = Vec::new();
        let mut shorts = &argument[1..];
        let mut recognized = true;
        while !shorts.is_empty() {
            // pflag parseSingleShortArg ignores the rest of a cluster that
            // begins with "test." (isGotestShorthandFlag).
            if shorts.starts_with("test.") {
                break;
            }
            let width = shorts.chars().next().map_or(1, char::len_utf8);
            let (name, rest) = shorts.split_at(width);
            let Some(flag) = flags.iter().find(|f| f.short == name) else {
                recognized = false;
                break;
            };
            if let Some(value) = rest.strip_prefix('=').filter(|value| !value.is_empty()) {
                expanded.push(format!("--{}={value}", flag.name));
                shorts = "";
            } else if flag.kind == "Bool" {
                expanded.push(format!("--{}=true", flag.name));
                shorts = rest;
            } else if !rest.is_empty() {
                expanded.push(format!("--{}={rest}", flag.name));
                shorts = "";
            } else if let Some(value) = args.get(index) {
                expanded.push(format!("--{}={value}", flag.name));
                index += 1;
                shorts = "";
            } else {
                recognized = false;
                break;
            }
        }
        if recognized {
            output.extend(expanded);
        } else {
            output.push(argument.clone());
        }
    }
    output
}

/// The positional arguments pflag leaves after parsing the pinned flag set:
/// known non-boolean flags consume their value, and `--` ends flag parsing.
pub fn positional_arguments(args: &[String]) -> Vec<String> {
    let flags = flags();
    let args = expand_shorthands(args);
    let mut positionals = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        index += 1;
        if argument == "--" {
            positionals.extend(args[index..].iter().cloned());
            break;
        }
        let Some(name) = argument.strip_prefix("--") else {
            positionals.push(argument.clone());
            continue;
        };
        if !name.contains('=')
            && flags
                .iter()
                .any(|flag| flag.name == name && flag.kind != "Bool")
        {
            index += 1;
        }
    }
    positionals
}

/// Read one option belonging to a bundled Dagre/ELK adapter. TALA seeds retain
/// their list/repetition handling at the existing source boundary.
pub fn engine_option(
    args: &[String],
    index: &mut usize,
) -> Result<Option<(String, String)>, String> {
    let Some(argument) = args[*index].strip_prefix("--") else {
        return Ok(None);
    };
    let (name, explicit) = argument
        .split_once('=')
        .map_or((argument, None), |(name, value)| (name, Some(value)));
    if !name.starts_with("dagre-") && !name.starts_with("elk-") {
        return Ok(None);
    }
    let Some(flag) = flags()
        .iter()
        .find(|flag| flag.hidden && flag.name == name && flag.kind != "Int64Slice")
    else {
        return Ok(None);
    };
    let value = if let Some(value) = explicit {
        value.to_owned()
    } else if flag.kind == "Bool" {
        "true".to_owned()
    } else {
        *index += 1;
        args.get(*index).cloned().ok_or_else(|| {
            usage(format!(
                "failed to parse flags: flag needs an argument: --{name}"
            ))
        })?
    };
    validate(flag, &value)?;
    let value = match flag.kind.as_str() {
        "Int64" => integer(&value, true).unwrap().to_string(),
        "Bool" => flag_boolean(flag, &value).unwrap().to_string(),
        "Float64" => go_format_g(d2_rs_core::parse_d2_float_result(&value).unwrap()),
        _ => value,
    };
    Ok(Some((name.to_owned(), value)))
}

pub fn set_engine_option(
    settings: &mut d2_rs_core::LayoutEngineOptions,
    name: &str,
    value: String,
) {
    match name {
        "dagre-nodesep" => settings.dagre_node_sep = Some(value.parse().unwrap()),
        "dagre-edgesep" => settings.dagre_edge_sep = Some(value.parse().unwrap()),
        "elk-algorithm" => settings.elk_algorithm = Some(value),
        "elk-nodeNodeBetweenLayers" => settings.elk_node_spacing = Some(value.parse().unwrap()),
        "elk-edgeNodeBetweenLayers" => {
            settings.elk_edge_node_spacing = Some(value.parse().unwrap())
        }
        "elk-edgeEdgeBetweenLayers" => {
            settings.elk_edge_edge_spacing = Some(value.parse().unwrap())
        }
        "elk-nodeSelfLoop" => settings.elk_self_loop_spacing = Some(value.parse().unwrap()),
        "elk-padding" => settings.elk_padding = Some(value),
        // pflag keeps each flag's last value; elkLayout applies changed
        // flags in registration order.
        name if ELK_FLAG_OPTIONS.contains(&name) => {
            let options = &mut settings.elk_flag_options;
            options.retain(|(existing, _)| existing != name);
            options.push((name.to_owned(), value));
            options.sort_by_key(|(existing, _)| {
                ELK_FLAG_OPTIONS.iter().position(|flag| flag == existing)
            });
        }
        _ => unreachable!("validated bundled engine option"),
    }
}

/// d2cli.Run: validate options and --motion are rejected before help or dispatch.
fn reject_validate_and_motion_flags(
    positionals: &[String],
    remaining: &[String],
) -> Result<(), String> {
    let command = positionals.first().map(String::as_str);
    let explicit = |name: &str| -> Option<&str> {
        let prefix = format!("--{name}=");
        remaining
            .iter()
            .take_while(|argument| *argument != "--")
            .filter_map(|argument| argument.strip_prefix(&prefix))
            .last()
    };
    let changed = |name: &str| explicit(name).is_some();
    if (changed("json") || changed("max-warnings") || changed("warn"))
        && command != Some("validate")
    {
        return Err(usage(
            "--json, --max-warnings and --warn are validate options",
        ));
    }
    if explicit("max-warnings")
        .is_some_and(|value| value.parse::<i64>().ok().is_some_and(|n| n < 0))
    {
        return Err(usage("--max-warnings requires a nonnegative integer"));
    }
    if explicit("motion") == Some("true") && command != Some("lint") {
        return Err(usage("--motion is used with d2 lint"));
    }
    Ok(())
}

/// Parse before version dispatch, as d2cli.Run does. Other invocations retain
/// their existing renderer/command parser. Consumed string values cannot turn
/// into version flags and `--` terminates flag parsing.
pub fn version_boundary(args: &[String]) -> Result<Boundary, String> {
    let (flags, defaults) = initialized()?;
    let mut values = defaults.clone();
    let mut positionals = Vec::new();
    let mut remaining = Vec::new();
    let mut index = 0;
    let mut ended = false;
    while index < args.len() {
        let argument = &args[index];
        if ended || argument == "-" || !argument.starts_with('-') {
            positionals.push(argument.clone());
            remaining.push(argument.clone());
            index += 1;
            continue;
        }
        if argument == "--" {
            ended = true;
            remaining.push(argument.clone());
            index += 1;
            continue;
        }
        if argument == "--help" {
            return Ok(Boundary::Output(help_with(&flags, &defaults, &program())));
        }
        let long = argument.starts_with("--");
        // pflag.FlagSet.parseLongArg removes exactly two dashes and rejects
        // an empty name or a name beginning with '-' or '=' before lookup.
        let mut shorts = &argument[if long { 2 } else { 1 }..];
        if long && (shorts.is_empty() || shorts.starts_with(['-', '='])) {
            return Err(usage(format!(
                "failed to parse flags: bad flag syntax: {argument}"
            )));
        }
        loop {
            if !long && shorts.starts_with("test.") {
                // pflag isGotestShorthandFlag: the remaining cluster is
                // skipped without lookup, value parsing or an error.
                break;
            }
            let (name, explicit) = if long {
                shorts
                    .split_once('=')
                    .map_or((shorts, None), |(n, v)| (n, Some(v)))
            } else {
                let width = shorts.chars().next().unwrap().len_utf8();
                (
                    &shorts[..width],
                    shorts[width..]
                        .strip_prefix('=')
                        .filter(|value| !value.is_empty()),
                )
            };
            if long && name == "help" {
                return Ok(Boundary::Output(help_with(&flags, &defaults, &program())));
            }
            let found = flags.iter().position(|f| {
                if long {
                    f.name == name
                } else {
                    f.short == name
                }
            });
            let Some(slot) = found else {
                let detail = if long {
                    format!("unknown flag: --{name}")
                } else {
                    format!(
                        "unknown shorthand flag: {} in -{shorts}",
                        quote_shorthand(name)
                    )
                };
                return Err(usage(format!("failed to parse flags: {detail}")));
            };
            let flag = &flags[slot];
            let mut tail = if long { "" } else { &shorts[name.len()..] };
            let value = if let Some(value) = explicit {
                tail = "";
                value.to_owned()
            } else if flag.kind == "Bool" {
                "true".to_owned()
            } else if !tail.is_empty() {
                let value = tail.to_owned();
                tail = "";
                value
            } else {
                index += 1;
                args.get(index).cloned().ok_or_else(|| {
                    usage(format!(
                        "failed to parse flags: flag needs an argument: {}",
                        if long {
                            format!("--{name}")
                        } else {
                            format!("'{name}' in -{shorts}")
                        }
                    ))
                })?
            };
            validate(flag, &value)?;
            values[slot] = value.clone();
            if flag.name != "version" {
                let forwarded = match flag.kind.as_str() {
                    "Int64" => integer(&value, true).unwrap().to_string(),
                    "Float64" if ELK_FLAG_OPTIONS.contains(&flag.name.as_str()) => {
                        go_format_g(d2_rs_core::parse_d2_float_result(&value).unwrap())
                    }
                    "Float64" => d2_rs_core::parse_d2_float_result(&value)
                        .unwrap()
                        .to_string(),
                    "Bool" => flag_boolean(flag, &value).unwrap().to_string(),
                    // pflag int64SliceValue.Set: strings.Split on "," and
                    // strconv.ParseInt(item, 0, 64) for each item.
                    "Int64Slice" => value
                        .split(',')
                        .map(|item| integer(item, true).unwrap().to_string())
                        .collect::<Vec<_>>()
                        .join(","),
                    _ => value,
                };
                remaining.push(format!("--{}={forwarded}", flag.name));
            }
            if tail.is_empty() {
                break;
            }
            shorts = tail;
        }
        index += 1;
    }
    // d2cli.Run loads supplied faces after parsing, before subcommand dispatch.
    let mut fonts = Vec::new();
    for (flag, path) in flags
        .iter()
        .zip(&values)
        .filter(|(flag, path)| flag.name.starts_with("font-") && !path.is_empty())
    {
        let file = std::path::Path::new(path);
        let extension = file
            .extension()
            .map(|ext| format!(".{}", ext.to_string_lossy()))
            .unwrap_or_default();
        if extension != ".ttf" {
            return Err(usage(format!(
                "failed to load specified fonts: expected .ttf file but {path} has extension {extension}"
            )));
        }
        let bytes = std::fs::read(file).map_err(|error| {
            usage(format!(
                "failed to load specified fonts: failed to read font at {path}: {}",
                crate::local_asset_read_error(file, error)
            ))
        })?;
        eprintln!(
            "info: font {} loaded",
            file.file_name().unwrap_or_default().to_string_lossy()
        );
        fonts.push((&flag.name, bytes));
    }
    const FONT_LOAD_ORDER: [&str; 8] = [
        "font-regular",
        "font-italic",
        "font-bold",
        "font-semibold",
        "font-mono",
        "font-mono-italic",
        "font-mono-bold",
        "font-mono-semibold",
    ];
    fonts.stable_sort_by_key(|(name, _)| {
        FONT_LOAD_ORDER
            .iter()
            .position(|slot| slot == name)
            .unwrap()
    });
    for (_, bytes) in fonts {
        validate_font_data(&bytes).map_err(|error| {
            usage(format!(
                "failed to load specified fonts: failed to encode ttf to woff: {error}"
            ))
        })?;
    }
    // d2cli.Run rejects validate-only and lint-only flags before help, version,
    // or subcommand dispatch. Changed is an explicit argument, not an env default.
    reject_validate_and_motion_flags(&positionals, &remaining)?;
    if positionals.first().is_some_and(|p| p == "version") {
        if positionals.len() > 1 {
            return Err(usage("version subcommand accepts no arguments"));
        }
        return Ok(Boundary::Output(version_line().into_bytes()));
    }
    if positionals.is_empty() {
        let version = flags.iter().position(|f| f.name == "version").unwrap();
        return Ok(Boundary::Output(
            if boolean(&values[version]) == Some(true) {
                version_line().into_bytes()
            } else {
                help_with(&flags, &defaults, &program())
            },
        ));
    }
    // d2cli.Run (main.go:224-227): the parsed --debug, defaulting to a valid
    // $DEBUG, levels the slog context. An invalid $DEBUG left it undeclared.
    if let Some(slot) = flags.iter().position(|flag| flag.name == "debug") {
        super::cli_log::set_debug(boolean(&values[slot]) == Some(true));
    }
    Ok(Boundary::Document(remaining))
}

#[cfg(test)]
mod tests {
    #[allow(unused_imports)]
    use super::*;

    /// Compare Go's dispatch and help text while using the Rust product
    /// identity in exactly the places Go reports its own release.
    #[cfg(feature = "oracle-fixtures")]
    fn expected_identity_output(stdout: &str) -> String {
        if stdout == format!("{}\n", d2_rs_render::D2_VERSION) {
            version_line()
        } else if stdout.contains("Usage:\n") {
            d2_rs_testdata::oracle_fixture!("tests/fixtures/help-master-6a7b4837.txt")
                .to_owned()
                .replacen(
                    &format!("{{program}} {}\nUsage:\n", d2_rs_render::D2_VERSION),
                    &format!("{} {}\nUsage:\n", program(), version_line().trim_end()),
                    1,
                )
                .replace("{program}", &program())
        } else {
            stdout.to_owned()
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_version_flag_dispatch_and_errors() {
        let fixtures: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/version-flags-source-v090.json"
        ))
        .unwrap();
        for row in fixtures["rows"].as_array().unwrap() {
            let args: Vec<String> = serde_json::from_value(row["args"].clone()).unwrap();
            let result = version_boundary(&args);
            if row["dispatch"] == "document" {
                let Boundary::Document(document) = result.unwrap() else {
                    panic!("{} must reach document rendering", row["name"]);
                };
                assert!(
                    document.iter().all(|arg| !arg.starts_with("--version")),
                    "{}",
                    row["name"]
                );
                continue;
            }
            match result {
                Ok(Boundary::Output(bytes)) => {
                    assert_eq!(row["exit"], 0, "{}", row["name"]);
                    assert_eq!(
                        String::from_utf8(bytes).unwrap(),
                        expected_identity_output(row["stdout"].as_str().unwrap()),
                        "{}",
                        row["name"]
                    );
                }
                Err(error) => {
                    let mut stderr = Vec::new();
                    crate::write_cli_error(&mut stderr, &error).unwrap();
                    assert_eq!(row["exit"], 1, "{}", row["name"]);
                    assert_eq!(
                        String::from_utf8(stderr).unwrap(),
                        row["stderr"],
                        "{}",
                        row["name"]
                    );
                }
                Ok(Boundary::Document(_)) => panic!("unexpected document: {}", row["name"]),
            }
        }
    }

    #[test]
    fn malformed_long_flags_fail_before_lookup_or_dispatch() {
        for argument in ["---version", "---help", "---theme=0", "----", "--=x", "--="] {
            let error = version_boundary(&[argument.to_owned()]).err().unwrap();
            assert_eq!(
                error,
                usage(format!(
                    "failed to parse flags: bad flag syntax: {argument}"
                ))
            );
        }
        // The terminator still admits filenames beginning with dashes.
        let Boundary::Document(args) =
            version_boundary(&["--".to_owned(), "---version".to_owned()]).unwrap()
        else {
            panic!("the flag terminator must reach document dispatch");
        };
        assert_eq!(args, ["--", "---version"]);
    }

    #[test]
    fn gotest_shorthand_clusters_are_skipped_like_pflag() {
        // pflag parseSingleShortArg returns early for isGotestShorthandFlag,
        // dropping the rest of the cluster without lookup or error.
        let args = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        for (input, forwarded) in [
            (&["-test.v", "in.d2"][..], &["in.d2"][..]),
            (&["-stest.v", "in.d2"], &["--sketch=true", "in.d2"]),
            (&["-test.", "-c", "in.d2"], &["--center=true", "in.d2"]),
        ] {
            let Boundary::Document(document) = version_boundary(&args(input)).unwrap() else {
                panic!("{input:?} must reach document dispatch");
            };
            assert_eq!(document, forwarded, "{input:?}");
        }
        assert_eq!(
            expand_shorthands(&args(&["-stest.x", "in.d2"])),
            args(&["--sketch=true", "in.d2"])
        );
        // Only the literal "test." prefix is special. At v0.10.0, the
        // string theme flag consumes "ests" (d2cli/main.go:135).
        let Boundary::Document(document) = version_boundary(&args(&["-tests", "in.d2"])).unwrap()
        else {
            panic!("the theme flag must leave the input positional");
        };
        assert_eq!(document, ["--theme=ests", "in.d2"]);
    }

    #[test]
    fn shorthand_empty_equals_and_unknown_bytes_match_pflag() {
        for (argument, detail) in [
            ("-s=", "unknown shorthand flag: '=' in -="),
            ("-v=", "unknown shorthand flag: '=' in -="),
            ("-é", "unknown shorthand flag: 'Ã' in -é"),
            ("-s\u{1}", "unknown shorthand flag: '\\x01' in -\u{1}"),
            ("-'", "unknown shorthand flag: '\\'' in -'"),
            ("-\"", "unknown shorthand flag: '\"' in -\""),
        ] {
            let error = version_boundary(&[argument.to_owned()]).err().unwrap();
            assert_eq!(error, usage(format!("failed to parse flags: {detail}")));
        }
        // Both shorthands are string flags in d2cli/main.go:134–135.
        for (short, name) in [("-t=", "--theme=="), ("-l=", "--layout==")] {
            let args = [short.to_owned(), "input.d2".to_owned()];
            let Boundary::Document(document) = version_boundary(&args).unwrap() else {
                panic!("a string shorthand consumes the equals sign as its value");
            };
            assert_eq!(document, [name, "input.d2"]);
            assert_eq!(expand_shorthands(&args), document);
        }
    }

    #[test]
    fn shorthand_flags_expand_like_pflag() {
        let args = |values: &[&str]| values.iter().map(|v| v.to_string()).collect::<Vec<_>>();
        assert_eq!(
            super::expand_shorthands(&args(&[
                "-l", "tala", "-t=1", "-sb", "in.d2", "-", "--", "-l"
            ])),
            args(&[
                "--layout=tala",
                "--theme=1",
                "--sketch=true",
                "--bundle=true",
                "in.d2",
                "-",
                "--",
                "-l"
            ])
        );
        assert_eq!(
            super::expand_shorthands(&args(&["-ltala"])),
            args(&["--layout=tala"])
        );
        // Unknown shorthands and negative numbers are left for the parser.
        assert_eq!(
            super::expand_shorthands(&args(&["-Z", "--dark-theme", "-1"])),
            args(&["-Z", "--dark-theme", "-1"])
        );
    }

    #[test]
    fn font_admission_matches_go_sfnt2woff_messages() {
        // v0.10.1 lib/font/font.go Sfnt2Woff: hasSFNTDirectory, then each
        // table's padded extent and head length, then tag-ordered checksums.
        fn sfnt(declared: u16, tables: &[(&[u8; 4], u32, u32, u32)]) -> Vec<u8> {
            let mut bytes = vec![0, 1, 0, 0];
            bytes.extend(declared.to_be_bytes());
            bytes.extend([0; 6]);
            for (tag, checksum, offset, length) in tables {
                bytes.extend(*tag);
                for field in [checksum, offset, length] {
                    bytes.extend(field.to_be_bytes());
                }
            }
            bytes
        }
        let directory = Err("incomplete SFNT table directory".to_owned());
        assert_eq!(validate_font_data(b"abc"), directory);
        assert_eq!(validate_font_data(b"garbage-not-a-font"), directory);
        assert_eq!(
            validate_font_data(&sfnt(3, &[(b"cmap", 0, 0, 0)])),
            directory
        );
        assert_eq!(
            validate_font_data(&sfnt(1, &[(b"cmap", 0, 1000, 8)])),
            Err("invalid SFNT table \"cmap\"".to_owned())
        );
        assert_eq!(
            validate_font_data(&sfnt(1, &[(b"head", 0, 0, 8)])),
            Err("invalid SFNT table \"head\"".to_owned())
        );
        assert_eq!(
            validate_font_data(&sfnt(1, &[(b"\x01\"q\xff", 0, 1000, 8)])),
            Err(r#"invalid SFNT table "\x01\"q\xff""#.to_owned())
        );
        // Checksums run after every extent check, in tag order.
        assert_eq!(
            validate_font_data(&sfnt(2, &[(b"zzzz", 5, 0, 4), (b"aaaa", 7, 0, 4)])),
            Err("checksum error in table: aaaa".to_owned())
        );
        assert_eq!(validate_font_data(&sfnt(0, &[])), Ok(()));
    }
}
