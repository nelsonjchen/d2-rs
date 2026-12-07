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
    de::{DeserializeSeed, IgnoredAny, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value, value::RawValue};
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

pub(super) fn register_fonts_and_initialize_ruler(fonts: &CustomFonts) -> Result<(), String> {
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
    options: Options,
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
                            out.options = map.next_value_seed(out.options)?;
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
struct Options<const COMPILE: bool = true> {
    values: Map<String, Value>,
    fonts: DecodedFonts,
}
impl<'de, const COMPILE: bool> Deserialize<'de> for Options<COMPILE> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        DeserializeSeed::deserialize(Self::default(), d)
    }
}

impl<'de, const COMPILE: bool> DeserializeSeed<'de> for Options<COMPILE> {
    type Value = Self;

    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<Self, D::Error> {
        d.deserialize_option(self)
    }
}

impl<'de, const COMPILE: bool> Visitor<'de> for Options<COMPILE> {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("D2 options object")
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Self, E> {
        Ok(Self::default())
    }

    fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self, D::Error> {
        // Go unmarshals a repeated non-null pointer field into its existing
        // value. Pass that value to the visitor to preserve wire order.
        d.deserialize_map(self)
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut map: A) -> Result<Self, A::Error> {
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
                "pad" => ("pad", decode_i64(&mut map)?),
                "themeid" => ("themeID", decode_i64(&mut map)?),
                "darkthemeid" => ("darkThemeID", decode_i64(&mut map)?),
                "animateinterval" => ("animateInterval", decode_i64(&mut map)?),
                "animateprogress" => (
                    "animateProgress",
                    serde_json::to_value(map.next_value::<Option<bool>>()?).unwrap(),
                ),
                "animateprogresscolor" => {
                    // CompileOptions.AnimateProgressColor is a string, not a
                    // pointer. encoding/json rejects null and non-strings.
                    let raw = map.next_value::<&RawValue>()?;
                    let text = raw.get();
                    if !text.starts_with('"') {
                        return Err(serde::de::Error::custom(
                            "animateProgressColor must be a string",
                        ));
                    }
                    let value: String =
                        serde_json::from_str(text).map_err(serde::de::Error::custom)?;
                    ("animateProgressColor", Value::String(value))
                }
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
                "animateduration" if COMPILE => ("animateDuration", decode_i64(&mut map)?),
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
                name @ ("themeoverrides" | "darkthemeoverrides") => {
                    let canonical = if name == "themeoverrides" {
                        "themeOverrides"
                    } else {
                        "darkThemeOverrides"
                    };
                    let entry = self.values.entry(canonical).or_insert(Value::Null);
                    if let Some(Overrides(fields)) = map.next_value()? {
                        if !entry.is_object() {
                            *entry = Value::Object(Map::new());
                        }
                        let overrides = entry.as_object_mut().unwrap();
                        for (key, value) in fields {
                            if value.is_null() {
                                overrides.remove(&key);
                            } else {
                                overrides.insert(key, value);
                            }
                        }
                    } else {
                        *entry = Value::Null;
                    }
                    continue;
                }
                name @ ("fontregular" | "fontitalic" | "fontbold" | "fontsemibold") if COMPILE => {
                    let style = match name {
                        "fontregular" => FontStyle::Regular,
                        "fontitalic" => FontStyle::Italic,
                        "fontbold" => FontStyle::Bold,
                        _ => FontStyle::Semibold,
                    };
                    self.fonts.decode(style, &mut map)?;
                    continue;
                }
                _ => {
                    map.next_value::<IgnoredAny>()?;
                    continue;
                }
            };
            self.values.insert(canonical.to_owned(), value);
        }
        Ok(self)
    }
}

fn decode_i64<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Value, A::Error> {
    // Go parses the JSON token as a signed decimal integer, accepting -0
    // while rejecting decimal points and exponents.
    let raw = map.next_value::<Option<&RawValue>>()?;
    let number = raw
        .map(|value| value.get().parse::<i64>())
        .transpose()
        .map_err(serde::de::Error::custom)?;
    Ok(number.map_or(Value::Null, Value::from))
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
                Ok(Overrides(out))
            }
        }
        d.deserialize_map(Fields)
    }
}

#[derive(Default)]
pub(super) struct DecodedFonts(BTreeMap<FontStyle, FontBytes>);

impl DecodedFonts {
    fn decode<'de, A: MapAccess<'de>>(
        &mut self,
        style: FontStyle,
        map: &mut A,
    ) -> Result<(), A::Error> {
        let Some(raw) = map.next_value::<Option<&RawValue>>()? else {
            self.0.remove(&style);
            return Ok(());
        };
        serde_json::Deserializer::from_str(raw.get())
            .deserialize_any(self.0.entry(style).or_default())
            .map_err(serde::de::Error::custom)
    }

