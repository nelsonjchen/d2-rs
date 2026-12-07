// SPDX-License-Identifier: MPL-2.0
//! Native rendering of public D2 v0.9.0 target diagrams. Target coordinates,
//! routes and exported styles are authoritative; this path performs no layout.
//! SDK integration remains incomplete; this API is under qualification.
//! Source: d2target/d2target.go and d2renderers/d2svg/d2svg.go at the pinned revision.
use super::*;
use d2_rs_core::SourceSqlText;
use serde::Deserialize;
mod annotation_canvas;
#[path = "d2svg/mod.rs"]
pub(crate) mod d2svg;
mod decode;
pub(super) mod from_graph;
#[doc(hidden)]
pub mod motion_lint;
pub mod playback;
#[doc(hidden)]
pub mod transitions;
use decode::{GoSlice, UrlUser};
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(transparent)]
struct GoFloat(f64);
impl Serialize for GoFloat {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if !self.0.is_finite() {
            return Err(serde::ser::Error::custom(
                "unsupported nonfinite target float",
            ));
        }
        let text = d2_rs_core::go_json_float(self.0);
        serde_json::value::RawValue::from_string(text)
            .map_err(serde::ser::Error::custom)?
            .serialize(serializer)
    }
}

fn go_float_is_zero(v: &GoFloat) -> bool {
    v.0 == 0.0
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn empty_string(v: &Option<String>) -> bool {
    v.as_deref().is_none_or(str::is_empty)
}
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct HashUrl {
    #[serde(rename = "Scheme")]
    scheme: String,
    #[serde(rename = "Opaque")]
    opaque: String,
    #[serde(rename = "User")]
    user: Option<UrlUser>,
    #[serde(rename = "Host")]
    host: String,
    #[serde(rename = "Path")]
    path: String,
    #[serde(rename = "RawPath")]
    raw_path: String,
    #[serde(rename = "OmitHost")]
    omit_host: bool,
    #[serde(rename = "ForceQuery")]
    force_query: bool,
    #[serde(rename = "RawQuery")]
    raw_query: String,
    #[serde(rename = "Fragment")]
    fragment: String,
    #[serde(rename = "RawFragment")]
    raw_fragment: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct HashIntPoint {
    x: i64,
    y: i64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct HashPoint {
    x: GoFloat,
    y: GoFloat,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
struct TargetMotionBox {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq)]
struct TargetSqlRowReveal {
    #[serde(rename = "fullHeight")]
    full_height: i64,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
struct TargetMotionLabel {
    x: i64,
    y: i64,
    opacity: GoFloat,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct TargetShape {
    id: String,
    #[serde(rename = "type")]
    shape_type: String,
    #[serde(rename = "sequenceRole", skip_serializing_if = "String::is_empty")]
    sequence_role: String,
    #[serde(skip_serializing_if = "GoSlice::is_empty")]
    classes: GoSlice<String>,
    #[serde(rename = "motionOffset", skip_serializing_if = "Option::is_none")]
    motion_offset: Option<HashPoint>,
    #[serde(rename = "motionScale", skip_serializing_if = "go_float_is_zero")]
    motion_scale: GoFloat,
    #[serde(rename = "motionClip", skip_serializing_if = "Option::is_none")]
    motion_clip: Option<Box<TargetMotionBox>>,
    #[serde(rename = "motionLabelTopLeft", skip_serializing_if = "Option::is_none")]
    motion_label_top_left: Option<HashIntPoint>,
    #[serde(rename = "motionLabelBox", skip_serializing_if = "Option::is_none")]
    motion_label_box: Option<TargetMotionBox>,
    #[serde(rename = "rowReveal", skip_serializing_if = "Option::is_none")]
    row_reveal: Option<TargetSqlRowReveal>,
    #[serde(rename = "outlineProgress", skip_serializing_if = "Option::is_none")]
    outline_progress: Option<GoFloat>,
    pos: HashIntPoint,
    width: i64,
    height: i64,
    opacity: GoFloat,
    #[serde(rename = "strokeDash")]
    stroke_dash: GoFloat,
    #[serde(rename = "strokeWidth")]
    stroke_width: i64,
    #[serde(rename = "strokeWidthOffset", skip_serializing_if = "go_float_is_zero")]
    stroke_width_offset: GoFloat,
    #[serde(rename = "borderRadius")]
    border_radius: i64,
    fill: String,
    #[serde(rename = "fillPattern", skip_serializing_if = "empty_string")]
    fill_pattern: Option<String>,
    #[serde(
        rename = "sketchFillTransition",
        skip_serializing_if = "Option::is_none"
    )]
    sketch_fill_transition: Option<Box<TargetSketchFillTransition>>,
    stroke: String,
    animated: bool,
    shadow: bool,
    #[serde(rename = "3d")]
    three_dee: bool,
    multiple: bool,
    #[serde(rename = "double-border")]
    double_border: bool,
    tooltip: String,
    link: String,
    #[serde(rename = "prettyLink", skip_serializing_if = "empty_string")]
    pretty_link: Option<String>,
    icon: Option<HashUrl>,
    #[serde(rename = "iconBorderRadius", skip_serializing_if = "i64_is_zero")]
    icon_border_radius: i64,
    #[serde(rename = "iconPosition")]
    icon_position: String,
    #[serde(rename = "imageFit", skip_serializing_if = "Option::is_none")]
    image_fit: Option<String>,
    #[serde(rename = "imagePosition", skip_serializing_if = "Option::is_none")]
    image_position: Option<String>,
    blend: bool,
    fields: Option<GoSlice<TargetClassField>>,
    methods: Option<GoSlice<TargetClassMethod>>,
    columns: Option<GoSlice<TargetSqlColumn>>,
    #[serde(rename = "primaryKey", skip_serializing_if = "GoSlice::is_empty")]
    primary_key: GoSlice<i64>,
    #[serde(rename = "primaryKeyLabelWidth", skip_serializing_if = "is_zero_int")]
    primary_key_label_width: i64,
    #[serde(rename = "contentAspectRatio", skip_serializing_if = "Option::is_none")]
    content_aspect_ratio: Option<GoFloat>,
    label: String,
    #[serde(rename = "fontSize")]
    font_size: i64,
    #[serde(rename = "fontFamily")]
    font_family: String,
    language: String,
    color: String,
    #[serde(rename = "codeFontColor", skip_serializing_if = "is_false")]
    code_font_color: bool,
    italic: bool,
    bold: bool,
    underline: bool,
    #[serde(rename = "underlineProgress", skip_serializing_if = "Option::is_none")]
    underline_progress: Option<GoFloat>,
    #[serde(rename = "markdownStrike", skip_serializing_if = "Option::is_none")]
    markdown_strike: Option<Box<TargetMarkdownStrike>>,
    #[serde(rename = "labelWidth")]
    label_width: i64,
    #[serde(rename = "labelHeight")]
    label_height: i64,
    #[serde(rename = "labelFill", skip_serializing_if = "empty_string")]
    label_fill: Option<String>,
    #[serde(rename = "labelPosition", skip_serializing_if = "empty_string")]
    label_position: Option<String>,
    #[serde(rename = "tooltipPosition", skip_serializing_if = "empty_string")]
    tooltip_position: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotation: Option<TargetAnnotation>,
    #[serde(rename = "leavingAnnotation", skip_serializing_if = "Option::is_none")]
    leaving_annotation: Option<TargetAnnotation>,
    #[serde(rename = "zIndex")]
    z_index: i64,
    level: i64,
    #[serde(
        rename = "primaryAccentColor",
        skip_serializing_if = "String::is_empty"
    )]
    primary_accent_color: String,
    #[serde(
        rename = "secondaryAccentColor",
        skip_serializing_if = "String::is_empty"
    )]
    secondary_accent_color: String,
    #[serde(
        rename = "neutralAccentColor",
        skip_serializing_if = "String::is_empty"
    )]
    neutral_accent_color: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct TargetConnection {
    id: String,
    #[serde(rename = "sequenceNumber", skip_serializing_if = "is_zero_int")]
    sequence_number: i64,
    #[serde(rename = "sequenceNumberWidth", skip_serializing_if = "is_zero_int")]
    sequence_number_width: i64,
    #[serde(rename = "sequenceRole", skip_serializing_if = "String::is_empty")]
    sequence_role: String,
    #[serde(rename = "motionClip", skip_serializing_if = "Option::is_none")]
    motion_clip: Option<Box<TargetMotionBox>>,
    #[serde(rename = "motionLabel", skip_serializing_if = "Option::is_none")]
    motion_label: Option<TargetMotionLabel>,
    #[serde(rename = "motionTip", skip_serializing_if = "String::is_empty")]
    motion_tip: String,
    #[serde(rename = "motionDashOffset", skip_serializing_if = "go_float_is_zero")]
    motion_dash_offset: GoFloat,
    #[serde(skip_serializing_if = "GoSlice::is_empty")]
    classes: GoSlice<String>,
    src: String,
    #[serde(rename = "srcArrow")]
    src_arrow: String,
    #[serde(rename = "srcLabel", skip_serializing_if = "Option::is_none")]
    src_label: Option<TargetText>,
    dst: String,
    #[serde(rename = "dstArrow")]
    dst_arrow: String,
    #[serde(rename = "dstLabel", skip_serializing_if = "Option::is_none")]
    dst_label: Option<TargetText>,
    opacity: GoFloat,
    #[serde(rename = "strokeDash")]
    stroke_dash: GoFloat,
    #[serde(rename = "strokeWidth")]
    stroke_width: i64,
    #[serde(rename = "strokeWidthOffset", skip_serializing_if = "go_float_is_zero")]
    stroke_width_offset: GoFloat,
    stroke: String,
    #[serde(skip_serializing_if = "empty_string")]
    fill: Option<String>,
    #[serde(rename = "borderRadius", skip_serializing_if = "go_float_is_zero")]
    border_radius: GoFloat,
    label: String,
    #[serde(rename = "fontSize")]
    font_size: i64,
    #[serde(rename = "fontFamily")]
    font_family: String,
    language: String,
    color: String,
    #[serde(rename = "codeFontColor", skip_serializing_if = "is_false")]
    code_font_color: bool,
    italic: bool,
    bold: bool,
    underline: bool,
    #[serde(rename = "underlineProgress", skip_serializing_if = "Option::is_none")]
    underline_progress: Option<GoFloat>,
    #[serde(rename = "markdownStrike", skip_serializing_if = "Option::is_none")]
    markdown_strike: Option<Box<TargetMarkdownStrike>>,
    #[serde(rename = "labelWidth")]
    label_width: i64,
    #[serde(rename = "labelHeight")]
    label_height: i64,
    #[serde(rename = "labelFill", skip_serializing_if = "String::is_empty")]
    label_fill: String,
    #[serde(rename = "labelPosition")]
    label_position: String,
    #[serde(rename = "labelPercentage")]
    label_percentage: GoFloat,
    link: String,
    #[serde(rename = "prettyLink", skip_serializing_if = "String::is_empty")]
    pretty_link: String,
    route: Option<GoSlice<Option<HashPoint>>>,
    #[serde(rename = "isCurve", skip_serializing_if = "is_false_hash")]
    is_curve: bool,
    animated: bool,
    tooltip: String,
    icon: Option<HashUrl>,
    #[serde(rename = "iconPosition", skip_serializing_if = "empty_string")]
    icon_position: Option<String>,
    #[serde(rename = "iconBorderRadius", skip_serializing_if = "go_float_is_zero")]
    icon_border_radius: GoFloat,
    #[serde(rename = "iconShape", skip_serializing_if = "String::is_empty")]
    icon_shape: String,
    #[serde(rename = "iconAnimation", skip_serializing_if = "Option::is_none")]
    icon_animation: Option<TargetIconAnimation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    annotation: Option<TargetAnnotation>,
    #[serde(rename = "leavingAnnotation", skip_serializing_if = "Option::is_none")]
    leaving_annotation: Option<TargetAnnotation>,
    #[serde(rename = "zIndex")]
    z_index: i64,
}

