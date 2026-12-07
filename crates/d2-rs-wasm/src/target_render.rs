// SPDX-License-Identifier: MPL-2.0
//! Pinned master d2wasm.Render target boundary, independent of source compilation.
use crate::public_compile_request;
use base64::{Engine, engine::general_purpose::STANDARD};
use d2_rs_render::{RenderOptions, target::TargetDiagram};
use d2_rs_text::d2fonts::CustomFonts;
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Map, Value, json, value::RawValue};
use std::{borrow::Cow, collections::BTreeMap, fmt};

pub(super) fn render(diagram_json: &str, options_json: &str) -> Result<String, String> {
    render_checked(diagram_json, options_json).map_err(|error| error.message)
}

pub(super) fn render_compiled(
    diagram_json: &str,
    options: Map<String, Value>,
    fonts: CustomFonts,
    layer_duration_ms: i64,
) -> Result<String, String> {
    // Serde wrote this diagram from compiler-owned records. Only the target
    // projection needs decoding. Request options and fonts already passed
    // the public request decoder.
    let diagram =
        serde_json::from_str(diagram_json).map_err(|_| "invalid JSON input".to_owned())?;
    if !fonts.regular.is_empty() {
        public_compile_request::register_fonts_and_initialize_ruler(&fonts)?;
    }
    render_prepared(diagram, options, source_config(layer_duration_ms), fonts)
        .map_err(|error| error.message)
}

// Source projection has already resolved every render option held by the
// saved Config. The linked-layer transition duration is not a render option:
// d2wasm.render reads it from the root Config alone (functions.go:729).
fn source_config(layer_duration_ms: i64) -> Map<String, Value> {
    let mut config = Map::new();
    if layer_duration_ms != 0 {
        config.insert("animateDuration".to_owned(), layer_duration_ms.into());
    }
    config
}

// The normal source path decodes its own JSON projection. When a ratio
// cannot be represented in JSON, decode its original bits before sampling or
// render validation. The raw target API still uses the public JSON decoder.
pub(super) fn render_compiled_diagram(
    diagram: TargetDiagram,
    options: Map<String, Value>,
    fonts: Option<CustomFonts>,
    source_fonts: Option<&Value>,
    layer_duration_ms: i64,
) -> Result<String, String> {
    let fonts = if let Some(fonts) = fonts {
        if !fonts.regular.is_empty() {
            public_compile_request::register_fonts_and_initialize_ruler(&fonts)?;
        }
        fonts
    } else {
        public_compile_request::render_source_font_snapshot(source_fonts)?
    };
    render_prepared(diagram, options, source_config(layer_duration_ms), fonts)
        .map_err(|error| error.message)
}

/// Private source target transport for cloud ratios outside the JSON number
/// domain. Go's exporter passes these values to its typed target as-is
/// (d2exporter/export.go:258-261), even in an intermediate step sample.
pub(super) mod source_ratios {
    use super::{TargetDiagram, Value};
    use d2_rs_core::NodeId;
    use d2_rs_language::compiler::SourceNodeStyle;
    use d2_rs_tala::LayoutResult;
    use serde::de::value::{MapDeserializer, SeqDeserializer};
    use serde::{
        Deserialize, Deserializer,
        de::{IntoDeserializer, Visitor},
    };
    use std::collections::BTreeMap;

    #[cold]
    pub(crate) fn retain(
        shape: &mut Value,
        layout: &LayoutResult,
        styles: &BTreeMap<NodeId, SourceNodeStyle>,
        id: NodeId,
    ) -> bool {
        if shape.get("contentAspectRatio") != Some(&Value::Null) {
            return false;
        }
        let ratio = layout.content_aspect_ratios.get(&id).copied().or_else(|| {
            styles
                .get(&id)?
                .content_aspect_ratio_bits
                .map(f64::from_bits)
        });
        if let Some(ratio) = ratio.filter(|ratio| !ratio.is_finite()) {
            shape["contentAspectRatio"] = Value::String(ratio.to_bits().to_string());
            return true;
        }
        false
    }

