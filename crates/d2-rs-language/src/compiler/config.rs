// SPDX-License-Identifier: MPL-2.0
//! d2ir.validateConfigs and the pinned d2themescatalog.Find membership boundary.
use super::{Compiler, edge_creation::error};
use d2_rs_core::ast::Node as _;
use d2_rs_core::{ast::ByteString, ir::*, theme};
use serde::{Deserialize, Serialize};
use serde_json::Value as JsonValue;

const CONFIG_THEME_CODES: &[&str] = &[
    "N1", "N2", "N3", "N4", "N5", "N6", "N7", "B1", "B2", "B3", "B4", "B5", "B6", "AA2", "AA4",
    "AA5", "AB4", "AB5",
];

const NANOS_PER_MILLISECOND: i64 = 1_000_000;
const MAX_TWEEN_DURATION_MS: i64 = 600_000;

/// d2ir.ParseAnimateInterval accepts bare milliseconds or Go duration strings.
fn animation_milliseconds(value: &str) -> Option<i64> {
    if let Ok(millis) = value.parse::<i64>() {
        return (millis >= 0 && millis.checked_mul(NANOS_PER_MILLISECOND).is_some())
            .then_some(millis);
    }
    let nanos = go_duration_ns(value)?;
    if nanos < 0 || nanos % NANOS_PER_MILLISECOND != 0 {
        return None;
    }
    if nanos == 0 && value.bytes().any(|byte| matches!(byte, b'1'..=b'9')) {
        // Only a literal zero turns off animation. Go truncates subnanoseconds.
        return None;
    }
    Some(nanos / NANOS_PER_MILLISECOND)
}

/// Parses a Go duration string into signed nanoseconds.
pub fn go_duration_ns(value: &str) -> Option<i64> {
    let negative = value.starts_with('-');
    let mut rest = value.strip_prefix(['+', '-']).unwrap_or(value);
    if rest == "0" {
        return Some(0);
    }
    if rest.is_empty() {
        return None;
    }
    let mut nanos = 0i64;
    while !rest.is_empty() {
        let after_whole = rest.trim_start_matches(|r: char| r.is_ascii_digit());
        let whole = &rest[..rest.len() - after_whole.len()];
        rest = after_whole;
        let mut fraction = "";
        if let Some(after_dot) = rest.strip_prefix('.') {
            rest = after_dot.trim_start_matches(|r: char| r.is_ascii_digit());
            fraction = &after_dot[..after_dot.len() - rest.len()];
        }
        if whole.is_empty() && fraction.is_empty() {
            return None;
        }
        let unit_end = rest
            .find(|r: char| r == '.' || r.is_ascii_digit())
            .unwrap_or(rest.len());
        let unit = match &rest[..unit_end] {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => NANOS_PER_MILLISECOND,
            "s" => 1_000 * NANOS_PER_MILLISECOND,
            "m" => 60_000 * NANOS_PER_MILLISECOND,
            "h" => 3_600_000 * NANOS_PER_MILLISECOND,
            _ => return None,
        };
        rest = &rest[unit_end..];
        if !whole.is_empty() {
            nanos = nanos.checked_add(whole.parse::<i64>().ok()?.checked_mul(unit)?)?;
        }
        nanos = nanos.checked_add(fractional_nanoseconds(fraction, unit))?;
    }
    Some(if negative { -nanos } else { nanos })
}

/// Match time.leadingFraction and time.ParseDuration's rounding to nanoseconds.
/// Copyright 2009 The Go Authors. See the Go BSD terms in THIRD_PARTY_NOTICES.md.
fn fractional_nanoseconds(digits: &str, unit: i64) -> i64 {
    let mut fraction = 0u64;
    let mut scale = 1.0;
    for digit in digits.bytes() {
        if fraction > i64::MAX as u64 / 10 {
            break;
        }
        let next = fraction * 10 + u64::from(digit - b'0');
        if next > 1 << 63 {
            break;
        }
        fraction = next;
        scale *= 10.0;
    }
    (fraction as f64 * (unit as f64 / scale)) as i64
}