/// d2target.ConnectionIconAnimation as it enters the diagram hash.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TargetIconAnimation {
    rate: Option<GoFloat>,
    duration_ms: i64,
    previous_id: Option<String>,
}

impl Serialize for TargetIconAnimation {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap as _;
        let mut map = serializer.serialize_map(None)?;
        if let Some(rate) = self.rate {
            map.serialize_entry("rate", &rate)?;
        }
        if self.duration_ms != 0 {
            map.serialize_entry("durationMs", &self.duration_ms)?;
        }
        if let Some(previous_id) = &self.previous_id {
            map.serialize_entry("previousID", previous_id)?;
        }
        map.end()
    }
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct TargetAnnotation {
    #[serde(skip_serializing_if = "String::is_empty")]
    label: String,
    #[serde(rename = "labelWidth", skip_serializing_if = "i64_is_zero")]
    label_width: i64,
    #[serde(rename = "labelHeight", skip_serializing_if = "i64_is_zero")]
    label_height: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    shape: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    position: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    stroke: String,
    #[serde(rename = "fontColor", skip_serializing_if = "String::is_empty")]
    font_color: String,
    #[serde(skip_serializing_if = "GoSlice::is_empty")]
    members: GoSlice<String>,
    #[serde(skip_serializing_if = "GoSlice::is_empty")]
    cues: GoSlice<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<HashIntPoint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    drawn: Option<[GoFloat; 2]>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default, rename_all = "camelCase")]
