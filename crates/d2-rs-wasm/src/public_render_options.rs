// SPDX-License-Identifier: MPL-2.0
//! d2wasm.CompileResponse.RenderOptions after d2lib configuration/defaults.
use d2_rs_language::compiler::DiagramConfig;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub(super) const FIELDS: [&str; 17] = [
    "pad",
    "sketch",
    "center",
    "themeID",
    "darkThemeID",
    "themeOverrides",
    "darkThemeOverrides",
    "scale",
    "forceAppendix",
    "target",
    "animateInterval",
    // d2js RenderOptions order. The boolean is always present (nil -> null).
    // The color is omitempty.
    "animateProgress",
    "animateProgressColor",
    "salt",
    "noXMLTag",
    "ascii",
    "asciiMode",
];

#[cfg_attr(target_arch = "wasm32", inline(never))]
fn overrides(supplied: Option<&Value>, source: Option<&BTreeMap<String, String>>) -> Value {
    let supplied = supplied.and_then(Value::as_object);
    if supplied.is_none() && source.is_none_or(BTreeMap::is_empty) {
        return Value::Null;
    }
    [
        "N1", "N2", "N3", "N4", "N5", "N6", "N7", "B1", "B2", "B3", "B4", "B5", "B6", "AA2", "AA4",
        "AA5", "AB4", "AB5",
    ]
    .into_iter()
    .map(|key| {
        (
            key.to_ascii_lowercase(),
            match supplied {
                Some(values) => values
                    .get(&key.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or(Value::Null),
                None => source
                    .and_then(|colors| colors.get(key))
                    .map_or(Value::Null, |value| json!(value)),
            },
        )
    })
    .collect::<Map<String, Value>>()
    .into()
}

fn nonempty_progress_color(value: Option<&Value>) -> Option<Value> {
    value
        .and_then(Value::as_str)
        .filter(|color| !color.is_empty())
        .map(|color| Value::String(color.to_owned()))
}

pub(super) fn project(
    options: &Map<String, Value>,
    config: Option<&DiagramConfig>,
) -> Map<String, Value> {
    let mut output = Map::with_capacity(FIELDS.len());
    for field in FIELDS {
        if field == "animateProgressColor" {
            if let Some(color) = nonempty_progress_color(options.get(field)).or_else(|| {
                config
                    .and_then(|config| config.animate_progress_color.as_deref())
                    .filter(|color| !color.is_empty())
                    .map(|color| Value::String(color.to_owned()))
            }) {
                output.insert(field.to_owned(), color);
            }
            continue;
        }
        let requested = options.get(field);
        let value = match field {
            "themeOverrides" => overrides(requested, config.map(|config| &config.theme_overrides)),
            "darkThemeOverrides" => {
                overrides(requested, config.map(|config| &config.dark_theme_overrides))
            }
            _ if let Some(value) = requested.filter(|value| !value.is_null()) => value.clone(),
            "pad" => config.and_then(|config| config.pad).unwrap_or(100).into(),
            "sketch" => config
                .and_then(|config| config.sketch)
                .unwrap_or(false)
                .into(),
            "center" => config
                .and_then(|config| config.center)
                .unwrap_or(false)
                .into(),
            "themeID" => config
                .and_then(|config| config.theme_id)
                .unwrap_or(0)
                .into(),
            "darkThemeID" => json!(config.and_then(|config| config.dark_theme_id)),
            "scale" => json!(config.and_then(|config| config.scale)),
            "forceAppendix" => json!(config.and_then(|config| config.force_appendix)),
            "animateInterval" => json!(config.and_then(|config| config.animate_interval)),
            "animateProgress" => json!(config.and_then(|config| config.animate_progress)),
            _ => Value::Null,
        };
        output.insert(field.to_owned(), value);
    }
    #[cfg(debug_assertions)]
    debug_assert_eq!(
        serde_json::to_vec(&output).unwrap(),
        serde_json::to_vec(&project_with_defaults(options, config)).unwrap(),
    );
    output
}

#[cfg(debug_assertions)]
fn project_with_defaults(
    options: &Map<String, Value>,
    config: Option<&DiagramConfig>,
) -> Map<String, Value> {
    let mut output: Map<String, Value> = FIELDS
        .into_iter()
        .filter_map(|key| {
            let value = options.get(key).cloned().unwrap_or(Value::Null);
            // Map::remove is swap_remove and would reorder the tail.
            if key == "animateProgressColor" && nonempty_progress_color(Some(&value)).is_none() {
                let color = config?.animate_progress_color.as_deref()?;
                return (!color.is_empty()).then(|| (key.to_owned(), json!(color)));
            }
            Some((key.to_owned(), value))
        })
        .collect();
    // Compile forwards only these render values to d2lib. Configuration fills
    // nil pointers; defaults then fill pad/sketch/center/themeID.
    let empty = DiagramConfig::default();
    let config = config.unwrap_or(&empty);
    for (key, value) in [
        ("pad", json!(config.pad.unwrap_or(100))),
        ("sketch", json!(config.sketch.unwrap_or(false))),
        ("center", json!(config.center.unwrap_or(false))),
        ("themeID", json!(config.theme_id.unwrap_or(0))),
        ("darkThemeID", json!(config.dark_theme_id)),
        ("scale", json!(config.scale)),
        ("forceAppendix", json!(config.force_appendix)),
        ("animateInterval", json!(config.animate_interval)),
        ("animateProgress", json!(config.animate_progress)),
    ] {
        if output[key].is_null() {
            output.insert(key.to_owned(), value);
        }
    }
    for (key, source) in [
        ("themeOverrides", &config.theme_overrides),
        ("darkThemeOverrides", &config.dark_theme_overrides),
    ] {
        output.insert(key.into(), overrides(output.get(key), Some(source)));
    }
    output
}