    fn into_custom_fonts(self) -> CustomFonts {
        CustomFonts {
            regular: self
                .0
                .into_iter()
                .map(|(style, mut face)| {
                    face.bytes.truncate(face.len);
                    (style, face.bytes)
                })
                .collect(),
            ..Default::default()
        }
    }
}

#[derive(Default)]
struct FontBytes {
    bytes: Vec<u8>,
    len: usize,
}

impl<'de> Visitor<'de> for &mut FontBytes {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("base64 string or byte array")
    }

    fn visit_str<E: serde::de::Error>(self, text: &str) -> Result<(), E> {
        // encoding/base64.StdEncoding accepts CR/LF and nonzero pad bits.
        let decoder = GeneralPurpose::new(
            &base64::alphabet::STANDARD,
            GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
        );
        self.bytes = decoder
            .decode(text.replace(['\r', '\n'], ""))
            .map_err(E::custom)?;
        self.len = self.bytes.len();
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        // encoding/json reuses the old slice, leaving a byte untouched for
        // null. Shorter arrays retain backing bytes, while [] resets the slice.
        let mut len = 0;
        while let Some(byte) = seq.next_element::<Option<u8>>()? {
            if let Some(old) = self.bytes.get_mut(len) {
                if let Some(byte) = byte {
                    *old = byte;
                }
            } else {
                self.bytes.push(byte.unwrap_or_default());
            }
            len += 1;
        }
        if len == 0 {
            self.bytes = Vec::new();
        }
        self.len = len;
        Ok(())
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
    let PreparedRequest {
        files,
        path,
        options,
        ..
    } = prepare_request(json, svg)?;
    let mut source_options = Map::new();
    source_options.insert("path".into(), Value::String(path.clone()));
    source_options.insert("files".into(), serde_json::to_value(&files).unwrap());
    source_options.extend(compile_source_options(&options));
    serde_json::to_string(&serde_json::json!({"fs":files,"inputPath":path,"options":options,"sourceOptions":source_options}))
        .map_err(|e| e.to_string())
}

pub(super) struct PreparedRequest {
    pub(super) files: BTreeMap<String, String>,
    pub(super) path: String,
    pub(super) options: Map<String, Value>,
    fonts: CustomFonts,
}

impl PreparedRequest {
    pub(super) fn into_source_options(
        self,
    ) -> (super::SourceLayoutOptions, Map<String, Value>, CustomFonts) {
        // Request decoding already checked these types. Like d2wasm.Compile,
        // pass the decoded values to compilation without decoding them again.
        let text = |key| {
            self.options
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
        };
        let integer = |key| self.options.get(key).and_then(Value::as_i64);
        let mut source = super::SourceLayoutOptions {
            utf16_positions: true,
            engine: text("layout"),
            theme_id: integer("themeID"),
            dark_theme_id: integer("darkThemeID"),
            sketch: self.options.get("sketch").and_then(Value::as_bool),
            animate_duration: integer("animateDuration"),
            font_regular: text("fontRegular"),
            font_italic: text("fontItalic"),
            font_bold: text("fontBold"),
            font_semibold: text("fontSemibold"),
            public_render_options: Some(render_option_fields(&self.options)),
            ..Default::default()
        };
        #[cfg(debug_assertions)]
        assert_eq!(
            source,
            serde_json::from_value(Value::Object(compile_source_options(&self.options)))
                .expect("decoded public compile options")
        );
        source.path = Some(self.path);
        source.files = self.files.into_iter().collect();
        (source, self.options, self.fonts)
    }
}

pub(super) fn prepare_request(json: &str, svg: bool) -> Result<PreparedRequest, String> {
    let request = decode_request(json)?;
    let Options {
        values: mut options,
        fonts,
    } = request.options;
    options.retain(|_, value| !value.is_null());
    if let Some(color) = options.get("animateProgressColor").and_then(Value::as_str) {
        d2_rs_language::compiler::validate_animate_progress_color(color)
            .map_err(|error| format!("animateProgressColor: {error}"))?;
    }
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
    let fonts = fonts.into_custom_fonts();
    if !fonts.regular.is_empty() {
        register_fonts_and_initialize_ruler(&fonts)?;
        for (key, style) in FONT_FIELDS {
            if let Some(bytes) = fonts.regular.get(&style) {
                options.insert(key.to_owned(), Value::String(STANDARD.encode(bytes)));
            }
        }
    }
    if options.get("ascii") == Some(&Value::Bool(true))
        && options.get("layout").is_none_or(|v| v == "dagre")
    {
        options.insert("layout".into(), Value::String("elk".into()));
    }
    let files = files
        .into_iter()
        .map(|(key, value)| (key, value.unwrap_or_default()))
        .collect();
    Ok(PreparedRequest {
        files,
        path,
        options,
        fonts,
    })
}