struct TargetText {
    label: String,
    font_size: i64,
    font_family: String,
    language: String,
    color: String,
    italic: bool,
    bold: bool,
    underline: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    underline_progress: Option<GoFloat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    markdown_strike: Option<Box<TargetMarkdownStrike>>,
    label_width: i64,
    label_height: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    label_fill: String,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct TargetMarkdownStrike {
    from: String,
    progress: GoFloat,
    #[serde(skip_serializing_if = "GoSlice::is_empty")]
    plain_ranges: GoSlice<[GoFloat; 2]>,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
struct TargetSketchFillTransition {
    from: String,
    to: String,
    progress: GoFloat,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
pub(crate) struct TargetSqlColumn {
    name: TargetText,
    #[serde(rename = "type")]
    type_text: TargetText,
    constraint: Option<GoSlice<String>>,
    reference: String,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct TargetClassField {
    name: String,
    #[serde(rename = "type")]
    type_text: String,
    visibility: String,
    underline: bool,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct TargetClassMethod {
    name: String,
    #[serde(rename = "return")]
    return_type: String,
    visibility: String,
    underline: bool,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(default, rename_all = "camelCase")]
struct TargetConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    animate_progress: Option<bool>,
    #[serde(skip_serializing_if = "String::is_empty")]
    animate_progress_color: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    animate_interval: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    animate_duration: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scale: Option<GoFloat>,
    #[serde(skip_serializing_if = "Option::is_none")]
    force_appendix: Option<bool>,
    sketch: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    isometric: Option<bool>,
    #[serde(rename = "themeID")]
    theme_id: Option<i64>,
    #[serde(rename = "darkThemeID")]
    dark_theme_id: Option<i64>,
    pad: Option<i64>,
    center: Option<bool>,
    layout_engine: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    theme_overrides: Option<TargetThemeOverrides>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dark_theme_overrides: Option<TargetThemeOverrides>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(serialize_with = "decode::serialize_data")]
    data: BTreeMap<String, Value>,
}
#[derive(Clone, Debug, Default, Serialize)]
#[serde(default)]
pub struct TargetThemeOverrides {
    pub n1: Option<String>,
    pub n2: Option<String>,
    pub n3: Option<String>,
    pub n4: Option<String>,
    pub n5: Option<String>,
    pub n6: Option<String>,
    pub n7: Option<String>,
    pub b1: Option<String>,
    pub b2: Option<String>,
    pub b3: Option<String>,
    pub b4: Option<String>,
    pub b5: Option<String>,
    pub b6: Option<String>,
    pub aa2: Option<String>,
    pub aa4: Option<String>,
    pub aa5: Option<String>,
    pub ab4: Option<String>,
    pub ab5: Option<String>,
}
/// Public v0.9.0 target, independent of source text or private SDK metadata.
/// Its field order is also the declaration order used by Go's target encoder.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TargetDiagram {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    config: Option<TargetConfig>,
    is_folder_only: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    font_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    mono_font_family: Option<String>,
    shapes: Option<GoSlice<TargetShape>>,
    connections: Option<GoSlice<TargetConnection>>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    explicit_default_stroke_widths: BTreeMap<String, bool>,
    root: TargetShape,
    #[serde(skip_serializing_if = "Option::is_none")]
    legend: Option<TargetLegend>,
    #[serde(skip_serializing_if = "empty_boards")]
    layers: Option<GoSlice<Option<TargetDiagram>>>,
    #[serde(skip_serializing_if = "empty_boards")]
    scenarios: Option<GoSlice<Option<TargetDiagram>>>,
    #[serde(skip_serializing_if = "empty_boards")]
    steps: Option<GoSlice<Option<TargetDiagram>>>,
    #[serde(skip_serializing_if = "empty_boards")]
    tween_frames: Option<GoSlice<Option<TargetDiagram>>>,
    #[serde(rename = "tweenDurationMS", skip_serializing_if = "is_zero_int")]
    tween_duration_ms: i64,
    #[serde(rename = "tweenFrameEndsMS", skip_serializing_if = "empty_slice")]
    tween_frame_ends_ms: Option<GoSlice<i64>>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    grid_motion: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    layout_continuity: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    canvas: Option<TargetMotionBox>,
}
fn is_zero_int(value: &i64) -> bool {
    *value == 0
}
fn empty_slice<T>(v: &Option<GoSlice<T>>) -> bool {
    v.as_ref().is_none_or(GoSlice::is_empty)
}
fn empty_boards(v: &Option<GoSlice<Option<TargetDiagram>>>) -> bool {
    v.as_ref().is_none_or(GoSlice::is_empty)
}
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
#[serde(default)]
struct TargetLegend {
    #[serde(skip_serializing_if = "String::is_empty")]
    label: String,
    #[serde(skip_serializing_if = "empty_slice")]
    shapes: Option<GoSlice<TargetShape>>,
    #[serde(skip_serializing_if = "empty_slice")]
    connections: Option<GoSlice<TargetConnection>>,
}
/// net/url (Go 1.27) encoding modes used by URL.String.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UrlEncoding {
    Path,
    Host,
    Fragment,
}

/// net/url shouldEscape (gen_encoding_table.go).
fn url_should_escape(c: u8, mode: UrlEncoding) -> bool {
    if c.is_ascii_alphanumeric() {
        return false;
    }
    if mode == UrlEncoding::Host
        && matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'['
                | b']'
                | b'<'
                | b'>'
                | b'"'
        )
    {
        return false;
    }
    match c {
        b'-' | b'_' | b'.' | b'~' => return false,
        b'$' | b'&' | b'+' | b',' | b'/' | b':' | b';' | b'=' | b'?' | b'@' => match mode {
            UrlEncoding::Path => return c == b'?',
            UrlEncoding::Fragment => return false,
            UrlEncoding::Host => {}
        },
        _ => {}
    }
    !(mode == UrlEncoding::Fragment && matches!(c, b'!' | b'(' | b')' | b'*'))
}

/// net/url escape (no query-component mode is needed here).
fn url_escape(s: &str, mode: UrlEncoding) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &c in s.as_bytes() {
        if url_should_escape(c, mode) {
            out.push('%');
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        } else {
            out.push(c as char);
        }
    }
    out
}

/// net/url validEncoded.
fn url_valid_encoded(s: &str, mode: UrlEncoding) -> bool {
    s.bytes().all(|c| {
        matches!(
            c,
            b'!' | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
                | b':'
                | b'@'
                | b'['
                | b']'
                | b'%'
        ) || !url_should_escape(c, mode)
    })
}

