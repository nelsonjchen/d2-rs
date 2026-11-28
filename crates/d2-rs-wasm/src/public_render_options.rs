// SPDX-License-Identifier: MPL-2.0
//! d2wasm.CompileResponse.RenderOptions after d2lib configuration/defaults.
use d2_rs_language::compiler::DiagramConfig;
use serde_json::{Map, Value, json};

pub(super) const FIELDS: [&str; 15] = [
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
    "salt",
    "noXMLTag",
    "ascii",
    "asciiMode",
];

fn overrides(
    supplied: Option<&Map<String, Value>>,
    source: &std::collections::BTreeMap<String, String>,
) -> Value {
    if supplied.is_none() && source.is_empty() {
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
                None => source.get(key).map_or(Value::Null, |value| json!(value)),
            },
        )
    })
    .collect::<Map<String, Value>>()
    .into()
}

pub(super) fn project(
    options: &Map<String, Value>,
    config: Option<&DiagramConfig>,
) -> Map<String, Value> {
    let mut output: Map<String, Value> = FIELDS
        .into_iter()
        .map(|key| {
            (
                key.to_owned(),
                options.get(key).cloned().unwrap_or(Value::Null),
            )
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
    ] {
        if output[key].is_null() {
            output.insert(key.to_owned(), value);
        }
    }
    for (key, source) in [
        ("themeOverrides", &config.theme_overrides),
        ("darkThemeOverrides", &config.dark_theme_overrides),
    ] {
        output.insert(key.into(), overrides(output[key].as_object(), source));
    }
    output
}
