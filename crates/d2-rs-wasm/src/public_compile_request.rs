// SPDX-License-Identifier: MPL-2.0
//! d2wasm.CompileRequest's encoding/json boundary, before source compilation.
use base64::{
    Engine as _,
    engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig, STANDARD},
};
use d2_rs_core::quote_go_bytes;
use d2_rs_text::d2fonts::{CustomFonts, FontStyle, add_font_family};
use serde::{
    Deserialize, Deserializer,
    de::{IgnoredAny, MapAccess, Visitor},
};
use serde_json::{Map, Value};
use std::{cell::RefCell, collections::BTreeMap, fmt};

const FONT_FIELDS: [(&str, FontStyle); 4] = [
    ("fontRegular", FontStyle::Regular),
    ("fontItalic", FontStyle::Italic),
    ("fontBold", FontStyle::Bold),
    ("fontSemibold", FontStyle::Semibold),
];

thread_local! {
    static PUBLIC_FONTS: RefCell<Option<CustomFonts>> = const { RefCell::new(None) };
}

fn register_fonts_and_initialize_ruler(fonts: &CustomFonts) -> Result<(), String> {
    PUBLIC_FONTS.with(|state| {
        let mut current = state.borrow_mut();
        if current.as_ref() == Some(fonts) {
            return Ok(());
        }
        // v0.10.0 AddFontFamily stages all encodings before the swap.
        for (_, style) in FONT_FIELDS {
            if let Some(bytes) = fonts.regular.get(&style) {
                validate_font_woff(bytes)?;
            }
        }
        // Check the ruler before replacing the current family, so requests
        // following a rejected replacement see the last valid faces.
        for style in d2_rs_text::d2fonts::FONT_STYLES {
            if let Some(error) = fonts
                .regular
                .get(&style)
                .and_then(|bytes| ruler_font_error(bytes))
            {
                return Err(format!("text ruler cannot be initialized: {error}"));
            }
        }
        // A present, empty snapshot installs the bundled faces under "custom".
        // The shared CustomFonts registration skips empty maps.
        let face = |style| fonts.regular.get(&style).map(Vec::as_slice);
        add_font_family(
            "custom",
            face(FontStyle::Regular),
            face(FontStyle::Italic),
            face(FontStyle::Bold),
            face(FontStyle::Semibold),
        )?;
        *current = Some(fonts.clone());
        Ok(())
    })
}

fn ruler_font_error(bytes: &[u8]) -> Option<String> {
    // sfnt.Collection.initialize first reads16 bytes, then its signature.
    if bytes.len() < 16 {
        return Some("sfnt: invalid bounds".into());
    }
    let magic = u32::from_be_bytes(bytes[..4].try_into().unwrap());
    if !matches!(
        magic,
        0x00010000 | 0x4f54544f | 0x74727565 | 0x74746366 | 0x00000100
    ) {
        return Some("sfnt: invalid font collection".into());
    }
    d2_rs_text::measure::TrueTypeFont::parse(bytes)
        .err()
        .map(|e| e.to_string())
}

// encoding/json.foldName uses Unicode simple-fold equivalents of ASCII keys.
// Long s and Kelvin sign are the only non-ASCII members of those orbits.
pub(super) fn fold_field_name(key: &str) -> String {
    key.chars()
        .map(|c| match c {
            'ſ' => 's',
            'K' => 'k',
            _ => c.to_ascii_lowercase(),
        })
        .collect()
}

#[derive(Default)]
struct Request {
    files: Option<BTreeMap<String, Option<String>>>,
    path: Option<String>,
    options: Option<Options>,
}
impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Request;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("CompileRequest object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Request, A::Error> {
                let mut out = Request::default();
                while let Some(key) = map.next_key::<String>()? {
                    match fold_field_name(&key).as_str() {
                        "fs" => {
                            let files =
                                map.next_value::<Option<BTreeMap<String, Option<String>>>>()?;
                            if let Some(files) = files {
                                out.files.get_or_insert_default().extend(files);
                            } else {
                                out.files = None;
                            }
                        }
                        "inputpath" => out.path = map.next_value()?,
                        "options" => {
                            if let Some(options) = map.next_value::<Option<Options>>()? {
                                out.options.get_or_insert_default().0.extend(options.0);
                            } else {
                                out.options = None;
                            }
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }
                Ok(out)
            }
        }
        d.deserialize_map(Fields)
    }
}