/// net/url unescape for path/fragment modes (no '+' handling).
fn url_unescape(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = |b: u8| (b as char).to_digit(16);
            let (hi, lo) = (hex(*bytes.get(i + 1)?)?, hex(*bytes.get(i + 2)?)?);
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// URL.EscapedPath / EscapedFragment.
fn url_escaped(raw: &str, decoded: &str, mode: UrlEncoding) -> String {
    if !raw.is_empty()
        && url_valid_encoded(raw, mode)
        && url_unescape(raw).as_deref() == Some(decoded)
    {
        return raw.to_owned();
    }
    if mode == UrlEncoding::Path && decoded == "*" {
        return "*".to_owned();
    }
    url_escape(decoded, mode)
}

/// net/url URL.String (Go 1.27). The target's Userinfo is encoded as `{}`,
/// so a present user contributes only its `@`.
fn url(u: &HashUrl) -> String {
    let mut buf = String::new();
    if !u.scheme.is_empty() {
        buf.push_str(&u.scheme);
        buf.push(':');
    }
    if !u.opaque.is_empty() {
        buf.push_str(&u.opaque);
    } else {
        let has_user = u.user.is_some();
        if (!u.scheme.is_empty() || !u.host.is_empty() || has_user)
            && !(u.omit_host && u.host.is_empty() && !has_user)
        {
            if !u.host.is_empty() || !u.path.is_empty() || has_user {
                buf.push_str("//");
            }
            if has_user {
                buf.push('@');
            }
            if !u.host.is_empty() {
                buf.push_str(&url_escape(&u.host, UrlEncoding::Host));
            }
        }
        let mut path = url_escaped(&u.raw_path, &u.path, UrlEncoding::Path);
        if u.omit_host && u.host.is_empty() && !has_user && path.starts_with("//") {
            buf.push_str("%2F");
            path.remove(0);
        }
        if !path.is_empty() && !path.starts_with('/') && !u.host.is_empty() {
            buf.push('/');
        }
        if buf.is_empty()
            && path
                .split('/')
                .next()
                .is_some_and(|segment| segment.contains(':'))
        {
            buf.push_str("./");
        }
        buf.push_str(&path);
    }
    if u.force_query || !u.raw_query.is_empty() {
        buf.push('?');
        buf.push_str(&u.raw_query);
    }
    if !u.fragment.is_empty() {
        buf.push('#');
        buf.push_str(&url_escaped(
            &u.raw_fragment,
            &u.fragment,
            UrlEncoding::Fragment,
        ));
    }
    buf
}

impl TargetDiagram {
    /// Decode the public Go JSON boundary without first parsing into Value:
    /// duplicate fields, nulls and invalid Unicode retain encoding/json v1
    /// behavior. A null top-level pointer is distinct from an empty diagram.
    pub fn decode_json(input: &[u8]) -> Result<Option<Self>, serde_json::Error> {
        serde_json::from_str(&decode::normalize_json(input))
    }
    /// Validate the entire supplied target before selecting or dropping boards,
    /// following d2target.ValidateRenderTarget at the pinned master revision.
    pub fn validate_render_target(&self) -> Result<(), String> {
        d2svg::target_validation::validate(self)
    }
    /// d2svg link, structure and paint admission without rendering flat SVG.
    pub fn validate_native_svg(&self, options: &RenderOptions) -> Result<(), String> {
        d2svg::validate_native_svg(self, options)
    }
    /// Direct document admission, retaining absent versus empty overrides and
    /// exact integer padding. Used by the higher-level isometric dispatcher.
    pub fn validate_svg_document(&self, options: &crate::SvgRenderOptions) -> Result<(), String> {
        d2svg::validate_document(self, options)
    }
    /// Flat d2svg primitive. Use d2-rs-isometric::svg::render for mode dispatch.
    pub fn render_flat_svg(&self, options: &crate::SvgRenderOptions) -> Result<Vec<u8>, String> {
        d2svg::render::render(self, options)
    }
    /// d2animate.Wrap: combine supplied SVG frames using the target's bounds,
    /// fonts and theme. Absent padding follows D2's default padding.
    pub fn wrap_svg_frames(
        &self,
        frames: &[Vec<u8>],
        options: &crate::SvgRenderOptions,
        interval_ms: i64,
    ) -> Result<Vec<u8>, String> {
        d2svg::animate::wrap(self, frames, options, interval_ms)
    }
    /// Isolate isometric resources when authored default widths change crease ink.
    pub fn isometric_resource_suffix(&self) -> String {
        let mut marked = String::new();
        for (i, shape) in self.shapes.iter().flatten().enumerate() {
            if shape.stroke_width == 2
                && self.explicit_default_stroke_widths.get(&shape.id) == Some(&true)
            {
                use std::fmt::Write;
                write!(&mut marked, "{i},").unwrap();
            }
        }
        if marked.is_empty() {
            String::new()
        } else {
            format!("{}-", d2svg::render::hash(&marked))
        }
    }
    /// Exact Diagram.Bytes input, including child boards in source traversal
    /// order. No layout, source reconstruction or SVG parsing participates.
    pub fn hash_input(&self) -> Result<Vec<u8>, serde_json::Error> {
        // One scratch buffer serves every section's json.Marshal output.
        fn section<T: serde::Serialize + ?Sized>(
            bytes: &mut Vec<u8>,
            json: &mut Vec<u8>,
            value: &T,
        ) -> Result<(), serde_json::Error> {
            json.clear();
            serde_json::to_writer(&mut *json, value)?;
            escape_go_hash_json_into(bytes, json);
            Ok(())
        }
        let mut bytes = Vec::new();
        let mut json = Vec::new();
        section(&mut bytes, &mut json, &self.shapes)?;
        section(&mut bytes, &mut json, &self.connections)?;
        section(&mut bytes, &mut json, &self.root)?;
        if let Some(config) = &self.config {
            section(&mut bytes, &mut json, config)?;
        }
        if self.tween_duration_ms != 0 {
            use std::io::Write as _;
            write!(bytes, "tween-ms:{}", self.tween_duration_ms).unwrap();
            for time in self.tween_frame_ends_ms.iter().flatten() {
                write!(bytes, ",{time}").unwrap();
            }
        }
        for board in self
            .layers
            .iter()
            .chain(self.scenarios.iter())
            .chain(self.steps.iter())
            .chain(self.tween_frames.iter())
            .flatten()
        {
            let board = board.as_ref().ok_or_else(|| {
                serde_json::Error::io(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "null target board",
                ))
            })?;
            bytes.extend(board.hash_input()?);
        }
        Ok(bytes)
    }
    /// Child boards in layers, scenarios, steps order; nil entries are omitted
    /// here and rejected separately by complete target validation.
    pub fn children(&self) -> impl Iterator<Item = &TargetDiagram> {
        self.layers
            .iter()
            .chain(self.scenarios.iter())
            .chain(self.steps.iter())
            .flatten()
            .flatten()
    }
    #[doc(hidden)]
    pub fn tween_samples(&self) -> impl Iterator<Item = &TargetDiagram> {
        self.tween_frames.iter().flatten().flatten()
    }
    /// Original GetBoard accepts explicit wrappers and unqualified child names.
    pub fn get_board(&self, path: &[String]) -> Option<&Self> {
        let Some((head, tail)) = path.split_first() else {
            return Some(self);
        };
        if tail.is_empty() && self.name == *head {
            return Some(self);
        }
        let group = match head.as_str() {
            "layers" => Some(&self.layers),
            "scenarios" => Some(&self.scenarios),
            "steps" => Some(&self.steps),
            _ => None,
        };
        if let Some(group) = group {
            if let Some((name, rest)) = tail.split_first() {
                if let Some(board) = group.iter().flatten().flatten().find(|b| b.name == *name) {
                    return board.get_board(rest);
                }
            }
        }
        self.children().find(|b| b.name == *head)?.get_board(tail)
    }
    /// Drops descendants before single-board hashing, as Go Render does.
    pub fn without_children(&self) -> Self {
        let mut d = self.clone();
        d.layers = None;
        d.scenarios = None;
        d.steps = None;
        d
    }

    pub fn is_folder_only(&self) -> bool {
        self.is_folder_only
    }
    /// Compiled animate-duration for d2js late sketch
    /// (`d2js/d2wasm/functions.go` render). None when the diagram has no
    /// config, sketch was already compiled, or the duration is not positive.
    pub fn late_sketch_duration(&self) -> Option<i64> {
        let config = self.config.as_ref()?;
        if config.sketch == Some(true) {
            return None;
        }
        config.animate_duration.filter(|duration| *duration > 0)
    }

    /// Root `config.animateDuration`, when the exported diagram kept it.
    pub fn animate_duration(&self) -> Option<i64> {
        self.config
            .as_ref()
            .and_then(|config| config.animate_duration)
    }

    /// Diagram.Root.Fill. Empty means the compiler left the theme background.
    pub fn root_fill(&self) -> &str {
        &self.root.fill
    }
    /// The child boards of one wrapper (`layers`, `scenarios` or `steps`),
    /// in order and including nil entries.
    pub fn wrapper_boards(&self, wrapper: &str) -> &[Option<TargetDiagram>] {
        match wrapper {
            "layers" => self.layers.as_deref(),
            "scenarios" => self.scenarios.as_deref(),
            "steps" => self.steps.as_deref(),
            _ => None,
        }
        .unwrap_or_default()
    }
    /// The fields d2lib.sampleBoardTransitions writes on a board: its sample
    /// duration, exclusive sample end offsets, grid motion and continuity.
    pub fn sampled_transition(&self) -> (i64, &[i64], bool, bool) {
        (
            self.tween_duration_ms,
            self.tween_frame_ends_ms.as_deref().unwrap_or_default(),
            self.grid_motion,
            self.layout_continuity,
        )
    }

    /// Diagram.BoundingBox. ASCII offsets use this integer box, including the
    /// multiple-shape stack on outside labels. Paint geometry is a different query.
    pub fn bounding_box(&self) -> Result<[f64; 4], String> {
        let ((x1, y1), (x2, y2)) = self.go_bounding_box()?;
        Ok([x1 as f64, y1 as f64, x2 as f64, y2 as f64])
    }

    /// Diagram.NestedBoundingBox, including tween frames.
    pub fn nested_bounding_box(&self) -> Result<[f64; 4], String> {
        let ((x1, y1), (x2, y2)) = self.nested_go_bounding_box()?;
        Ok([x1 as f64, y1 as f64, x2 as f64, y2 as f64])
    }

    /// Render with d2wasm.Render's render/animation error wrappers. The caller
    /// validates the original target and selects the board before this stage.
    pub fn render_wasm_svg(
        &self,
        options: &RenderOptions,
        sketch: bool,
        no_xml_tag: bool,
        interval_ms: u64,
        descendants: bool,
    ) -> Result<Vec<u8>, String> {
        self.render_wasm_svg_with_playback(
            options,
            sketch,
            no_xml_tag,
            interval_ms,
            descendants,
            None,
        )
    }

    /// Render the selected board with its public WASM playback options.
    pub fn render_wasm_svg_with_playback(
        &self,
        options: &RenderOptions,
        sketch: bool,
        no_xml_tag: bool,
        interval_ms: u64,
        descendants: bool,
        playback: Option<(&crate::SvgPlaybackOptions, &[String])>,
    ) -> Result<Vec<u8>, String> {
        let svg = d2svg::render_wasm_api(
            self,
            options,
            sketch,
            no_xml_tag,
            interval_ms,
            descendants,
            playback,
        )?;
        Ok(bundle_svg_images(&svg, &options.asset_data))
    }

    /// `render_d2svg` composing animations with d2animate.WrapTimeline and the
    /// default playback footer (animateProgress is on whenever an interval is set).
    pub fn render_d2svg_with_progress(
        &self,
        options: &RenderOptions,
        sketch: bool,
        no_xml_tag: bool,
        interval_ms: u64,
        descendants: bool,
        show_progress: Option<bool>,
    ) -> Result<Vec<u8>, String> {
        let playback = crate::SvgPlaybackOptions {
            show_progress: show_progress.unwrap_or(interval_ms > 0),
            progress_color: String::new(),
            layer_duration_ms: None,
        };
        let svg = d2svg::render_wasm_with_playback(
            self,
            options,
            sketch,
            no_xml_tag,
            interval_ms,
            descendants,
            &playback,
        )?;
        Ok(bundle_svg_images(&svg, &options.asset_data))
    }

    /// Render a supplied target directly. Native source compilation and layout
    /// are deliberately absent from this API.
    pub fn render_d2svg(
        &self,
        options: &RenderOptions,
        sketch: bool,
        no_xml_tag: bool,
        interval_ms: u64,
        descendants: bool,
    ) -> Result<Vec<u8>, String> {
        let svg = d2svg::render_wasm(self, options, sketch, no_xml_tag, interval_ms, descendants)?;
        Ok(bundle_svg_images(&svg, &options.asset_data))
    }

    /// d2target.Shape.LabelTopLeft for a declaration-order shape.
    /// Sequence captions use this instead of centering on the text grid.
    pub fn shape_label_top_left(&self, index: usize) -> Option<(f64, f64)> {
        let shape = self.shapes.as_deref()?.get(index)?;
        let position = d2svg::label::Position::from_string(shape.label_position_str());
        let outline = shape.geometry();
        let bounds = if position.is_outside() || position.is_border() {
            shape.outer_label_box(outline.get_box())
        } else {
            outline.get_inner_box()
        };
        let point = shape.label_top_left(position, &bounds);
        Some((point.x, point.y))
    }

    /// d2target.Connection.GetLabelTopLeft when no icon is in flight.
    /// Icon-animation clearance is not on this target yet.
    pub fn connection_label_top_left(&self, index: usize) -> Option<(f64, f64)> {
        let connection = self.connections.as_deref()?.get(index)?;
        if let Some(label) = &connection.motion_label {
            return Some((label.x as f64, label.y as f64));
        }
        connection
            .try_get_label_top_left(&connection.route_points())
            .map(|point| (point.x, point.y))
    }

    /// d2animate.TranslationTracks. None keeps the render-and-hold sequence.
    pub fn translation_tracks(
        &self,
    ) -> Option<std::collections::HashMap<String, crate::ShapeTranslation>> {
        translation_tracks(self)
    }
}