// Pinned D2 lib/color/color.go::NamedColors. The source validator also
// accepts only #RGB and #RRGGBB hexadecimal forms.
pub(super) const D2_NAMED_COLORS: &str = concat!(
    "currentcolor transparent aliceblue antiquewhite aqua aquamarine azure beige bisque black ",
    "blanchedalmond blue blueviolet brown burlywood cadetblue chartreuse chocolate coral ",
    "cornflowerblue cornsilk crimson cyan darkblue darkcyan darkgoldenrod darkgray darkgrey ",
    "darkgreen darkkhaki darkmagenta darkolivegreen darkorange darkorchid darkred darksalmon ",
    "darkseagreen darkslateblue darkslategray darkslategrey darkturquoise darkviolet deeppink ",
    "deepskyblue dimgray dimgrey dodgerblue firebrick floralwhite forestgreen fuchsia gainsboro ",
    "ghostwhite gold goldenrod gray grey green greenyellow honeydew hotpink indianred indigo ivory ",
    "khaki lavender lavenderblush lawngreen lemonchiffon lightblue lightcoral lightcyan ",
    "lightgoldenrodyellow lightgray lightgrey lightgreen lightpink lightsalmon lightseagreen ",
    "lightskyblue lightslategray lightslategrey lightsteelblue lightyellow lime limegreen linen ",
    "magenta maroon mediumaquamarine mediumblue mediumorchid mediumpurple mediumseagreen ",
    "mediumslateblue mediumspringgreen mediumturquoise mediumvioletred midnightblue mintcream ",
    "mistyrose moccasin navajowhite navy oldlace olive olivedrab orange orangered orchid ",
    "palegoldenrod palegreen paleturquoise palevioletred papayawhip peachpuff peru pink plum ",
    "powderblue purple rebeccapurple red rosybrown royalblue saddlebrown salmon sandybrown ",
    "seagreen seashell sienna silver skyblue slateblue slategray slategrey snow springgreen ",
    "steelblue tan teal thistle tomato turquoise violet wheat white whitesmoke yellow yellowgreen",
);

fn is_color_hex(value: &str) -> bool {
    value.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

fn valid_theme_color(value: &str) -> bool {
    is_color_hex(value)
        || D2_NAMED_COLORS
            .split_whitespace()
            .any(|name| name.eq_ignore_ascii_case(value))
}

/// d2target.ValidateAnimateProgressColor. Empty is unset. `transparent` and
/// `currentcolor` are theme colors, not opaque progress paints.
pub fn validate_animate_progress_color(paint: &str) -> Result<(), String> {
    if paint.is_empty() || is_color_hex(paint) {
        return Ok(());
    }
    let name = paint.to_ascii_lowercase();
    if name != "transparent"
        && name != "currentcolor"
        && D2_NAMED_COLORS
            .split_whitespace()
            .any(|known| known == name)
    {
        return Ok(());
    }
    let quoted = crate::parser::quote_input(paint.as_bytes());
    Err(format!(
        "expected an opaque named color or a hex color (#RGB or #RRGGBB), got {quoted}"
    ))
}

fn root_playback_setting(name: &str) -> bool {
    matches!(
        name,
        "animate-interval" | "animate-duration" | "animate-progress" | "animate-progress-color"
    )
}

fn resolve_theme_id(value: &str) -> Result<i64, String> {
    if let Ok(id) = value.parse::<i64>() {
        return theme::find(id)
            .map(|theme| theme.id)
            .ok_or_else(|| format!("{id} is not a valid theme ID"));
    }
    let name = value.replace('-', " ");
    theme::LIGHT_CATALOG
        .iter()
        .chain(theme::DARK_CATALOG)
        .find(|theme| equal_fold(theme.name.as_bytes(), name.as_bytes()))
        .map(|theme| theme.id)
        .ok_or_else(|| {
            let value = crate::parser::quote_input(value.as_bytes());
            format!("unknown theme {value} (run 'd2 themes' to list available themes)")
        })
}

/// Configuration compiled from the root `vars.d2-config` map.
///
/// This is deliberately separate from layout-engine options: command-line and
/// environment values can override it, matching D2's `applyConfigs` boundary.
/// Theme rendering itself remains a target-layer concern, but preserving these
/// values lets native and WASM callers make the same precedence decision.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct DiagramConfig {
    /// Optional override for the animation progress footer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_progress: Option<bool>,
    /// Optional color for the completed part of the progress footer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_progress_color: Option<String>,
    /// Animation interval in whole milliseconds. Zero disables animation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_interval: Option<i64>,
    /// Step transition duration in whole milliseconds, from the diagram root.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animate_duration: Option<i64>,
    /// A positive rendering scale. Automatic sizing leaves this unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// Whether an SVG appendix is forced by the source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force_appendix: Option<bool>,
    /// Whether sketch rendering was requested in source.
    pub sketch: Option<bool>,
    /// Legacy field retained for callers of the pre-v0.10.0 Rust API.
    /// The compiler no longer populates it from source.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub isometric: Option<bool>,
    /// Light theme ID selected in source.
    pub theme_id: Option<i64>,
    /// Dark theme ID selected in source.
    pub dark_theme_id: Option<i64>,
    /// Outer rendering padding selected in source.
    pub pad: Option<i64>,
    /// Whether the rendered diagram is centered.
    pub center: Option<bool>,
    /// Layout engine selected in source.
    pub layout_engine: Option<String>,
    /// Theme color overrides keyed by their canonical uppercase codes.
    pub theme_overrides: std::collections::BTreeMap<String, String>,
    /// Dark-theme color overrides keyed by their canonical uppercase codes.
    pub dark_theme_overrides: std::collections::BTreeMap<String, String>,
    /// User-defined graph data from the source config, including TALA seeds.
    pub data: std::collections::BTreeMap<String, JsonValue>,
}