    #[cold]
    pub(crate) fn decode_diagram(encoded: &[u8]) -> Result<TargetDiagram, String> {
        let value = serde_json::from_slice(encoded).map_err(|error| error.to_string())?;
        decode_value(&value)
    }

    pub(crate) fn decode_value(value: &Value) -> Result<TargetDiagram, String> {
        TargetDiagram::deserialize(SourceValue::Json(value)).map_err(|error| error.to_string())
    }

    enum SourceValue<'a> {
        Json(&'a Value),
        Ratio(f64),
    }

    impl<'de> IntoDeserializer<'de, serde_json::Error> for SourceValue<'de> {
        type Deserializer = Self;

        fn into_deserializer(self) -> Self {
            self
        }
    }

    impl<'de> Deserializer<'de> for SourceValue<'de> {
        type Error = serde_json::Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self {
                Self::Ratio(value) => visitor.visit_f64(value),
                Self::Json(Value::Object(map)) => {
                    MapDeserializer::new(map.iter().map(|(key, value)| {
                        let decoded = if key == "contentAspectRatio"
                            && let Some(bits) = value.as_str().and_then(|text| text.parse().ok())
                        {
                            Self::Ratio(f64::from_bits(bits))
                        } else {
                            Self::Json(value)
                        };
                        (key.as_str(), decoded)
                    }))
                    .deserialize_any(visitor)
                }
                Self::Json(Value::Array(items)) => {
                    SeqDeserializer::new(items.iter().map(Self::Json)).deserialize_any(visitor)
                }
                Self::Json(value) => value.deserialize_any(visitor),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self {
                Self::Json(Value::Null) => visitor.visit_none(),
                value => visitor.visit_some(value),
            }
        }

        fn deserialize_newtype_struct<V: Visitor<'de>>(
            self,
            name: &'static str,
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            match self {
                Self::Json(value) => value.deserialize_newtype_struct(name, visitor),
                value => visitor.visit_newtype_struct(value),
            }
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 u8 u16 u32 u64 f32 f64 char str string bytes
            byte_buf unit unit_struct seq tuple tuple_struct map struct enum
            identifier ignored_any
        }
    }
}

#[derive(serde::Serialize)]
struct RenderError {
    message: String,
    code: u16,
}
impl RenderError {
    fn bad_request(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            code: 400,
        }
    }
}
impl From<String> for RenderError {
    fn from(message: String) -> Self {
        Self { message, code: 500 }
    }
}

/// Same data/error envelope as wrapWASMCall(Render), including its typed codes.
pub(super) fn response(diagram_json: &str, options_json: &str) -> String {
    match render_checked(diagram_json, options_json) {
        Ok(svg) if svg.is_empty() => serde_json::json!({"data": null}),
        Ok(svg) => serde_json::json!({"data": STANDARD.encode(svg)}),
        Err(error) => serde_json::json!({"error": error}),
    }
    .to_string()
}

fn render_checked(diagram_json: &str, options_json: &str) -> Result<String, RenderError> {
    // Go decodes the whole request before checking whether it has a diagram.
    let options =
        public_compile_request::render_options(options_json).map_err(RenderError::bad_request)?;
    let diagram = TargetDiagram::decode_json(diagram_json.as_bytes())
        .map_err(|_| RenderError::bad_request("invalid JSON input"))?
        .ok_or_else(|| RenderError::bad_request("missing 'diagram' field in input JSON"))?;
    let TargetMetadata {
        config,
        custom_fonts,
    } = target_metadata(diagram_json)?;
    let fonts = public_compile_request::render_fonts(custom_fonts).map_err(|message| {
        if message.starts_with("text ruler cannot be initialized:") {
            RenderError::from(message)
        } else {
            RenderError::bad_request(message)
        }
    })?;
    render_prepared(diagram, options, config, fonts)
}