fn board_shapes(board: &TargetDiagram) -> &[TargetShape] {
    board.shapes.as_deref().unwrap_or_default()
}

fn rendered_xy(shape: &TargetShape) -> (f64, f64) {
    let (mut x, mut y) = (shape.pos.x as f64, shape.pos.y as f64);
    if let Some(offset) = &shape.motion_offset {
        x += offset.x.0;
        y += offset.y.0;
    }
    (x, y)
}

fn ease_in_out(fraction: f64) -> f64 {
    // lib/animation.EaseInOut. The arm64 compiler fuses the mirrored cube.
    let t = fraction.min(1.0).max(0.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let u = 1.0 - t;
        #[cfg(target_arch = "aarch64")]
        {
            d2_rs_core::go_fmsub(4.0 * u * u, u, 1.0)
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            1.0 - 4.0 * u * u * u
        }
    }
}

fn append_translation_keyframe(keys: &mut Vec<crate::TranslationKeyframe>, t: f64, x: f64, y: f64) {
    // Drop a breakpoint that already lies on the straight, uniform span.
    if keys.len() >= 2 {
        let n = keys.len();
        let a = keys[n - 2];
        let b = keys[n - 1];
        let f = (b.offset - a.offset) / (t - a.offset);
        let on_x = (a.x + f * (x - a.x) - b.x).abs() < 1e-9;
        let on_y = (a.y + f * (y - a.y) - b.y).abs() < 1e-9;
        if on_x && on_y {
            keys.pop();
        }
    }
    keys.push(crate::TranslationKeyframe {
        offset: t,
        x,
        y,
        easing: crate::TranslationEasing::Linear,
    });
}