impl DiagramConfig {
    /// applyGraphData clones source nil []interface{} values into allocated
    /// empty slices. Config keeps null JSON; public Graph.Data keeps [].
    pub fn graph_data(&self) -> std::collections::BTreeMap<String, JsonValue> {
        self.data
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    if value.is_null() {
                        JsonValue::Array(Vec::new())
                    } else {
                        value.clone()
                    },
                )
            })
            .collect()
    }

    /// Parses TALA's seed list from source data. Store the result (including
    /// errors) on `Graph::tala_seed_data`; only an actual TALA core invocation
    /// validates it. Source data overrides caller seed options, unlike
    /// ordinary render configuration.
    pub fn tala_seeds(&self) -> Result<Option<Vec<i64>>, String> {
        let Some(raw) = self.data.get("tala-seeds") else {
            return Ok(None);
        };
        // compileConfig's null JSON value represents a typed nil []interface{}
        // inside Go. Source data is still a slice for seedsFromData, unlike
        // an actual nil interface supplied through the raw graph API.
        if raw.is_null() {
            return Ok(Some(Vec::new()));
        }
        let JsonValue::Array(values) = raw else {
            return Err("tala-seeds must be a list of signed 64-bit integers".into());
        };
        // Original seedsFromData checks the entry bound before parsing any
        // members, so an oversized list wins over a malformed first member.
        if values.len() > d2_rs_core::LayoutOptions::MAX_SEED_ENTRIES {
            return Err("tala accepts at most 64 seed entries".into());
        }
        values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let text = value.as_str().map(ToOwned::to_owned).unwrap_or_else(|| value.to_string());
                text.parse::<i64>().map_err(|_| {
                    format!("invalid tala seed at index {index} ({text}): must be a signed 64-bit integer")
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some)
    }
}

fn scalar_text(compiler: &Compiler, node: NodeId) -> Option<String> {
    let Node::Scalar(scalar) = compiler.arena.node(node) else {
        return None;
    };
    Some(
        ByteString::from(scalar.value.scalar_bytes())
            .to_text()
            .into_owned(),
    )
}