#[derive(Default)]
struct Options<const COMPILE: bool = true>(Map<String, Value>);
impl<'de, const COMPILE: bool> Deserialize<'de> for Options<COMPILE> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields<const COMPILE: bool>;
        impl<'de, const COMPILE: bool> Visitor<'de> for Fields<COMPILE> {
            type Value = Options<COMPILE>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("CompileOptions object")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Options<COMPILE>, A::Error> {
                let mut out = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    let (canonical, value) = match fold_field_name(&key).as_str() {
                        "layout" if COMPILE => (
                            "layout",
                            serde_json::to_value(map.next_value::<Option<String>>()?).unwrap(),
                        ),
                        "target" => (
                            "target",
                            serde_json::to_value(map.next_value::<Option<String>>()?).unwrap(),
                        ),
                        "salt" => (
                            "salt",
                            serde_json::to_value(map.next_value::<Option<String>>()?).unwrap(),
                        ),
                        "asciimode" => (
                            "asciiMode",
                            serde_json::to_value(map.next_value::<Option<String>>()?).unwrap(),
                        ),
                        "pad" => (
                            "pad",
                            serde_json::to_value(map.next_value::<Option<i64>>()?).unwrap(),
                        ),
                        "themeid" => (
                            "themeID",
                            serde_json::to_value(map.next_value::<Option<i64>>()?).unwrap(),
                        ),
                        "darkthemeid" => (
                            "darkThemeID",
                            serde_json::to_value(map.next_value::<Option<i64>>()?).unwrap(),
                        ),
                        "animateinterval" => (
                            "animateInterval",
                            serde_json::to_value(map.next_value::<Option<i64>>()?).unwrap(),
                        ),
                        "scale" => (
                            "scale",
                            serde_json::to_value(map.next_value::<Option<f64>>()?).unwrap(),
                        ),
                        "sketch" => (
                            "sketch",
                            serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                        ),
                        "center" => (
                            "center",
                            serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                        ),
                        "animateduration" if COMPILE => (
                            "animateDuration",
                            serde_json::to_value(map.next_value::<Option<i64>>()?).unwrap(),
                        ),
                        "forceappendix" => (
                            "forceAppendix",
                            serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                        ),
                        "noxmltag" => (
                            "noXMLTag",
                            serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                        ),
                        "ascii" => (
                            "ascii",
                            serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                        ),
                        "themeoverrides" => (
                            "themeOverrides",
                            serde_json::to_value(
                                map.next_value::<Option<Overrides>>()?.map(|v| v.0),
                            )
                            .unwrap(),
                        ),
                        "darkthemeoverrides" => (
                            "darkThemeOverrides",
                            serde_json::to_value(
                                map.next_value::<Option<Overrides>>()?.map(|v| v.0),
                            )
                            .unwrap(),
                        ),
                        name @ ("fontregular" | "fontitalic" | "fontbold" | "fontsemibold")
                            if COMPILE =>
                        {
                            let name = match name {
                                "fontregular" => "fontRegular",
                                "fontitalic" => "fontItalic",
                                "fontbold" => "fontBold",
                                _ => "fontSemibold",
                            };
                            let value = decode_bytes(map.next_value()?)
                                .map_err(serde::de::Error::custom)?;
                            (
                                name,
                                value.map_or(Value::Null, |bytes| {
                                    Value::String(STANDARD.encode(bytes))
                                }),
                            )
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                            continue;
                        }
                    };
                    out.insert(canonical.to_owned(), value);
                }
                Ok(Options(out))
            }
        }
        d.deserialize_map(Fields::<COMPILE>)
    }
}

struct Overrides(Map<String, Value>);
impl<'de> Deserialize<'de> for Overrides {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Fields;
        impl<'de> Visitor<'de> for Fields {
            type Value = Overrides;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("ThemeOverrides object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Overrides, A::Error> {
                let mut out = Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    let key = fold_field_name(&key);
                    if matches!(
                        key.as_str(),
                        "n1" | "n2"
                            | "n3"
                            | "n4"
                            | "n5"
                            | "n6"
                            | "n7"
                            | "b1"
                            | "b2"
                            | "b3"
                            | "b4"
                            | "b5"
                            | "b6"
                            | "aa2"
                            | "aa4"
                            | "aa5"
                            | "ab4"
                            | "ab5"
                    ) {
                        out.insert(
                            key,
                            serde_json::to_value(map.next_value::<Option<String>>()?).unwrap(),
                        );
                    } else {
                        map.next_value::<IgnoredAny>()?;
                    }
                }
                out.retain(|_, value| !value.is_null());
                Ok(Overrides(out))
            }
        }
        d.deserialize_map(Fields)
    }
}