pub(crate) fn cubic_motion_midpoint(
    count: usize,
    sample: impl Fn(usize) -> (f64, f64, f64),
    tolerance: f64,
) -> i64 {
    if count < 5 {
        return -1;
    }
    let (t0, x0, y0) = sample(0);
    let (t1, x1, y1) = sample(count - 1);
    if t0 != 0.0 || t1 != 1.0 || f64::hypot(x1 - x0, y1 - y0) <= tolerance {
        return -1;
    }
    let mut mid = -1_i64;
    let (mut left, mut right) = (false, false);
    let mut prev = t0;
    for i in 1..count - 1 {
        let (t, x, y) = sample(i);
        if !(t > prev && t < 1.0) {
            return -1;
        }
        let u = ease_in_out(t);
        let on_x = (x - (x0 + (x1 - x0) * u)).abs() <= tolerance;
        let on_y = (y - (y0 + (y1 - y0) * u)).abs() <= tolerance;
        if !on_x || !on_y {
            return -1;
        }
        if (t - 0.5).abs() <= 1e-12 {
            mid = i as i64;
        } else if t < 0.5 {
            left = true;
        } else {
            right = true;
        }
        prev = t;
    }
    if !left || !right {
        return -1;
    }
    mid
}

fn same_artwork(shape: &TargetShape, reference: &TargetShape, translates: bool) -> bool {
    if !translates {
        return shape == reference;
    }
    let mut adjusted = shape.clone();
    adjusted.pos = reference.pos.clone();
    adjusted.motion_offset.clone_from(&reference.motion_offset);
    adjusted == *reference
}