fn compile_source_options(options: &Map<String, Value>) -> Map<String, Value> {
    // Compile only consumes these options. Target and render-only options
    // are returned for Render; passing them to the native source helper here
    // would select boards or reject render-only values during Compile.
    let mut source_options = Map::new();
    source_options.insert("utf16_positions".into(), Value::Bool(true));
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
            source_options.insert(native.to_owned(), value.clone());
        }
    }
    source_options.insert(
        "public_render_options".into(),
        Value::Object(render_option_fields(options)),
    );
    source_options
}

fn render_option_fields(options: &Map<String, Value>) -> Map<String, Value> {
    super::public_render_options::FIELDS
        .into_iter()
        .filter_map(|key| {
            options
                .get(key)
                .map(|value| (key.to_owned(), value.clone()))
        })
        .collect()
}

pub(super) fn validate_interval(value: Option<&Value>) -> Result<(), String> {
    // d2js/d2wasm/functions.go validateAnimateInterval. Go's js/wasm port
    // has a 64-bit int, so an int64 interval never exceeds math.MaxInt and
    // only a negative one is rejected.
    if value.and_then(Value::as_i64).is_some_and(|ms| ms < 0) {
        return Err("animateInterval must be non-negative and fit in the supported range".into());
    }
    Ok(())
}

pub(super) fn render_fonts(fonts: Option<DecodedFonts>) -> Result<CustomFonts, String> {
    let Some(fonts) = fonts else {
        return Ok(CustomFonts::default());
    };
    let fonts = fonts.into_custom_fonts();
    register_fonts_and_initialize_ruler(&fonts)?;
    Ok(fonts)
}

/// The source projection emits one object containing canonical base64 faces.
#[cold]
pub(super) fn render_source_font_snapshot(snapshot: Option<&Value>) -> Result<CustomFonts, String> {
    let Some(snapshot) = snapshot else {
        return render_fonts(None);
    };
    let mut fonts = DecodedFonts::default();
    for (_, style) in FONT_FIELDS {
        if let Some(face) = snapshot.get(style.as_str()).and_then(Value::as_str) {
            Visitor::visit_str::<serde_json::Error>(fonts.0.entry(style).or_default(), face)
                .map_err(|_| "invalid JSON input".to_owned())?;
        }
    }
    render_fonts(Some(fonts))
}