fn render_prepared(
    mut diagram: TargetDiagram,
    mut options: Map<String, Value>,
    config: Map<String, Value>,
    fonts: CustomFonts,
) -> Result<String, RenderError> {
    // functions.go:502: validate the original tree before GetBoard and before
    // single-board rendering removes descendants. Invalid unselected boards
    // are still errors at this public boundary.
    diagram
        .validate_render_target()
        .map_err(|error| RenderError::bad_request(format!("invalid diagram: {error}")))?;
    // functions.go render validates the request color after the diagram and
    // before the interval. A config fill is not this check.
    if let Some(color) = options.get("animateProgressColor").and_then(Value::as_str) {
        d2_rs_language::compiler::validate_animate_progress_color(color)
            .map_err(|error| RenderError::bad_request(format!("animateProgressColor: {error}")))?;
    }
    // d2wasm.render resolves progress through the saved Config: an explicit
    // option wins, then the source setting, then whether an interval is set.
    let saved_progress = config.get("animateProgress").and_then(Value::as_bool);
    let saved_progress_color = config
        .get("animateProgressColor")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let layer_duration_ms = config
        .get("animateDuration")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    for (key, value) in config {
        if !value.is_null() && key != "animateProgress" && key != "animateProgressColor" {
            options.entry(key).or_insert(value);
        }
    }
    public_compile_request::validate_interval(options.get("animateInterval"))
        .map_err(RenderError::bad_request)?;
    if options.get("scale").and_then(Value::as_f64) == Some(-1.0) {
        options.remove("scale");
    }
    let target = options.get("target").and_then(Value::as_str).unwrap_or("");
    let (selected, descendants) = if target == "*" {
        ("", true)
    } else if let Some(base) = target.strip_suffix(".*") {
        (base, true)
    } else {
        (target, false)
    };
    // Go skips ParseKey only for the exact root selectors, so `.*` must
    // still parse the empty prefix and fail before checking the interval.
    let path = if matches!(target, "" | "*") {
        Vec::new()
    } else {
        d2_rs_language::parse_key(selected.as_bytes())
            .ok()
            .and_then(|key| key.string_ida())
            .ok_or_else(|| {
                RenderError::bad_request(format!("target '{selected}' not recognized"))
            })?
    };
    let interval = options
        .get("animateInterval")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if descendants && interval <= 0 {
        return Err(format!("target '{target}' only supported for animated SVGs").into());
    }
    let not_found =
        || RenderError::bad_request(format!("render target '{}' not found", path.join(".")));
    if diagram.get_board(&path).is_none() {
        return Err(not_found());
    }
    if options.get("ascii") == Some(&Value::Bool(true)) {
        if descendants {
            return Err(RenderError::bad_request(
                "ASCII rendering does not support multi-board animation",
            ));
        }
        let board = diagram.get_board(&path).ok_or_else(not_found)?;
        return d2_rs_export::ascii_target::render(
            &board.without_children(),
            options
                .get("asciiMode")
                .and_then(Value::as_str)
                .unwrap_or("extended"),
            options.get("scale").and_then(Value::as_f64),
        )
        .map_err(|error| format!("ASCII render failed: {error}").into());
    }
    // functions.go:611-621. Late sketch walks the original tree so a selected
    // subtree still receives its incoming pencil samples. Compile-time sketch
    // already sampled those frames.
    let sketch = options.get("sketch") == Some(&Value::Bool(true));
    if interval > 0 && descendants && sketch {
        if let Some(duration) = diagram.late_sketch_duration() {
            if let Err(error) = d2_rs_render::target::transitions::prepare_sketch_transitions(
                &mut diagram,
                duration,
            ) {
                return Err(RenderError::bad_request(format!(
                    "cannot prepare sketch animation: {error}"
                )));
            }
        }
    }
    let board = diagram.get_board(&path).ok_or_else(not_found)?;
    let board = if descendants {
        Cow::Borrowed(board)
    } else {
        Cow::Owned(board.without_children())
    };
    // Render computes the selected target's recursive hash before rendering
    // any frames, including when a folder-only tree has no painted boards.
    // Go hashes after late sketch, so the new pencil samples are included.
    if interval > 0 {
        board
            .hash_input()
            .map_err(|error| format!("cannot process animate interval: {error}"))?;
    }
    // Animated frames currently defer scale validation to the wrapper.
    // A flat SVG validates it after paint and padding in the renderer.
    if interval > 0
        && let Some(scale) = options.get("scale").and_then(Value::as_f64)
        && scale <= 0.0
    {
        // An animated folder-only hierarchy can return nil before any render.
        fn has_painted_board(board: &TargetDiagram) -> bool {
            !board.is_folder_only() || board.children().any(has_painted_board)
        }
        if descendants && !has_painted_board(&board) {
            return Ok(String::new());
        }
        return Err(format!("render failed: SVG scale {scale} produces invalid dimensions").into());
    }

    let no_xml = options.get("noXMLTag") == Some(&Value::Bool(true));
    let playback = d2_rs_render::SvgPlaybackOptions {
        show_progress: options
            .get("animateProgress")
            .and_then(Value::as_bool)
            .or(saved_progress)
            .unwrap_or(interval > 0),
        progress_color: options
            .get("animateProgressColor")
            .and_then(Value::as_str)
            .filter(|color| !color.is_empty())
            .map_or(saved_progress_color, str::to_owned),
        layer_duration_ms: Some(layer_duration_ms),
    };
    let options = RenderOptions {
        custom_fonts: fonts,
        ..native_options(&options)
    };
    let bytes = board
        .render_wasm_svg_with_playback(
            &options,
            sketch,
            no_xml,
            interval as u64,
            descendants,
            Some((&playback, &path)),
        )
        .map_err(|message| {
            if message.starts_with("invalid timeline: ") {
                return RenderError::bad_request(message);
            }
            // The renderer wraps frame errors twice. Go's renderSingleBoard
            // wraps them once and passes other stage errors through unchanged.
            let message = match message.strip_prefix("render failed: render failed: ") {
                Some(error) => format!("render failed: {error}"),
                None => message,
            };
            RenderError::from(message)
        })?;
    String::from_utf8(bytes).map_err(|error| error.to_string().into())
}
#[derive(Default)]
struct TargetMetadata {
    config: Map<String, Value>,
    custom_fonts: Option<public_compile_request::DecodedFonts>,
}