fn decode_bytes(value: Value) -> Result<Option<Vec<u8>>, String> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) => {
            // encoding/base64.StdEncoding accepts CR/LF and nonzero pad bits.
            let decoder = GeneralPurpose::new(
                &base64::alphabet::STANDARD,
                GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
            );
            decoder
                .decode(text.replace(['\r', '\n'], ""))
                .map(Some)
                .map_err(|e| e.to_string())
        }
        Value::Array(values) => values
            .into_iter()
            .map(|v| {
                if v.is_null() {
                    return Ok(0);
                }
                v.as_u64()
                    .and_then(|n| u8::try_from(n).ok())
                    .ok_or_else(|| "expected byte".to_owned())
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Some),
        _ => Err("expected base64 string or byte array".into()),
    }
}

fn decode_request(json: &str) -> Result<Request, String> {
    let input = d2_rs_lib::prepare_go_json_input(json.as_bytes())
        .map_err(|_| "invalid JSON input".to_owned())?;
    serde_json::from_slice::<Option<Request>>(&input)
        .map_err(|_| "invalid JSON input".to_owned())
        .map(Option::unwrap_or_default)
}

/// GetELKGraph decodes the full CompileRequest schema, but does not apply its
/// options or register fonts. Keep that distinction from the Compile entrypoint.
pub(super) fn elk_input(json: &str) -> Result<(BTreeMap<String, String>, String), String> {
    let request = decode_request(json)?;
    let files = request
        .files
        .ok_or_else(|| "missing 'fs' field in input JSON".to_owned())?;
    let path = request.path.unwrap_or_else(|| "index".to_owned());
    if !files.contains_key(&path) {
        return Err(format!("missing '{path}' file in input fs"));
    }
    Ok((
        files
            .into_iter()
            .map(|(key, value)| (key, value.unwrap_or_default()))
            .collect(),
        path,
    ))
}

pub(super) fn prepare(json: &str) -> Result<String, String> {
    prepare_compile(json, false)
}

pub(super) fn prepare_compile(json: &str, svg: bool) -> Result<String, String> {
    let request = decode_request(json)?;
    let mut options = request.options.unwrap_or_default().0;
    options.retain(|_, value| !value.is_null());
    validate_interval(options.get("animateInterval"))?;
    if options
        .get("animateDuration")
        .and_then(Value::as_i64)
        .is_some_and(|duration| !(0..=600_000).contains(&duration))
    {
        return Err("animateDuration must be between 0 and 600000 milliseconds".into());
    }
    if svg && options.get("ascii") == Some(&Value::Bool(true)) {
        return Err("renderSVG does not support ASCII output".into());
    }
    let files = request
        .files
        .ok_or_else(|| "missing 'fs' field in input JSON".to_owned())?;
    let path = request.path.unwrap_or_else(|| "index".to_owned());
    if !files.contains_key(&path) {
        return Err(format!("missing '{path}' file in input fs"));
    }
    compile_fonts(&options)?;
    if options.get("ascii") == Some(&Value::Bool(true))
        && options.get("layout").is_none_or(|v| v == "dagre")
    {
        options.insert("layout".into(), Value::String("elk".into()));
    }
    let files: BTreeMap<_, _> = files
        .into_iter()
        .map(|(key, value)| (key, value.unwrap_or_default()))
        .collect();
    // Compile only consumes these options. Target and render-only options
    // are returned for Render; passing them to the native source helper here
    // would select boards or reject render-only values during Compile.
    let mut source_options = serde_json::json!({"path":path,"files":files,"utf16_positions":true});
    for (public, native) in [
        ("layout", "engine"),
        ("themeID", "theme_id"),
        ("darkThemeID", "dark_theme_id"),
        ("sketch", "sketch"),
        ("animateDuration", "animate_duration"),
        ("fontRegular", "font_regular"),
        ("fontItalic", "font_italic"),
        ("fontBold", "font_bold"),
        ("fontSemibold", "font_semibold"),
    ] {
        if let Some(value) = options.get(public) {
            source_options[native] = value.clone();
        }
    }
    source_options["public_render_options"] = Value::Object(
        super::public_render_options::FIELDS
            .into_iter()
            .filter_map(|key| {
                options
                    .get(key)
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect(),
    );
    serde_json::to_string(&serde_json::json!({"fs":files,"inputPath":path,"options":options,"sourceOptions":source_options}))
        .map_err(|e| e.to_string())
}

pub(super) fn validate_interval(value: Option<&Value>) -> Result<(), String> {
    if value.and_then(Value::as_i64).is_some_and(|ms| ms < 0) {
        return Err("animateInterval must be non-negative and fit in the supported range".into());
    }
    Ok(())
}

fn compile_fonts(options: &Map<String, Value>) -> Result<(), String> {
    let fonts = CustomFonts {
        regular: FONT_FIELDS
            .into_iter()
            .filter_map(|(key, style)| {
                options.get(key).and_then(Value::as_str).map(|data| {
                    (
                        style,
                        STANDARD.decode(data).expect("normalized font base64"),
                    )
                })
            })
            .collect(),
        ..Default::default()
    };
    if fonts.regular.is_empty() {
        return Ok(());
    }
    register_fonts_and_initialize_ruler(&fonts)
}

pub(super) fn render_fonts(fonts: Option<CustomFonts>) -> Result<CustomFonts, String> {
    let Some(fonts) = fonts else {
        return Ok(CustomFonts::default());
    };
    register_fonts_and_initialize_ruler(&fonts)?;
    Ok(fonts)
}

pub(super) struct SavedFonts<'a>(pub &'a mut CustomFonts);

impl<'de> Visitor<'de> for SavedFonts<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("customFonts object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while let Some(key) = map.next_key::<String>()? {
            let key = fold_field_name(&key);
            let Some((_, style)) = FONT_FIELDS.iter().find(|(_, style)| style.as_str() == key)
            else {
                map.next_value::<IgnoredAny>()?;
                continue;
            };
            let bytes = decode_bytes(map.next_value()?).map_err(serde::de::Error::custom)?;
            if let Some(bytes) = bytes {
                self.0.regular.insert(*style, bytes);
            } else {
                self.0.regular.remove(style);
            }
        }
        Ok(())
    }
}