pub(super) struct SavedFonts<'a>(pub &'a mut DecodedFonts);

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
            self.0.decode(*style, &mut map)?;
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
    let mut options = serde_json::from_slice::<Options<false>>(&json)
        .map_err(|_| "invalid JSON input".to_owned())?
        .values;
    options.retain(|_, value| !value.is_null());
    Ok(options)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn compile_request_merges_repeated_options_in_wire_order() {
        let request = r##"{
            "themeOverrides": {},
            "options": {
                "pad": -0,
                "themeOverrides": {"n1": "#112233"},
                "darkThemeOverrides": {"n1": "#112233", "b1": "#445566"}
            },
            "OPTIONS": {
                "THEMEOVERRIDES": {"b1": "#445566"},
                "darkThemeOverrides": {"n1": null}
            }
        }"##;
        assert_eq!(
            decode_request(request).unwrap().options.values,
            json!({
                "pad": 0,
                "themeOverrides": {"n1": "#112233", "b1": "#445566"},
                "darkThemeOverrides": {"b1": "#445566"}
            })
            .as_object()
            .unwrap()
            .clone()
        );

        let request = r#"{
            "options": {"pad": 12, "themeOverrides": {"n1": "red"}},
            "OPTIONS": null,
            "Options": {"themeOverrides": {"b1": "blue"}},
            "options": {"themeOverrides": null, "THEMEOVERRIDES": {}}
        }"#;
        assert_eq!(
            decode_request(request).unwrap().options.values,
            Map::from_iter([("themeOverrides".into(), json!({}))])
        );
    }

    #[test]
    fn repeated_font_arrays_keep_backing_bytes_at_null_elements() {
        let request = r#"{
            "options": {"fontRegular": "AQIDBA==", "fontBold": [9], "fontItalic": [8]},
            "OPTIONS": {"FONTREGULAR": [null,7], "fontBold": [], "fontItalic": null},
            "options": {"fontRegular": [null,null,null,null,null], "fontBold": [null]}
        }"#;
        let fonts = decode_request(request)
            .unwrap()
            .options
            .fonts
            .into_custom_fonts();
        assert_eq!(fonts.regular[&FontStyle::Regular], [1, 7, 3, 4, 0]);
        assert_eq!(fonts.regular[&FontStyle::Bold], [0]);
        assert!(!fonts.regular.contains_key(&FontStyle::Italic));

        for malformed in ["-0", "1.0", "256", "\"1\""] {
            let request = format!(
                r#"{{"options":{{"fontRegular":[{malformed}],"FONTREGULAR":"AQIDBA=="}}}}"#
            );
            assert!(decode_request(&request).is_err());
        }
    }

    #[test]
    fn render_options_merge_theme_fields_and_validate_each_value() {
        assert_eq!(
            render_options(
                r#"{
                "pad": -0,
                "themeOverrides": {"n1": "red", "b1": "blue"},
                "THEMEOVERRIDES": {"n1": null},
                "ThemeOverrides": {}
            }"#
            )
            .unwrap(),
            Map::from_iter([
                ("pad".into(), json!(0)),
                ("themeOverrides".into(), json!({"b1": "blue"}))
            ])
        );
        for malformed in [
            r#"{"pad":-0.0}"#,
            r#"{"pad":-0e0}"#,
            r#"{"pad":9223372036854775808}"#,
            r#"{"themeOverrides":{"n1":10},"THEMEOVERRIDES":{"n1":"red"}}"#,
        ] {
            assert_eq!(render_options(malformed).unwrap_err(), "invalid JSON input");
        }
    }
    #[test]
    fn animate_interval_rejects_only_negative_values() {
        // Go's js/wasm int is 64-bit: math.MaxInt is the int64 maximum in
        // validateAnimateInterval (d2js/d2wasm/functions.go), and the pinned
        // d2js accepts 2147483648 and 2^53.
        assert!(super::validate_interval(None).is_ok());
        assert!(super::validate_interval(Some(&json!(0))).is_ok());
        assert!(super::validate_interval(Some(&json!(i32::MAX as i64))).is_ok());
        assert!(super::validate_interval(Some(&json!(i32::MAX as i64 + 1))).is_ok());
        assert!(super::validate_interval(Some(&json!(1_i64 << 53))).is_ok());
        assert!(super::validate_interval(Some(&json!(i64::MAX))).is_ok());
        assert_eq!(
            super::validate_interval(Some(&json!(-1))).unwrap_err(),
            "animateInterval must be non-negative and fit in the supported range"
        );
    }

    #[test]
    fn animate_progress_color_is_validated_before_compile() {
        let request = |color: &str| {
            format!(r#"{{"fs":{{"index":"x"}},"options":{{"animateProgressColor":{color}}}}}"#)
        };
        let error = |color: &str| match prepare_request(&request(color), false) {
            Err(error) => error,
            Ok(_) => panic!("{color} should be rejected"),
        };
        assert_eq!(error("null"), "invalid JSON input");
        assert_eq!(
            error("\"transparent\""),
            "animateProgressColor: expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"transparent\""
        );
        assert_eq!(
            error("\"currentcolor\""),
            "animateProgressColor: expected an opaque named color or a hex color (#RGB or #RRGGBB), got \"currentcolor\""
        );
        assert_eq!(
            match prepare_request(
                r#"{"fs":{"index":"x"},"options":{"animateProgressColor":"transparent","animateInterval":-1}}"#,
                false,
            ) {
                Err(error) => error,
                Ok(_) => panic!("color should be rejected before the interval"),
            },
            error("\"transparent\"")
        );
        let accepted = prepare_request(&request("\"#abc\""), false).unwrap();
        assert_eq!(
            accepted
                .options
                .get("animateProgressColor")
                .and_then(Value::as_str),
            Some("#abc")
        );
        let accepted = prepare_request(&request("\"Red\""), false).unwrap();
        assert_eq!(
            accepted
                .options
                .get("animateProgressColor")
                .and_then(Value::as_str),
            Some("Red")
        );
        let accepted = prepare_request(&request("\"\""), false).unwrap();
        assert_eq!(
            accepted
                .options
                .get("animateProgressColor")
                .and_then(Value::as_str),
            Some("")
        );
        let accepted = prepare_request(
            r#"{"fs":{"index":"x"},"options":{"animateProgress":false}}"#,
            false,
        )
        .unwrap();
        assert_eq!(
            accepted.options.get("animateProgress"),
            Some(&Value::Bool(false))
        );
    }
}