// Read the font snapshot and v0.10.0 configuration used by the SDK.
// TargetDiagram decodes the renderable tree separately.
fn target_metadata(json: &str) -> Result<TargetMetadata, RenderError> {
    let json = d2_rs_lib::prepare_go_json_input(json.as_bytes())
        .map_err(|_| RenderError::bad_request("invalid JSON input"))?;
    serde_json::from_slice(&json).map_err(|_| RenderError::bad_request("invalid JSON input"))
}

impl<'de> Deserialize<'de> for TargetMetadata {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = TargetMetadata;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("target diagram")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut metadata = TargetMetadata::default();
                while let Some(key) = map.next_key::<String>()? {
                    match public_compile_request::fold_field_name(&key).as_str() {
                        "config" => {
                            // encoding/json merges repeated pointer objects and resets on null.
                            if let Some(raw) = map.next_value::<Option<&RawValue>>()? {
                                serde_json::Deserializer::from_str(raw.get())
                                    .deserialize_map(SavedRenderConfig(&mut metadata.config))
                                    .map_err(serde::de::Error::custom)?;
                            } else {
                                metadata.config.clear();
                            }
                        }
                        "customfonts" => {
                            // A repeated object overlays the same snapshot. Null
                            // clears it, and malformed faces fail during decoding.
                            if let Some(raw) = map.next_value::<Option<&RawValue>>()? {
                                serde_json::Deserializer::from_str(raw.get())
                                    .deserialize_map(public_compile_request::SavedFonts(
                                        metadata.custom_fonts.get_or_insert_default(),
                                    ))
                                    .map_err(serde::de::Error::custom)?;
                            } else {
                                metadata.custom_fonts = None;
                            }
                        }
                        _ => {
                            map.next_value::<&RawValue>()?;
                        }
                    }
                }
                Ok(metadata)
            }
        }
        d.deserialize_map(Fields)
    }
}

struct SavedRenderConfig<'a>(&'a mut Map<String, Value>);