fn config_data_value(compiler: &Compiler, field: NodeId) -> Option<JsonValue> {
    if let Some(primary) = compiler.arena.primary(field) {
        return scalar_text(compiler, primary).map(JsonValue::String);
    }
    let Node::Field(field_node) = compiler.arena.node(field) else {
        return None;
    };
    let composite = field_node.composite?;
    let Node::Array(array) = compiler.arena.node(composite) else {
        // Go's `var arr []interface{}` remains nil for a map composite.
        return Some(JsonValue::Null);
    };
    let values: Vec<_> = array
        .values
        .iter()
        .flatten()
        .filter(|&value| matches!(compiler.arena.node(*value), Node::Scalar(_)))
        .map(|value| {
            JsonValue::String(
                ByteString::from(crate::ir::format(&compiler.arena, *value))
                    .to_text()
                    .into_owned(),
            )
        })
        .collect();
    Some(if values.is_empty() {
        JsonValue::Null
    } else {
        JsonValue::Array(values)
    })
}

fn bool_value(value: &str) -> Option<bool> {
    d2_rs_core::parse_d2_bool(value)
}

fn config_map(compiler: &Compiler, root: NodeId) -> Option<NodeId> {
    let vars = compiler
        .arena
        .get_field(root, &[d2_rs_core::ast::raw_string_box("vars", true)])?;
    let vars = compiler.arena.map(vars)?;
    let config = compiler
        .arena
        .get_field(vars, &[d2_rs_core::ast::raw_string_box("d2-config", true)])?;
    compiler.arena.map(config)
}

fn config_field(compiler: &Compiler, config: NodeId, name: &str) -> Option<NodeId> {
    compiler
        .arena
        .get_field(config, &[d2_rs_core::ast::raw_string_box(name, true)])
}

/// d2ir.LatestPrimary: the later primary wins; a field with no primary loses.
fn latest_primary(arena: &Arena, left: Option<NodeId>, right: Option<NodeId>) -> Option<NodeId> {
    let order = |id: NodeId| -> Option<FieldOrder> {
        match arena.node(arena.primary(id)?) {
            Node::Scalar(scalar) => Some(scalar.order.clone()),
            _ => None,
        }
    };
    match (
        left.filter(|id| arena.primary(*id).is_some()),
        right.filter(|id| arena.primary(*id).is_some()),
    ) {
        (None, other) | (other, None) => other,
        (Some(left), Some(right)) => {
            let left_order = order(left)?;
            let right_order = order(right)?;
            if left_order.before(&right_order) {
                Some(right)
            } else {
                Some(left)
            }
        }
    }
}

fn latest_config_text(
    compiler: &Compiler,
    config: NodeId,
    left: &str,
    right: &str,
) -> Option<String> {
    let chosen = latest_primary(
        &compiler.arena,
        config_field(compiler, config, left),
        config_field(compiler, config, right),
    )?;
    compiler
        .arena
        .primary(chosen)
        .and_then(|node| scalar_text(compiler, node))
}

fn override_map(
    compiler: &Compiler,
    config: NodeId,
    name: &str,
) -> std::collections::BTreeMap<String, String> {
    let Some(field) = config_field(compiler, config, name) else {
        return std::collections::BTreeMap::new();
    };
    let Some(map) = compiler.arena.map(field) else {
        return std::collections::BTreeMap::new();
    };
    let Node::Map(map_node) = compiler.arena.node(map) else {
        return std::collections::BTreeMap::new();
    };
    map_node
        .fields
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|field| {
            let Node::Field(field_node) = compiler.arena.node(field) else {
                return None;
            };
            let value = compiler
                .arena
                .primary(field)
                .and_then(|node| scalar_text(compiler, node))?;
            Some((field_node.name.scalar_string().to_ascii_uppercase(), value))
        })
        .collect()
}