/// Check the SFNT directory and checksums before registering or measuring a
/// face, matching lib/font/font.go's v0.10.0 Sfnt2Woff admission.
fn validate_font_woff(bytes: &[u8]) -> Result<(), String> {
    const HEADER: usize = 12;
    const TABLE: usize = 16;
    let bad_directory = "custom fonts could not be initialized: failed to encode ttf to woff: incomplete SFNT table directory";
    if bytes.len() < HEADER {
        return Err(bad_directory.into());
    }
    let table_count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
    let directory = bytes
        .get(HEADER..HEADER + table_count * TABLE)
        .ok_or(bad_directory)?;
    let mut entries = Vec::with_capacity(table_count);
    for entry in directory.chunks_exact(TABLE) {
        let tag = &entry[..4];
        let checksum = u32::from_be_bytes(entry[4..8].try_into().unwrap());
        let offset = u64::from(u32::from_be_bytes(entry[8..12].try_into().unwrap()));
        let length = u64::from(u32::from_be_bytes(entry[12..16].try_into().unwrap()));
        let end = offset + ((length + 3) & !3);
        if end > bytes.len() as u64 || (tag == b"head" && length < 12) {
            return Err(format!(
                "custom fonts could not be initialized: failed to encode ttf to woff: invalid SFNT table {}",
                quote_go_bytes(tag)
            ));
        }
        entries.push((tag, checksum, &bytes[offset as usize..end as usize]));
    }
    entries.sort_unstable_by_key(|entry| entry.0);
    for (tag, expected, data) in entries {
        if tag == b"head" {
            continue;
        }
        let actual = data.chunks_exact(4).fold(0u32, |sum, chunk| {
            sum.wrapping_add(u32::from_be_bytes(chunk.try_into().unwrap()))
        });
        if actual != expected {
            return Err(format!(
                "custom fonts could not be initialized: failed to encode ttf to woff: checksum error in table: {}",
                String::from_utf8_lossy(tag)
            ));
        }
    }
    Ok(())
}

/// Decode only RenderOptions. Compile-only fields are unknown to Go Render
/// and must be ignored even when they contain otherwise invalid font data.
pub(super) fn render_options(json: &str) -> Result<Map<String, Value>, String> {
    let json = if json.trim().is_empty() { "{}" } else { json };
    let json = d2_rs_lib::prepare_go_json_input(json.as_bytes())
        .map_err(|_| "invalid JSON input".to_owned())?;
    let decoded: Option<Options<false>> =
        serde_json::from_slice(&json).map_err(|_| "invalid JSON input".to_owned())?;
    let mut options = decoded.unwrap_or_default().0;
    options.retain(|_, value| !value.is_null());
    Ok(options)
}