impl<'de> Visitor<'de> for SavedRenderConfig<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("d2target.Config object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            // d2target.Config decodes these fields even if explicit render options override them.
            let (canonical, value) = match public_compile_request::fold_field_name(&key).as_str() {
                "animateinterval" => ("animateInterval", json!(saved_config_integer(&mut map)?)),
                "forceappendix" => ("forceAppendix", json!(map.next_value::<Option<bool>>()?)),
                "scale" => ("scale", json!(map.next_value::<Option<f64>>()?)),
                "animateduration" => ("animateDuration", json!(saved_config_integer(&mut map)?)),
                "animateprogress" => ("animateProgress", json!(map.next_value::<Option<bool>>()?)),
                "animateprogresscolor" => (
                    "animateProgressColor",
                    json!(map.next_value::<Option<String>>()?),
                ),
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            self.0.insert(canonical.into(), value);
        }
        Ok(())
    }
}

fn saved_config_integer<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<i64>, A::Error> {
    // Go accepts -0 for an integer but rejects 0.0 and 0e0.
    map.next_value::<Option<&RawValue>>()?
        .map(|raw| raw.get().parse())
        .transpose()
        .map_err(serde::de::Error::custom)
}

fn native_options(options: &Map<String, Value>) -> RenderOptions {
    let colors = |name: &str| -> BTreeMap<String, String> {
        options
            .get(name)
            .and_then(Value::as_object)
            .map(|colors| {
                colors
                    .iter()
                    .filter_map(|(key, value)| {
                        value
                            .as_str()
                            .map(|value| (key.to_ascii_uppercase(), value.to_owned()))
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    RenderOptions {
        pad: options.get("pad").and_then(Value::as_i64).unwrap_or(100) as f64,
        scale: options.get("scale").and_then(Value::as_f64),
        center: options.get("center") == Some(&Value::Bool(true)),
        theme_id: options.get("themeID").and_then(Value::as_i64),
        dark_theme_id: options.get("darkThemeID").and_then(Value::as_i64),
        theme_overrides: colors("themeOverrides"),
        dark_theme_overrides: colors("darkThemeOverrides"),
        salt: options
            .get("salt")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        force_appendix: options.get("forceAppendix") == Some(&Value::Bool(true)),
        ..Default::default()
    }
}
#[cfg(test)]
mod request_tests {
    use super::*;

    #[test]
    fn render_decodes_options_before_checking_the_diagram_pointer() {
        for (options, message) in [
            (r#"{"pad":"bad"}"#, "invalid JSON input"),
            (r#"{"SkEtCh":0,"sketch":false}"#, "invalid JSON input"),
            ("false", "invalid JSON input"),
            ("null", "missing 'diagram' field in input JSON"),
            (
                r#"{"animateInterval":-1}"#,
                "missing 'diagram' field in input JSON",
            ),
        ] {
            let actual: Value = serde_json::from_str(&response("null", options)).unwrap();
            assert_eq!(actual, json!({"error": {"message": message, "code": 400}}));
        }
    }

    #[test]
    fn flat_svg_checks_paint_and_padding_before_scale() {
        for (diagram, options, error) in [
            (
                "{}",
                r#"{"scale":0,"themeOverrides":{"n1":"�"}}"#,
                "theme override N1 uses unsupported color \"�\"",
            ),
            (
                "{}",
                r#"{"scale":0,"pad":-2147483648}"#,
                "padding -2147483648 produces invalid SVG dimensions",
            ),
            (
                "{}",
                r#"{"scale":-1.23e-22}"#,
                "SVG scale -1.23e-22 produces invalid dimensions",
            ),
            (
                r#"{"config":{"scale":-1e-5}}"#,
                "{}",
                "SVG scale -1e-05 produces invalid dimensions",
            ),
            (
                "{}",
                r#"{"scale":1e19}"#,
                "SVG scale 1e+19 produces invalid dimensions",
            ),
        ] {
            let actual: Value = serde_json::from_str(&response(diagram, options)).unwrap();
            assert_eq!(
                actual,
                json!({"error": {
                    "message": format!("render failed: {error}"), "code": 500,
                }})
            );
        }
    }

    #[test]
    fn render_rejects_a_progress_color_after_the_diagram_and_before_the_interval() {
        let color = "animateProgressColor: expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"transparent\"";
        let actual: Value = serde_json::from_str(&response(
            "null",
            r#"{"animateProgressColor":"transparent"}"#,
        ))
        .unwrap();
        assert_eq!(
            actual,
            json!({"error": {"message": "missing 'diagram' field in input JSON", "code": 400}})
        );
        for options in [
            r#"{"animateProgressColor":"transparent"}"#,
            r#"{"animateProgressColor":"transparent","animateInterval":-1}"#,
        ] {
            let actual: Value = serde_json::from_str(&response("{}", options)).unwrap();
            assert_eq!(
                actual,
                json!({"error": {"message": color, "code": 400}}),
                "{options}"
            );
        }
        let painted: Value =
            serde_json::from_str(&response("{}", "{\"animateProgressColor\":\"#abc\"}")).unwrap();
        assert!(
            painted.get("data").and_then(Value::as_str).is_some(),
            "{painted}"
        );
    }

    #[test]
    fn render_options_replace_lone_surrogates_in_keys_and_values() {
        let from_escaped =
            render("{}", r#"{"\ud800":42,"salt":"\udc00","noXMLTag":true}"#).unwrap();
        let from_replacement = render("{}", r#"{"salt":"�","noXMLTag":true}"#).unwrap();
        assert_eq!(from_escaped, from_replacement);
        assert_eq!(
            render("{}", r#"{"target":"\ud800"}"#).unwrap_err(),
            "render target '�' not found"
        );
    }
}

#[cfg(all(test, feature = "oracle-fixtures"))]
mod tests {
    use super::*;

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_master_render_admission_responses() {
        let cases: Vec<Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/render-admission-master.json"
        ))
        .unwrap();
        assert_eq!(cases.len(), 5);
        for case in cases {
            let request: Value = serde_json::from_str(case["request"].as_str().unwrap()).unwrap();
            let got: Value = serde_json::from_str(&response(
                &request["diagram"].to_string(),
                &request["options"].to_string(),
            ))
            .unwrap();
            assert_eq!(got, case["got"], "{}", case["name"]);
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_animation_honors_no_xml_tag() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/target-sdk-source-v090.json"
        ))
        .unwrap();
        let row = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["name"] == "options-edge-clone-7")
            .unwrap();
        assert_eq!(row["options"]["noXMLTag"], true);
        assert_eq!(row["xml"], false);
        let svg = render(&row["diagram"].to_string(), &row["options"].to_string()).unwrap();
        assert!(svg.starts_with("<svg"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn supplied_svg_and_animated_targets_match_original_go_contracts() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/target-sdk-source-v090.json"
        ))
        .unwrap();
        let rows = fixture["cases"].as_array().unwrap();
        assert_eq!(rows.len(), 117);
        for row in rows {
            let actual = render(&row["diagram"].to_string(), &row["options"].to_string());
            if let Some(error) = row["error"].as_str() {
                assert_eq!(actual.unwrap_err(), error, "{}", row["name"]);
                continue;
            }
            let svg = actual.unwrap();
            if let Some(raw) = row["raw_output"].as_str() {
                assert_eq!(svg, raw, "{}", row["name"]);
                continue;
            }
            assert_eq!(
                svg.starts_with("<?xml"),
                row["xml"].as_bool().unwrap(),
                "{}",
                row["name"]
            );
            let document = roxmltree::Document::parse(&svg).unwrap();
            let root = document.root_element();
            if row["root_omits_fill"] == true {
                let background = document
                    .descendants()
                    .find(|n| n.has_tag_name("rect"))
                    .unwrap();
                assert!(
                    background.attribute("fill").is_none(),
                    "{}: empty target root inherited a theme fill",
                    row["name"]
                );
            }
            for (node, field) in [
                (Some(root), "attributes"),
                (
                    root.children().find(|n| n.has_tag_name("svg")),
                    "inner_attributes",
                ),
            ] {
                if row[field].is_null() {
                    assert!(node.is_none());
                    continue;
                }
                let node = node.unwrap();
                for name in ["width", "height", "viewBox", "preserveAspectRatio"] {
                    assert_eq!(
                        node.attribute(name),
                        row[field][name].as_str(),
                        "{} {field} {name}",
                        row["name"]
                    );
                }
            }
            let frames = row["frames"].as_array().unwrap();
            assert_eq!(
                svg.matches("animation: d2Transition-").count(),
                frames.len(),
                "{}",
                row["name"]
            );
            for frame in frames {
                assert!(
                    svg.contains(&format!(
                        "animation: d2Transition-{}-{} {}ms steps(1,end) infinite",
                        frame["hash"].as_str().unwrap(),
                        frame["index"],
                        frame["total_ms"]
                    )),
                    "{}",
                    row["name"]
                );
            }
            if let Some(hash) = row["hash"].as_str() {
                assert!(svg.contains(hash), "{}", row["name"]);
            }
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn raw_ascii_target_matches_go_without_ruler_or_source_compilation() {
        let master: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/render-regressions-master.json"
        ))
        .unwrap();
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/raw-target-render-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["options"]["ascii"] == Value::Bool(true))
            .collect::<Vec<_>>();
        assert_eq!(cases.len(), 8);
        for row in cases {
            let expected = &master["rows"]
                .as_array()
                .unwrap()
                .iter()
                .find(|case| case["kind"] == "ascii" && case["name"] == row["name"])
                .unwrap()["got"];
            let actual: Value = serde_json::from_str(&response(
                &row["diagram"].to_string(),
                &row["options"].to_string(),
            ))
            .unwrap();
            assert_eq!(actual, *expected, "{}", row["name"]);
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn source_exported_legends_render_without_compiling_source() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-render"),
            "tests/fixtures/target-legend-source-v090.json",
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 33);
        for row in cases {
            let svg = render(&row["diagram"].to_string(), &row["options"].to_string()).unwrap();
            assert!(
                svg.contains(row["main_hash"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            assert!(
                svg.contains(&format!("viewBox=\"{}\"", row["viewbox"].as_str().unwrap())),
                "{}",
                row["name"]
            );
        }
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn raw_target_render_does_not_require_source_or_compilation() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-render"),
            "tests/fixtures/public-target-mono-fonts-v090.json",
        ))
        .unwrap();
        for row in fixture["cases"].as_array().unwrap() {
            let diagram = serde_json::to_string(&row["diagram"]).unwrap();
            let options = serde_json::json!({"pad":20,"sketch":row["sketch"],"noXMLTag":true});
            let svg = render(&diagram, &options.to_string()).unwrap();
            assert!(
                svg.contains(row["expected_hash"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            assert!(
                svg.contains(&format!(
                    "viewBox=\"{}\"",
                    row["expected_view_box"].as_str().unwrap()
                )),
                "{}",
                row["name"]
            );
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn target_selection_and_render_only_option_boundary() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::load_str(
            concat!(env!("CARGO_MANIFEST_DIR"), "/../d2-rs-render"),
            "tests/fixtures/public-target-v090.json",
        ))
        .unwrap();
        let row = fixture["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "boards-clone")
            .unwrap();
        let diagram = serde_json::to_string(&row["diagram"]).unwrap();
        assert!(
            render(&diagram, r#"{"target":"layers.alt"}"#)
                .unwrap()
                .starts_with("<?xml")
        );
        assert_eq!(
            render(&diagram, r#"{"target":"missing"}"#).unwrap_err(),
            "render target 'missing' not found"
        );
        assert_eq!(
            render(&diagram, r#"{"target":"*"}"#).unwrap_err(),
            "target '*' only supported for animated SVGs"
        );
        assert_eq!(
            render("null", "{}").unwrap_err(),
            "missing 'diagram' field in input JSON"
        );
        assert_eq!(
            render("{}", r#"{"pad":1.5}"#).unwrap_err(),
            "invalid JSON input"
        );
        assert!(
            render("{}", r#"{"layout":[],"fontRegular":42,"noXMLTag":true}"#)
                .unwrap()
                .starts_with("<svg")
        );
    }
}