/// Extracts source configuration after IR substitutions and validation.
#[must_use]
pub fn extract_config(compiler: &Compiler, root: NodeId) -> Option<DiagramConfig> {
    let config = config_map(compiler, root)?;
    let mut output = DiagramConfig {
        theme_overrides: override_map(compiler, config, "theme-overrides"),
        dark_theme_overrides: override_map(compiler, config, "dark-theme-overrides"),
        ..Default::default()
    };
    let text = |name: &str| {
        config_field(compiler, config, name)
            .and_then(|field| compiler.arena.primary(field))
            .and_then(|node| scalar_text(compiler, node))
    };
    output.animate_interval = text("animate-interval")
        .as_deref()
        .and_then(animation_milliseconds);
    output.animate_duration = text("animate-duration")
        .as_deref()
        .and_then(animation_milliseconds);
    output.animate_progress = text("animate-progress").and_then(|value| bool_value(&value));
    output.animate_progress_color = text("animate-progress-color");
    output.scale = text("scale")
        .as_deref()
        .and_then(d2_rs_core::parse_d2_float)
        .filter(|scale| scale.is_finite() && *scale > 0.0);
    output.force_appendix = text("force-appendix").as_deref().and_then(bool_value);
    output.sketch = text("sketch").and_then(|value| bool_value(&value));
    output.center = text("center").and_then(|value| bool_value(&value));
    output.theme_id = latest_config_text(compiler, config, "theme", "theme-id")
        .and_then(|value| resolve_theme_id(&value).ok());
    output.dark_theme_id = latest_config_text(compiler, config, "dark-theme", "dark-theme-id")
        .and_then(|value| resolve_theme_id(&value).ok());
    output.pad = text("pad").and_then(|value| value.parse().ok());
    output.layout_engine = text("layout-engine");
    if let Some(field) = config_field(compiler, config, "data")
        && let Some(map) = compiler.arena.map(field)
        && let Node::Map(map_node) = compiler.arena.node(map)
    {
        for entry in map_node.fields.clone().unwrap_or_default() {
            let Node::Field(entry_node) = compiler.arena.node(entry) else {
                continue;
            };
            if let Some(value) = config_data_value(compiler, entry) {
                output
                    .data
                    .insert(entry_node.name.scalar_string().to_owned(), value);
            }
        }
    }
    Some(output)
}