/// d2animate.TranslationTracks. A nil result keeps each sample as its own hold.
fn translation_tracks(
    board: &TargetDiagram,
) -> Option<std::collections::HashMap<String, crate::ShapeTranslation>> {
    let samples = board.tween_frames.as_deref()?;
    if samples.len() < 2
        || board
            .tween_frame_ends_ms
            .as_ref()
            .is_some_and(|ends| !ends.is_empty())
    {
        return None;
    }
    let base = samples.first()?.as_ref()?;
    let second = samples.get(1)?.as_ref()?;
    let base_shapes = board_shapes(base);
    if board_shapes(second).len() != base_shapes.len() {
        return None;
    }
    let duration_ns = board
        .tween_duration_ms
        .checked_mul(1_000_000)
        .filter(|ns| *ns > 0)?;
    let mut moving: std::collections::HashMap<String, Vec<crate::TranslationKeyframe>> =
        std::collections::HashMap::new();
    for (index, shape) in base_shapes.iter().enumerate() {
        let next_offset = board_shapes(second)[index].motion_offset.is_some();
        if shape.motion_offset.is_some() || next_offset {
            if shape.motion_label_box.is_some() || shape.motion_label_top_left.is_some() {
                return None;
            }
            if moving.contains_key(&shape.id) {
                return None;
            }
            moving.insert(shape.id.clone(), Vec::new());
        }
        if shape.annotation.is_some() || shape.leaving_annotation.is_some() {
            return None;
        }
    }
    if moving.is_empty() || base.root.annotation.is_some() || base.root.leaving_annotation.is_some()
    {
        return None;
    }
    for connection in base.connections.as_deref().unwrap_or_default() {
        if connection.icon_animation.is_some()
            || connection.annotation.is_some()
            || connection.leaving_annotation.is_some()
        {
            return None;
        }
    }
    let pose_count = samples.len();
    for i in 0..=pose_count {
        let pose = if i < pose_count {
            samples[i].as_ref()?
        } else {
            board
        };
        let mut root = pose.root.clone();
        root.label.clone_from(&base.root.label);
        if board_shapes(pose).len() != base_shapes.len()
            || root != base.root
            || pose.connections != base.connections
            || pose.legend != base.legend
            || pose.font_family != base.font_family
            || pose.mono_font_family != base.mono_font_family
            || pose.canvas != base.canvas
        {
            return None;
        }
        for (j, shape) in board_shapes(pose).iter().enumerate() {
            let reference = &base_shapes[j];
            let translates = moving.contains_key(&reference.id);
            if translates {
                if i > 0 && i < pose_count && shape.motion_offset.is_none() {
                    return None;
                }
                let (x, y) = rendered_xy(shape);
                let dx = x - reference.pos.x as f64;
                let dy = y - reference.pos.y as f64;
                let track = moving.get_mut(&reference.id).expect("moving shape");
                append_translation_keyframe(track, i as f64 / pose_count as f64, dx, dy);
            }
            if !same_artwork(shape, reference, translates) {
                return None;
            }
        }
    }
    moving.retain(|_, keys| !(keys.len() == 2 && keys[0].x == keys[1].x && keys[0].y == keys[1].y));
    if moving.is_empty() {
        return None;
    }
    for connection in base.connections.as_deref().unwrap_or_default() {
        if moving.contains_key(&connection.src) || moving.contains_key(&connection.dst) {
            return None;
        }
    }
    let board_shapes_final = board_shapes(board);
    for (index, shape) in base_shapes.iter().enumerate() {
        let Some(keys) = moving.get(&shape.id).cloned() else {
            continue;
        };
        if keys.len() < 3 || samples.len() < 5 {
            continue;
        }
        let (from_x, from_y) = rendered_xy(shape);
        let (to_x, to_y) = rendered_xy(&board_shapes_final[index]);
        let (dx, dy) = (to_x - from_x, to_y - from_y);
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        let midpoint = cubic_motion_midpoint(
            samples.len() + 1,
            |j| {
                if j == samples.len() {
                    (1.0, to_x, to_y)
                } else {
                    let (x, y) = rendered_xy(&board_shapes(samples[j].as_ref().unwrap())[index]);
                    (j as f64 / samples.len() as f64, x, y)
                }
            },
            1e-8,
        );
        if midpoint >= 0 {
            let first = keys[0];
            let last = *keys.last().expect("keyframes");
            let eased = |y1: f64, y2: f64| crate::TranslationEasing::Cubic {
                x1: 1.0 / 3.0,
                y1,
                x2: 2.0 / 3.0,
                y2,
            };
            moving.insert(
                shape.id.clone(),
                vec![
                    crate::TranslationKeyframe {
                        easing: eased(0.0, 0.0),
                        ..first
                    },
                    crate::TranslationKeyframe {
                        offset: 0.5,
                        x: first.x + dx / 2.0,
                        y: first.y + dy / 2.0,
                        easing: eased(1.0, 1.0),
                    },
                    last,
                ],
            );
        }
    }
    Some(
        moving
            .into_iter()
            .map(|(id, keyframes)| {
                (
                    id,
                    crate::ShapeTranslation {
                        duration_ns,
                        keyframes,
                    },
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "oracle-fixtures")]
    fn fixtures() -> Value {
        serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-v090.json"
        ))
        .unwrap()
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_raw_json_decoder_contracts() {
        use sha2::{Digest, Sha256};
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-json-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 2028);
        fn projection(value: Value) -> Value {
            if value.is_null() {
                return value;
            }
            let mut out = value.as_object().unwrap().clone();
            out.retain(|k, _| {
                matches!(
                    k.as_str(),
                    "name"
                        | "isFolderOnly"
                        | "description"
                        | "fontFamily"
                        | "monoFontFamily"
                        | "legend"
                        | "layers"
                        | "scenarios"
                        | "steps"
                )
            });
            for key in ["layers", "scenarios", "steps"] {
                if let Some(Value::Array(values)) = out.get_mut(key) {
                    for v in values {
                        *v = projection(v.take());
                    }
                }
            }
            Value::Object(out)
        }
        let mut decoded = 0;
        let mut rejected = 0;
        let mut nil = 0;
        let mut source_fault = 0;
        for row in cases {
            let name = row["name"].as_str().unwrap();
            let raw = if let Some(encoded) = row["raw_base64"].as_str() {
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap()
            } else {
                row["raw"].as_str().unwrap().as_bytes().to_vec()
            };
            let result = TargetDiagram::decode_json(&raw);
            match row["expected_outcome"].as_str().unwrap() {
                "decode-error" => {
                    assert!(result.is_err(), "{name}");
                    rejected += 1;
                }
                "nil" => {
                    assert!(result.unwrap().is_none(), "{name}");
                    nil += 1;
                }
                kind => {
                    let diagram = result.unwrap_or_else(|e| panic!("{name}: {e}")).unwrap();
                    let value = serde_json::to_value(&diagram).unwrap();
                    assert_eq!(projection(value), row["expected_projection"], "{name}");
                    if kind == "source-panic" {
                        assert!(diagram.hash_input().is_err(), "{name}");
                        source_fault += 1;
                        continue;
                    }
                    assert_eq!(kind, "decoded");
                    let bytes = diagram.hash_input().unwrap();
                    assert_eq!(
                        format!("{:x}", Sha256::digest(&bytes)),
                        row["expected_hash_input_sha256"].as_str().unwrap(),
                        "{name}"
                    );
                    assert_eq!(
                        target_hash_id_from_input(&bytes, None),
                        row["expected_hash"].as_str().unwrap(),
                        "{name}"
                    );
                    decoded += 1;
                }
            }
        }
        assert_eq!((decoded, rejected, nil, source_fault), (1352, 674, 1, 1));
    }
    #[test]
    fn target_nil_slices_and_nullable_config_are_not_compiler_defaults() {
        let nil: TargetDiagram = serde_json::from_str("{}").unwrap();
        let empty: TargetDiagram =
            serde_json::from_str(r#"{"shapes":[],"connections":[],"config":{}}"#).unwrap();
        let nil = String::from_utf8(nil.hash_input().unwrap()).unwrap();
        let empty = String::from_utf8(empty.hash_input().unwrap()).unwrap();
        assert!(nil.starts_with("nullnull"));
        assert!(empty.starts_with("[][]"));
        assert!(empty.ends_with(r#"{"sketch":null,"themeID":null,"darkThemeID":null,"pad":null,"center":null,"layoutEngine":null}"#));
        assert!(!nil.contains("themeID"));
    }

    #[test]
    fn source_and_supplied_render_config_hash_in_go_field_order() {
        // d2target.Config and Diagram.Bytes in D2 v0.10.0.
        let source_render_config = crate::SourceRenderConfig {
            animate_interval: Some(80),
            animate_duration: Some(0),
            scale: Some(2.0),
            force_appendix: Some(false),
            ..Default::default()
        };
        let options = RenderOptions {
            scale: Some(0.5),
            force_appendix: true,
            ..Default::default()
        };
        let config =
            crate::HashConfig::from_graph(&Graph::default(), &options, false, source_render_config);
        let config_json = serde_json::to_vec(&config).unwrap();
        let expected = br#"{"animateInterval":80,"animateDuration":0,"scale":2,"forceAppendix":false,"sketch":false,"themeID":0,"darkThemeID":null,"pad":null,"center":null,"layoutEngine":null}"#;
        assert_eq!(config_json, expected);

        let target = TargetDiagram::decode_json(
            br#"{"config":{"themeID":0,"forceAppendix":false,"scale":2.0,"animateDuration":0,"sketch":false,"animateInterval":80}}"#,
        )
        .unwrap()
        .unwrap();
        assert!(target.hash_input().unwrap().ends_with(expected));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_get_board_accepts_wrapper_or_bare_name_without_source() {
        let data = fixtures();
        let row = data["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "boards-clone")
            .unwrap();
        let tree: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
        let board = tree.get_board(&["layers".into(), "alt".into()]).unwrap();
        assert_eq!(board.name, "alt");
        assert_eq!(
            board.hash_input().unwrap(),
            tree.get_board(&["alt".into()])
                .unwrap()
                .hash_input()
                .unwrap()
        );
        assert!(tree.get_board(&["layers".into()]).is_none());
        assert!(tree.get_board(&["missing".into()]).is_none());
        assert_eq!(tree.without_children().children().count(), 0);
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_raw_legend_hashes_canvases_and_text_origins() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/target-legend-source-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 33);
        for row in cases {
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let options = RenderOptions {
                pad: row["options"]["pad"].as_f64().unwrap(),
                theme_id: row["options"]["themeID"].as_i64(),
                ..Default::default()
            };
            let bytes = diagram
                .without_children()
                .render_d2svg(
                    &options,
                    row["options"]["sketch"].as_bool().unwrap_or(false),
                    false,
                    0,
                    false,
                )
                .unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            let doc = roxmltree::Document::parse(svg).unwrap();
            assert_eq!(
                doc.root_element().attribute("viewBox"),
                row["viewbox"].as_str(),
                "{}",
                row["name"]
            );
            let hash = row["main_hash"].as_str().unwrap();
            assert_eq!(
                doc.descendants()
                    .filter(|n| n.has_tag_name("svg")
                        && n.attribute("class")
                            .is_some_and(|c| c.split_ascii_whitespace().any(|c| c == hash)))
                    .count(),
                1,
                "{}",
                row["name"]
            );
            for expected in row["legend_text"].as_array().unwrap() {
                let node = doc
                    .descendants()
                    .rfind(|n| n.has_tag_name("text") && n.text() == expected["text"].as_str())
                    .unwrap();
                for (actual, key) in [("x", "x"), ("y", "y"), ("class", "cls")] {
                    assert_eq!(
                        node.attribute(actual),
                        expected[key].as_str(),
                        "{} {}",
                        row["name"],
                        expected["text"]
                    );
                }
            }
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_serialized_and_mutated_targets_keep_hashes_and_canvases() {
        let fixtures = fixtures();
        let cases = fixtures["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 32);
        for row in cases {
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let board = diagram.without_children();
            assert_eq!(
                target_hash_id_from_input(&board.hash_input().unwrap(), None),
                row["expected_hash"].as_str().unwrap(),
                "{}",
                row["name"]
            );
            let output = board
                .render_d2svg(
                    &RenderOptions {
                        pad: 20.,
                        ..Default::default()
                    },
                    false,
                    false,
                    0,
                    false,
                )
                .unwrap();
            let svg = std::str::from_utf8(&output).unwrap();
            let document = roxmltree::Document::parse(svg).unwrap();
            assert_eq!(
                document.root_element().attribute("viewBox"),
                row["expected_view_box"].as_str(),
                "{}",
                row["name"]
            );
            assert!(svg.contains(row["expected_hash"].as_str().unwrap()));
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn supplied_fractional_routes_do_not_repeat_export_quantization() {
        let cases: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-precision-v090.json"
        ))
        .unwrap();
        for row in cases.as_array().unwrap() {
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let output = diagram
                .render_d2svg(
                    &RenderOptions {
                        pad: 20.,
                        ..Default::default()
                    },
                    false,
                    false,
                    0,
                    false,
                )
                .unwrap();
            let svg = std::str::from_utf8(&output).unwrap();
            assert!(
                svg.contains(row["expected_coordinate"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            let document = roxmltree::Document::parse(svg).unwrap();
            assert_eq!(
                document.root_element().attribute("viewBox"),
                row["expected_view_box"].as_str(),
                "{}",
                row["name"]
            );
            assert!(svg.contains(row["expected_hash"].as_str().unwrap()));
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_render_only_themes_classes_and_label_fills() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-paint-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 88);
        for row in cases {
            let options = &row["options"];
            let colors = |key: &str| {
                options[key]
                    .as_object()
                    .map(|v| {
                        v.iter()
                            .map(|(k, v)| (k.to_ascii_uppercase(), v.as_str().unwrap().to_owned()))
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let options = RenderOptions {
                pad: 20.,
                theme_id: options["themeID"].as_i64(),
                dark_theme_id: options["darkThemeID"].as_i64(),
                theme_overrides: colors("themeOverrides"),
                dark_theme_overrides: colors("darkThemeOverrides"),
                ..Default::default()
            };
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let bytes = diagram
                .without_children()
                .render_d2svg(&options, false, false, 0, false)
                .unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            let document = roxmltree::Document::parse(svg).unwrap();
            assert!(
                svg.contains(row["expected_hash"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            assert_eq!(
                document.root_element().attribute("viewBox"),
                row["expected_view_box"].as_str(),
                "{}",
                row["name"]
            );
            let texts = document
                .descendants()
                .filter(|n| n.has_tag_name("text"))
                .map(|n| {
                    n.descendants()
                        .filter(|c| c.is_text())
                        .filter_map(|c| c.text())
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::to_value(texts).unwrap(),
                row["expected_texts"],
                "{}",
                row["name"]
            );
            for class in row["expected_classes"].as_array().unwrap() {
                assert!(
                    document
                        .descendants()
                        .any(|n| n.has_tag_name("g") && n.attribute("class") == class.as_str()),
                    "{}",
                    row["name"]
                );
            }
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_target_font_families_are_independent_of_sketch_geometry() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-fonts-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 48);
        for row in cases {
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let bytes = diagram
                .without_children()
                .render_d2svg(
                    &RenderOptions {
                        pad: 20.0,
                        ..Default::default()
                    },
                    row["sketch"].as_bool().unwrap(),
                    false,
                    0,
                    false,
                )
                .unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            let document = roxmltree::Document::parse(svg).unwrap();
            assert!(
                svg.contains(row["expected_hash"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            assert_eq!(
                document.root_element().attribute("viewBox"),
                row["expected_view_box"].as_str(),
                "{}",
                row["name"]
            );
            let texts = document
                .descendants()
                .filter(|n| n.has_tag_name("text"))
                .collect::<Vec<_>>();
            let content = texts
                .iter()
                .map(|n| {
                    n.descendants()
                        .filter(|c| c.is_text())
                        .filter_map(|c| c.text())
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::to_value(content).unwrap(),
                row["expected_texts"],
                "{}",
                row["name"]
            );
            if !row["structured_xy"].is_null() {
                let xy = texts
                    .iter()
                    .map(|n| [n.attribute("x"), n.attribute("y")])
                    .collect::<Vec<_>>();
                assert_eq!(
                    serde_json::to_value(xy).unwrap(),
                    row["structured_xy"],
                    "{}",
                    row["name"]
                );
            }
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_go_primary_and_mono_font_families_are_independent() {
        let fixture: Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/public-target-mono-fonts-v090.json"
        ))
        .unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 180);
        for row in cases {
            let diagram: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
            let bytes = diagram
                .without_children()
                .render_d2svg(
                    &RenderOptions {
                        pad: 20.0,
                        ..Default::default()
                    },
                    row["sketch"].as_bool().unwrap(),
                    false,
                    0,
                    false,
                )
                .unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            let document = roxmltree::Document::parse(svg).unwrap();
            assert!(
                svg.contains(row["expected_hash"].as_str().unwrap()),
                "{}",
                row["name"]
            );
            assert_eq!(
                document.root_element().attribute("viewBox"),
                row["expected_view_box"].as_str(),
                "{}",
                row["name"]
            );
            let texts = document
                .descendants()
                .filter(|n| n.has_tag_name("text"))
                .collect::<Vec<_>>();
            let content = texts
                .iter()
                .map(|n| {
                    n.descendants()
                        .filter(|c| c.is_text())
                        .filter_map(|c| c.text())
                        .collect::<String>()
                })
                .collect::<Vec<_>>();
            assert_eq!(
                serde_json::to_value(content).unwrap(),
                row["expected_texts"],
                "{}",
                row["name"]
            );
            if !row["structured_xy"].is_null() {
                let xy = texts
                    .iter()
                    .map(|n| [n.attribute("x"), n.attribute("y")])
                    .collect::<Vec<_>>();
                assert_eq!(
                    serde_json::to_value(xy).unwrap(),
                    row["structured_xy"],
                    "{}",
                    row["name"]
                );
            }
        }
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn sequence_lifelines_paint_without_inventing_visible_endpoint_shapes() {
        let data = fixtures();
        let row = data["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "sequence-clone")
            .unwrap();
        let tree: TargetDiagram = serde_json::from_value(row["diagram"].clone()).unwrap();
        let svg = tree
            .render_d2svg(&RenderOptions::default(), false, false, 0, false)
            .unwrap();
        let document = roxmltree::Document::parse(std::str::from_utf8(&svg).unwrap()).unwrap();
        let shapes = document
            .descendants()
            .filter(|n| n.has_tag_name("g") && n.attribute("class") == Some("shape"))
            .count();
        assert_eq!(shapes, tree.shapes.as_ref().unwrap().len());
        assert_eq!(shapes, 2);
    }
    #[test]
    fn render_target_board_cap_matches_go_16384() {
        let diagram = |children: usize| {
            let mut json = String::from("{\"layers\":[");
            for index in 0..children {
                if index > 0 {
                    json.push(',');
                }
                json.push_str("{}");
            }
            json.push_str("]}");
            TargetDiagram::decode_json(json.as_bytes())
                .unwrap()
                .unwrap()
        };
        // Root plus 4096 layers is 4097 boards. The old 4096 cap rejected this.
        assert!(diagram(4096).validate_render_target().is_ok());
        // Go counts the root first and rejects only after the 16384th board.
        assert!(diagram(16_383).validate_render_target().is_ok());
        let over = diagram(16_384).validate_render_target().unwrap_err();
        assert_eq!(over, "render target board tree exceeds 16384 total boards");
    }
}

#[cfg(all(test, feature = "oracle-fixtures"))]
mod admission_api_tests;
