// SPDX-License-Identifier: MPL-2.0
//! Pinned D2 lib/svg/{markup,text}.go: typed attributes, fragments and local IDs.
use super::svgtext::{escape_text, svg_id};
use std::collections::HashSet;

/// A validated name with an unescaped, caller-owned value.
#[derive(Clone, Debug, Default)]
pub struct Attribute {
    name: String,
    value: Vec<u8>,
}
impl Attribute {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.bytes().filter(|c| *c == b':').count() <= 1
        && name.split(':').all(|part| {
            !part.is_empty()
                && part.bytes().enumerate().all(|(i, c)| {
                    c.is_ascii_alphabetic()
                        || c == b'_'
                        || i > 0 && (c.is_ascii_digit() || matches!(c, b'-' | b'.'))
                })
        })
}
fn valid_attribute_name(name: &str) -> bool {
    valid_name(name)
        && !name
            .rsplit(':')
            .next()
            .unwrap()
            .to_ascii_lowercase()
            .starts_with("on")
}
pub fn attr(name: &str, value: impl AsRef<[u8]>) -> Attribute {
    assert!(
        valid_attribute_name(name),
        "invalid SVG attribute name {name:?}"
    );
    Attribute {
        name: name.into(),
        value: value.as_ref().to_vec(),
    }
}
pub fn float_attr(name: &str, value: f64) -> Attribute {
    assert!(value.is_finite(), "non-finite SVG attribute {name:?}");
    attr(name, super::svgtext::format_float(value))
}
pub fn open_element(name: &str, attributes: &[Attribute]) -> String {
    assert!(
        valid_name(name) && !name.eq_ignore_ascii_case("script"),
        "invalid SVG element name {name:?}"
    );
    format!("<{name}{}>", render_attributes(attributes))
}
pub fn close_element(name: &str) -> String {
    assert!(
        valid_name(name) && !name.eq_ignore_ascii_case("script"),
        "invalid SVG element name {name:?}"
    );
    format!("</{name}>")
}
fn valid_xml_char(c: char) -> bool {
    matches!(c, '\t'|'\n'|'\r'|'\u{20}'..='\u{d7ff}'|'\u{e000}'..='\u{fffd}'|'\u{10000}'..='\u{10ffff}')
}
/// Go ranges over invalid UTF-8 one byte at a time.
fn decode_bytes(mut bytes: &[u8]) -> String {
    let mut out = String::new();
    while !bytes.is_empty() {
        match std::str::from_utf8(bytes) {
            Ok(s) => {
                out.push_str(s);
                break;
            }
            Err(e) => {
                let n = e.valid_up_to();
                out.push_str(std::str::from_utf8(&bytes[..n]).unwrap());
                out.push('\u{fffd}');
                bytes = &bytes[n + 1..];
            }
        }
    }
    out
}
pub fn escape_attribute(value: impl AsRef<[u8]>) -> String {
    escape_text(&decode_bytes(value.as_ref())).replace("&#39;", "'")
}
pub fn render_attributes(attributes: &[Attribute]) -> String {
    let mut seen = HashSet::new();
    let mut out = String::new();
    for a in attributes {
        assert!(
            valid_attribute_name(&a.name),
            "invalid zero-value SVG attribute"
        );
        assert!(seen.insert(&a.name), "duplicate SVG attribute {:?}", a.name);
        out.push(' ');
        out.push_str(&a.name);
        out.push_str("=\"");
        out.push_str(&escape_attribute(&a.value));
        out.push('"');
    }
    out
}
pub fn href_attributes(value: impl AsRef<[u8]>) -> Vec<Attribute> {
    vec![attr("href", &value), attr("xlink:href", value)]
}
/// Errors represent the same admission boundary as Go; decoder text is not an API contract.
pub fn parse_attributes(fragment: &str) -> Result<Vec<Attribute>, String> {
    let invalid = || "invalid SVG attributes".to_owned();
    let mut rest = fragment.trim_matches(char::is_whitespace);
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    while !rest.is_empty() {
        let n = rest
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')))
            .unwrap_or(rest.len());
        let name = &rest[..n];
        if !valid_attribute_name(name) {
            return Err(format!("invalid SVG attribute name {name:?}"));
        }
        if !seen.insert(name) {
            return Err(format!("duplicate SVG attribute {name:?}"));
        }
        rest = rest[n..].trim_start_matches([' ', '\t', '\n', '\r']);
        rest = rest
            .strip_prefix('=')
            .ok_or_else(invalid)?
            .trim_start_matches([' ', '\t', '\n', '\r']);
        let quote = rest.chars().next().ok_or_else(invalid)?;
        if !matches!(quote, '\'' | '"') {
            return Err(invalid());
        }
        rest = &rest[1..];
        let end = rest.find(quote).ok_or_else(invalid)?;
        let raw = &rest[..end];
        if raw.contains('<') || !raw.chars().all(valid_xml_char) {
            return Err(invalid());
        }
        // Normalize literal newlines before expanding entities, like encoding/xml.
        let raw = raw.replace("\r\n", "\n").replace('\r', "\n");
        let mut value = String::new();
        let mut remaining = raw.as_str();
        while let Some(start) = remaining.find('&') {
            value.push_str(&remaining[..start]);
            let end = remaining[start..].find(';').ok_or_else(invalid)? + start;
            let entity = &remaining[start + 1..end];
            let c = match entity {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let number = entity.strip_prefix('#').ok_or_else(invalid)?;
                    let code = if let Some(hex) = number.strip_prefix('x') {
                        u32::from_str_radix(hex, 16)
                    } else {
                        number.parse()
                    }
                    .map_err(|_| invalid())?;
                    char::from_u32(code)
                        .filter(|c| valid_xml_char(*c))
                        .ok_or_else(invalid)?
                }
            };
            value.push(c);
            remaining = &remaining[end + 1..];
        }
        value.push_str(remaining);
        out.push(attr(name, value));
        rest = &rest[end + 1..];
        // RawToken accepts attributes without an intervening space too.
        rest = rest.trim_start_matches([' ', '\t', '\n', '\r']);
    }
    Ok(out)
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Id(String);
fn valid_id_part(s: &str) -> bool {
    s.bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b':'))
}
pub fn literal_id(value: &str) -> Id {
    assert!(
        !value.is_empty() && valid_id_part(value),
        "invalid SVG id {value:?}"
    );
    Id(value.into())
}
pub fn scoped_id(prefix: &str, component: &str, suffix: &str) -> Id {
    assert!(
        valid_id_part(prefix) && valid_id_part(suffix),
        "invalid SVG id prefix or suffix"
    );
    let component =
        if component.is_empty() || !valid_id_part(component) || component.starts_with("d2e-") {
            format!("d2e-{}", svg_id(component))
        } else {
            component.into()
        };
    literal_id(&format!("{prefix}{component}{suffix}"))
}
impl Id {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
pub fn local_iri(id: &Id) -> String {
    format!("url(#{})", id.0)
}
pub fn parse_local_iri(value: &str) -> Result<Id, String> {
    let id = value
        .strip_prefix("url(#")
        .and_then(|s| s.strip_suffix(')'));
    match id {
        Some(s) if !s.is_empty() && valid_id_part(s) => Ok(Id(s.into())),
        _ => Err(format!("invalid SVG local IRI {value:?}")),
    }
}
#[derive(Clone, Debug)]
pub struct Fragment(String);
impl Fragment {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
pub fn text(value: impl AsRef<[u8]>) -> Fragment {
    Fragment(escape_text(&decode_bytes(value.as_ref())))
}
pub fn trusted_fragment(value: impl AsRef<[u8]>) -> Fragment {
    let value =
        std::str::from_utf8(value.as_ref()).expect("invalid UTF-8 or character in XML value");
    assert!(
        value.chars().all(valid_xml_char),
        "invalid UTF-8 or character in XML value"
    );
    Fragment(value.into())
}

/// lib/svg.FittedImageAttribute.
pub const FITTED_IMAGE_ATTRIBUTE: &str = "data-d2-image-fit";

/// lib/svg.ImageReferencePattern. Source attributes of SVG images and of
/// images emitted for fitted D2 shapes when dimensions are not known at
/// render time.
pub const IMAGE_REFERENCE_PATTERN: &str =
    r#"(?:<image href|<img data-d2-image-fit="" src)="([^"]+)""#;

const SVG_NAMESPACE: &[u8] = b"http://www.w3.org/2000/svg";

/// lib/svg.IntrinsicSize. Root viewport of an SVG, without parsing its
/// drawing. Missing absolute dimensions use the viewBox proportions, or the
/// viewBox dimensions when both are absent. Only the first 64 KiB are read.
pub fn intrinsic_size(data: &[u8]) -> Option<(f64, f64)> {
    let data = data.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(data);
    let limited = &data[..data.len().min(64 << 10)];
    let text = std::str::from_utf8(limited).ok()?;
    let mut reader = quick_xml::NsReader::from_str(text);
    loop {
        let Ok((ns, event)) = reader.read_resolved_event() else {
            return None;
        };
        let start = match event {
            quick_xml::events::Event::Start(start) | quick_xml::events::Event::Empty(start) => {
                start
            }
            quick_xml::events::Event::Eof => return None,
            _ => continue,
        };
        if start.local_name().as_ref() != b"svg" {
            return None;
        }
        match ns {
            quick_xml::name::ResolveResult::Unbound => {}
            quick_xml::name::ResolveResult::Bound(ns) if ns.as_ref() == SVG_NAMESPACE => {}
            _ => return None,
        }
        let (mut width, mut height) = (0.0, 0.0);
        let (mut view_width, mut view_height) = (0.0, 0.0);
        for attr in start.attributes() {
            let Ok(attr) = attr else {
                return None;
            };
            let (namespace, local) = reader.resolve_attribute(attr.key);
            if !matches!(namespace, quick_xml::name::ResolveResult::Unbound) {
                continue;
            }
            let Ok(value) = attr.decode_and_unescape_value(reader.decoder()) else {
                return None;
            };
            match local.as_ref() {
                b"width" => width = positive_length(&value),
                b"height" => height = positive_length(&value),
                b"viewBox" => {
                    let fields: Vec<&str> = value
                        .split([',', ' ', '\t', '\r', '\n'])
                        .filter(|field| !field.is_empty())
                        .collect();
                    if fields.len() == 4 {
                        view_width = positive_length(fields[2]);
                        view_height = positive_length(fields[3]);
                    }
                }
                _ => {}
            }
        }
        if view_width > 0.0 && view_height > 0.0 {
            if width == 0.0 && height == 0.0 {
                (width, height) = (view_width, view_height);
            } else if width == 0.0 {
                width = height * (view_width / view_height);
            } else if height == 0.0 {
                height = width * (view_height / view_width);
            }
        }
        return (width > 0.0 && height > 0.0 && width.is_finite() && height.is_finite())
            .then_some((width, height));
    }
}

/// positiveLength: TrimSpace, drop one trailing `px`, strconv.ParseFloat.
/// Go accepts digit separators (`1_0` is 10). A space before `%` or `px` fails.
fn positive_length(s: &str) -> f64 {
    let trimmed = s.trim();
    let number = trimmed.strip_suffix("px").unwrap_or(trimmed);
    match d2_rs_core::parse_d2_float(number) {
        Some(value) if value > 0.0 && value.is_finite() => value,
        _ => 0.0,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn intrinsic_size_matches_v0_10_1() {
        // lib/svg/intrinsic_size.go. Lengths use strconv.ParseFloat, so
        // `1_0` is 10 and a space before the unit fails.
        let cases = [
            (
                r#"<svg width="100" height="40"></svg>"#,
                Some((100.0, 40.0)),
            ),
            (
                r#"<svg width="100px" height="40px"></svg>"#,
                Some((100.0, 40.0)),
            ),
            (r#"<svg viewBox="0 0 200 100"></svg>"#, Some((200.0, 100.0))),
            (
                r#"<svg width="100" viewBox="0 0 200 100"></svg>"#,
                Some((100.0, 50.0)),
            ),
            (
                r#"<svg height="40" viewBox="0 0 200 100"></svg>"#,
                Some((80.0, 40.0)),
            ),
            (r#"<svg></svg>"#, None),
            (r#"<!-- c --><svg width="8" height="9"/>"#, Some((8.0, 9.0))),
            ("\u{feff}<svg width=\"3\" height=\"4\"/>", Some((3.0, 4.0))),
            (r#"<svg width="0" height="4"/>"#, None),
            (
                r#"<svg width="10" height="10" viewBox="0 0 0 10"/>"#,
                Some((10.0, 10.0)),
            ),
            (r#"<notsvg width="1" height="1"/>"#, None),
            (r#"<svg width="10em" height="10"/>"#, None),
            (r#"<svg width="12.5" height="7.25"/>"#, Some((12.5, 7.25))),
            (r#"<svg width="1_0" height="2_0px"/>"#, Some((10.0, 20.0))),
            (r#"<svg width="  12px  " height="3"/>"#, Some((12.0, 3.0))),
            (r#"<svg width="10 %" height="4"/>"#, None),
        ];
        for (svg, want) in cases {
            assert_eq!(intrinsic_size(svg.as_bytes()), want, "{svg}");
        }
        let buried = format!("{}<svg width=\"5\" height=\"6\"/>", " ".repeat(70 << 10));
        assert_eq!(intrinsic_size(buried.as_bytes()), None);
    }

    #[test]
    fn image_reference_pattern_matches_go() {
        assert_eq!(
            IMAGE_REFERENCE_PATTERN,
            r#"(?:<image href|<img data-d2-image-fit="" src)="([^"]+)""#
        );
        let pattern = regex::Regex::new(IMAGE_REFERENCE_PATTERN).unwrap();
        let href = r#"<image href="icon.png" width="1"/>"#;
        assert_eq!(
            pattern.captures(href).unwrap().get(1).unwrap().as_str(),
            "icon.png"
        );
        let fitted = r#"<img data-d2-image-fit="" src="x.svg" alt=""/>"#;
        assert_eq!(
            pattern.captures(fitted).unwrap().get(1).unwrap().as_str(),
            "x.svg"
        );
        assert!(pattern.captures(r#"<img src="x.svg"/>"#).is_none());
        assert!(pattern.captures(r#"<image href='icon.png'/>"#).is_none());
    }
}