/// Extracts source configuration and validates the late `compileConfig`
/// checks that D2 performs after IR and graph compilation.
pub fn extract_config_checked(
    compiler: &Compiler,
    root: NodeId,
) -> Result<Option<DiagramConfig>, Vec<d2_rs_core::ast::Error>> {
    for name in ["theme-overrides", "dark-theme-overrides"] {
        let Some(config) = config_map(compiler, root) else {
            return Ok(None);
        };
        let Some(field) = config_field(compiler, config, name) else {
            continue;
        };
        let Some(map) = compiler.arena.map(field) else {
            continue;
        };
        let Node::Map(map_node) = compiler.arena.node(map) else {
            continue;
        };
        let mut errors = Vec::new();
        for entry in map_node.fields.clone().unwrap_or_default() {
            let Node::Field(entry_node) = compiler.arena.node(entry) else {
                continue;
            };
            let code = entry_node.name.scalar_string().to_owned();
            let message = if !CONFIG_THEME_CODES.contains(&code.to_ascii_uppercase().as_str()) {
                Some(format!("\"{code}\" is not a valid theme code"))
            } else {
                let color = compiler
                    .arena
                    .primary(entry)
                    .and_then(|primary| scalar_text(compiler, primary))
                    .unwrap_or_default();
                (!valid_theme_color(&color)).then(|| {
                    format!(
                        "expected \"{code}\" to be a valid named color (\"orange\") or a hex code (\"#f0ff3a\")"
                    )
                })
            };
            if let Some(message) = message {
                let ast =
                    d2_rs_core::ast::Child::Key(compiler.arena.last_primary_key(entry).unwrap());
                errors.push(error(&ast, message));
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
    }
    Ok(extract_config(compiler, root))
}

impl Compiler {
    pub(super) fn validate_configs(&mut self, configs: Option<NodeId>) {
        let Some(configs) = configs else { return };
        let Some(map) = self.arena.map(configs) else {
            return;
        };
        let parent = self.arena.parent_map(configs).unwrap();
        let board = self.arena.parent_map(parent).unwrap();
        let Node::Field(config) = self.arena.node(configs) else {
            unreachable!()
        };
        let config_name = config.name.clone();
        let name = ByteString::from(config_name.scalar_bytes())
            .to_text()
            .into_owned();
        if self.arena.board_kind(board).is_empty() {
            self.config_error(configs, format!("\"{name}\" can only appear at root vars"));
            return;
        }
        let Node::Map(m) = self.arena.node(map) else {
            unreachable!()
        };
        let fields = m.fields.clone().unwrap_or_default();
        for field in fields {
            let Node::Field(f) = self.arena.node(field) else {
                unreachable!()
            };
            let name = ByteString::from(f.name.scalar_bytes())
                .to_text()
                .into_owned();
            let field_name = f.name.clone();
            let has_composite = f.composite.is_some();
            let mut value = String::new();
            let map_property = matches!(
                name.as_str(),
                "theme-overrides" | "dark-theme-overrides" | "data"
            );
            if let Some(primary) = f.primary {
                let Node::Scalar(s) = self.arena.node(primary) else {
                    unreachable!()
                };
                value = ByteString::from(s.value.scalar_bytes())
                    .to_text()
                    .into_owned();
            } else if !map_property {
                self.config_error(field, format!("\"{name}\" needs a value"));
                continue;
            }
            if root_playback_setting(&name)
                && !self.arena.root(board)
                && !self
                    .arena
                    .last_ref(field)
                    .and_then(|reference| reference.context())
                    .is_some_and(|context| context.read().imported_playback_root)
            {
                let path = [
                    d2_rs_core::ast::raw_string_box("vars", true),
                    config_name.clone(),
                    field_name,
                ];
                let root = self.arena.root_map(board);
                let local = self
                    .arena
                    .last_ref(field)
                    .and_then(|reference| reference.ast());
                let inherited = self
                    .arena
                    .get_field_indexed(root, &path)
                    .and_then(|global| self.arena.last_ref(global))
                    .and_then(|reference| reference.ast())
                    .zip(local)
                    .is_some_and(|(global, local)| global.ptr_eq(&local));
                if !inherited {
                    self.config_error(
                        field,
                        format!("\"{name}\" can only be set in the diagram's root vars.d2-config"),
                    );
                    continue;
                }
            }
            match name.as_str() {
                "animate-duration" => {
                    if has_composite
                        || animation_milliseconds(&value)
                            .is_none_or(|duration| duration > MAX_TWEEN_DURATION_MS)
                    {
                        let value = crate::parser::quote_input(value.as_bytes());
                        self.config_error(field, format!("expected \"animate-duration\" between 0ms and 10m in whole milliseconds, got {value}"));
                    }
                }
                "animate-interval" => {
                    if has_composite || animation_milliseconds(&value).is_none() {
                        let value = crate::parser::quote_input(value.as_bytes());
                        self.config_error(field, format!("expected a non-negative whole number of milliseconds or a duration in whole milliseconds for \"animate-interval\", got {value}"));
                    }
                }
                "animate-progress-color" => {
                    if value.is_empty() || has_composite {
                        self.config_error(
                            field,
                            "\"animate-progress-color\" needs a single color".into(),
                        );
                    } else if let Err(error) = validate_animate_progress_color(&value) {
                        self.config_error(field, format!("\"animate-progress-color\": {error}"));
                    }
                }
                "scale" => {
                    if has_composite
                        || d2_rs_core::parse_d2_float(&value).is_none_or(|scale| {
                            !scale.is_finite() || (scale <= 0.0 && scale != -1.0)
                        })
                    {
                        let value = crate::parser::quote_input(value.as_bytes());
                        self.config_error(field, format!("expected a finite positive scale or -1 for automatic sizing, got {value}"));
                    }
                }
                "sketch" | "center" | "force-appendix" | "animate-progress" => {
                    if bool_value(&value).is_none()
                        || ((name == "force-appendix" || name == "animate-progress")
                            && has_composite)
                    {
                        self.config_error(
                            field,
                            format!("expected a boolean for \"{name}\", got \"{value}\""),
                        );
                    }
                }
                "theme-overrides" | "dark-theme-overrides" | "data" => {
                    if self.arena.map(field).is_none() {
                        self.config_error(field, format!("\"{name}\" needs a map"));
                    }
                }
                "theme" | "dark-theme" => {
                    if let Err(error) = resolve_theme_id(&value) {
                        self.config_error(field, format!("{name}: {error}"));
                    }
                }
                "theme-id" | "dark-theme-id" => {
                    if let Err(error) = resolve_theme_id(&value) {
                        self.config_error(field, format!("{name}: {error}"));
                        continue;
                    }
                    let replacement = name.trim_end_matches("-id");
                    let message = format!(
                        "config key \"{name}\" is deprecated and will be removed in D2 1.0. Use \"{replacement}\" instead."
                    );
                    if let Some(range) = config_key_range(self, field) {
                        self.push_source_warning("deprecated-config-key", range, message);
                    }
                }
                "pad" => {
                    if value.parse::<i64>().is_err() {
                        self.config_error(
                            field,
                            format!("expected an integer for \"{name}\", got \"{value}\""),
                        );
                    }
                }
                "layout-engine" => {}
                _ => self.config_error(field, format!("\"{name}\" is not a valid config")),
            }
        }
    }
    /// d2ir.markImportedPlaybackRoot. A standalone file imported as a board
    /// keeps its root playback declarations; a new assignment at the import
    /// site does not.
    pub(super) fn mark_imported_playback_root(&mut self, importer: NodeId, node: NodeId) {
        if self.arena.board_kind(importer).is_empty() {
            return;
        }
        let root = match self.arena.node(node) {
            Node::Map(_) => node,
            Node::Field(_) => {
                if self.arena.parent(node).is_none() || self.arena.board_kind(node).is_empty() {
                    return;
                }
                let Some(parent_map) = self.arena.parent_map(node) else {
                    return;
                };
                self.arena.root_map(parent_map)
            }
            _ => return,
        };
        let Some(config) = self.arena.get_field_indexed(
            root,
            &[
                d2_rs_core::ast::raw_string_box("vars", true),
                d2_rs_core::ast::raw_string_box("d2-config", true),
            ],
        ) else {
            return;
        };
        let Some(config_map) = self.arena.map(config) else {
            return;
        };
        let fields = match self.arena.node(config_map) {
            Node::Map(map) => map.fields.clone().unwrap_or_default(),
            _ => return,
        };
        for field in fields {
            let Node::Field(node) = self.arena.node(field) else {
                continue;
            };
            if node.name.unbox().is_none() {
                continue;
            }
            let name = ByteString::from(node.name.scalar_bytes())
                .to_text()
                .into_owned();
            if !root_playback_setting(&name) {
                continue;
            }
            let Some(context) = self
                .arena
                .last_ref(field)
                .and_then(|reference| reference.context())
            else {
                continue;
            };
            context.write().imported_playback_root = true;
        }
    }

    fn config_error(&mut self, node: NodeId, message: String) {
        let ast = self.arena.last_ref(node).unwrap().ast().unwrap();
        self.errors.push(error(&ast, message));
    }
}

fn config_key_range(compiler: &Compiler, field: NodeId) -> Option<d2_rs_core::ast::Range> {
    let Node::Field(node) = compiler.arena.node(field) else {
        return None;
    };
    if let Some(unquoted) = &node.name.unquoted_string {
        return Some(unquoted.read().range.clone());
    }
    compiler
        .arena
        .last_ref(field)
        .and_then(|reference| reference.ast())
        .map(|node| node.range())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animate_progress_color_matches_d2target_validation() {
        for paint in ["", "#abc", "#AABBCC", "Red", "darkgray"] {
            assert_eq!(validate_animate_progress_color(paint), Ok(()), "{paint}");
        }
        assert_eq!(
            validate_animate_progress_color("transparent").unwrap_err(),
            "expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"transparent\""
        );
        assert_eq!(
            validate_animate_progress_color("currentcolor").unwrap_err(),
            "expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"currentcolor\""
        );
        assert_eq!(
            validate_animate_progress_color("a\"b").unwrap_err(),
            "expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"a\\\"b\""
        );
        assert!(validate_animate_progress_color("#abcd").is_err());
        assert!(validate_animate_progress_color("nope").is_err());
    }
}
