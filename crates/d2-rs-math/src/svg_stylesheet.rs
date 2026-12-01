// SPDX-License-Identifier: MPL-2.0
// Source: D2 d2renderers/d2svgimport/stylesheet.go.
use super::{
    svg_declarations::{
        self, PROPERTIES, Rule, TransformOriginRule, is_animation_property,
        is_transform_origin_property,
    },
    svg_geometry::trim_space,
};
use std::collections::{BTreeMap, HashSet};
fn context(cancel: Option<&d2_rs_core::CancellationToken>) -> Result<(), String> {
    match cancel.and_then(d2_rs_core::CancellationToken::error) {
        Some(d2_rs_core::LayoutError::DeadlineExceeded) => Err("context deadline exceeded".into()),
        Some(_) => Err("context canceled".into()),
        None => Ok(()),
    }
}
fn space(byte: u8) -> bool {
    b" \t\n\r\x0c".contains(&byte)
}
pub fn classes(
    raw: Option<&str>,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<(Vec<String>, HashSet<String>), String> {
    let Some(raw) = raw else {
        return Ok((Vec::new(), HashSet::new()));
    };
    let bytes = raw.as_bytes();
    let mut start = None;
    let mut classes = Vec::new();
    let mut seen = HashSet::new();
    for offset in 0..=bytes.len() {
        if offset & 4095 == 0 {
            context(cancel)?;
        }
        if offset < bytes.len() && !space(bytes[offset]) {
            if start.is_none() {
                start = Some(offset);
            }
            continue;
        }
        if let Some(from) = start.take() {
            let class = &raw[from..offset];
            if seen.insert(class.into()) {
                classes.push(class.into());
            }
        }
    }
    context(cancel)?;
    Ok((classes, seen))
}
pub fn validate_element(
    source: &str,
    attrs: &BTreeMap<String, String>,
    order: &[String],
    children: usize,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<(), String> {
    let error = |reason: String| format!("d2svgimport: {source}: {reason}");
    for name in order {
        context(cancel)?;
        if name != "type" {
            return Err(error(format!(
                "element <style> has unsupported attribute {:?}",
                if name.len() > 64 {
                    "<oversized-name>"
                } else {
                    name
                }
            )));
        }
    }
    if children != 0 {
        return Err(error(
            "element <style> cannot contain child elements".into(),
        ));
    }
    if let Some(raw) = attrs.get("type") {
        if !trim_space(raw, cancel)?.eq_ignore_ascii_case("text/css") {
            return Err(error("element <style> has unsupported type".into()));
        }
    }
    Ok(())
}
const MAX_STYLESHEET_NESTING: usize = 8;
/// stylesheet.go parsedStylesheet.
#[derive(Debug, Default)]
pub struct ParsedSheet {
    pub rules: Vec<Rule>,
    pub transform_origin: Vec<TransformOriginRule>,
}
pub fn parse(
    source: &str,
    input: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<ParsedSheet, String> {
    let cleaned = svg_declarations::strip_css_comments(source, input, cancel)?;
    parse_block(source, &cleaned, 0, cancel)
}
fn parse_block(
    source: &str,
    input: &str,
    depth: usize,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<ParsedSheet, String> {
    let error = |reason: String| format!("d2svgimport: {source}: {reason}");
    if depth >= MAX_STYLESHEET_NESTING {
        return Err(error("CSS @media nesting exceeds limit".into()));
    }
    let bytes = input.as_bytes();
    let mut result = ParsedSheet::default();
    let mut offset = 0;
    loop {
        offset = skip_space(input, offset, cancel)?;
        if offset == bytes.len() {
            return Ok(result);
        }
        if bytes[offset] == b'}' {
            return Err(error(
                "malformed stylesheet: unexpected closing brace".into(),
            ));
        }
        let start = offset;
        while offset < bytes.len() && bytes[offset] != b'{' {
            if offset & 4095 == 0 {
                context(cancel)?;
            }
            if bytes[offset] == b'}' {
                return Err(error("malformed stylesheet selector".into()));
            }
            offset += 1;
        }
        if offset == bytes.len() {
            return Err(error(
                "malformed stylesheet: missing declaration block".into(),
            ));
        }
        let selector = trim_space(&input[start..offset], cancel)?;
        if selector.is_empty() {
            return Err(error("malformed stylesheet selector".into()));
        }
        if is_keyframes(source, selector, cancel)? {
            let (_, _, next) =
                scan_block(source, input, offset, "unterminated CSS keyframes", cancel)?;
            offset = next;
            continue;
        }
        if let Some(kind) = reduced_motion(source, selector, cancel)? {
            let (body_start, body_end, next) = scan_block(
                source,
                input,
                offset,
                "unterminated CSS @media rule",
                cancel,
            )?;
            let inner = parse_block(source, &input[body_start..body_end], depth + 1, cancel)?;
            if kind == "no-preference" {
                if !inner.rules.is_empty() {
                    return Err(error(
                        "CSS @media (prefers-reduced-motion: no-preference) paint rules are unsupported"
                            .into(),
                    ));
                }
                result.transform_origin.extend(inner.transform_origin);
            } else {
                result.rules.extend(inner.rules);
                result.transform_origin.extend(inner.transform_origin);
            }
            offset = next;
            continue;
        }
        if selector.starts_with('@') {
            return Err(error("CSS at-rules in <style> are unsupported".into()));
        }
        offset += 1;
        let start = offset;
        while offset < bytes.len() && bytes[offset] != b'}' {
            if offset & 4095 == 0 {
                context(cancel)?;
            }
            if bytes[offset] == b'{' {
                return Err(error("malformed stylesheet declaration block".into()));
            }
            offset += 1;
        }
        if offset == bytes.len() {
            return Err(error(
                "malformed stylesheet: unterminated declaration block".into(),
            ));
        }
        let (declarations, origin) =
            stylesheet_declarations(source, &input[start..offset], cancel)?;
        if declarations.is_empty() {
            if let Some(property) = origin {
                result
                    .transform_origin
                    .push(parse_origin_rule(source, selector, property, cancel)?);
            }
            offset += 1;
            continue;
        }
        let mut classes = Vec::new();
        for part in selector.split(',') {
            classes.push(simple_class_selector(
                source,
                trim_space(part, cancel)?,
                cancel,
            )?);
        }
        if let Some(property) = origin.clone() {
            result.transform_origin.push(TransformOriginRule {
                classes: classes.clone(),
                ids: Vec::new(),
                tags: Vec::new(),
                match_all: false,
                property,
            });
        }
        result.rules.push(Rule {
            classes,
            declarations,
        });
        offset += 1;
    }
}
fn skip_space(
    input: &str,
    mut offset: usize,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<usize, String> {
    let bytes = input.as_bytes();
    while offset < bytes.len() && space(bytes[offset]) {
        offset += 1;
        if offset & 4095 == 0 {
            context(cancel)?;
        }
    }
    context(cancel)?;
    Ok(offset)
}
fn scan_block(
    source: &str,
    input: &str,
    mut offset: usize,
    unterminated: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<(usize, usize, usize), String> {
    let error = |reason: &str| format!("d2svgimport: {source}: {reason}");
    let bytes = input.as_bytes();
    let body_start = offset + 1;
    let mut depth = 0i32;
    let mut quote = 0u8;
    while offset < bytes.len() {
        if offset & 4095 == 0 {
            context(cancel)?;
        }
        let c = bytes[offset];
        if c == b'\\' {
            offset += 2;
            continue;
        }
        if quote != 0 {
            if c == quote || c == b'\n' || c == b'\r' || c == b'\x0c' {
                quote = 0;
            }
            offset += 1;
            continue;
        }
        match c {
            b'\'' | b'"' => quote = c,
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Ok((body_start, offset, offset + 1));
                }
            }
            _ => {}
        }
        offset += 1;
    }
    Err(error(unterminated))
}
fn fold_prefix(value: &str, prefix: &str) -> bool {
    let value = value.as_bytes();
    let prefix = prefix.as_bytes();
    value.len() >= prefix.len() && value[..prefix.len()].eq_ignore_ascii_case(prefix)
}
fn is_keyframes(
    source: &str,
    selector: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<bool, String> {
    let mut rest = "";
    for prefix in [
        "@keyframes",
        "@-webkit-keyframes",
        "@-moz-keyframes",
        "@-o-keyframes",
    ] {
        if fold_prefix(selector, prefix)
            && selector.len() > prefix.len()
            && space(selector.as_bytes()[prefix.len()])
        {
            rest = &selector[prefix.len()..];
            break;
        }
    }
    if rest.is_empty() {
        return Ok(false);
    }
    let name = trim_space(rest, cancel)?;
    if name.is_empty() {
        return Ok(false);
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2
        && (bytes[0] == b'"' || bytes[0] == b'\'')
        && bytes[bytes.len() - 1] == bytes[0]
    {
        let quote = bytes[0];
        let mut index = 1;
        while index < bytes.len() - 1 {
            if index & 4095 == 0 {
                context(cancel)?;
            }
            if bytes[index] == b'\\' {
                index += 1;
                if index >= bytes.len() - 1 {
                    return Ok(false);
                }
            } else if bytes[index] == quote
                || bytes[index] == b'\n'
                || bytes[index] == b'\r'
                || bytes[index] == b'\x0c'
            {
                return Ok(false);
            }
            index += 1;
        }
        context(cancel)?;
        return Ok(true);
    }
    for (index, &c) in bytes.iter().enumerate() {
        if index & 4095 == 0 {
            context(cancel)?;
        }
        if space(c) || c == b';' || c == b'@' || c == b'"' || c == b'\'' {
            return Ok(false);
        }
    }
    context(cancel)?;
    let _ = source;
    Ok(true)
}
fn reduced_motion(
    source: &str,
    prelude: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<Option<&'static str>, String> {
    let _ = source;
    const PREFIX: &str = "@media";
    if !fold_prefix(prelude, PREFIX) || prelude.len() == PREFIX.len() {
        return Ok(None);
    }
    let after = prelude.as_bytes()[PREFIX.len()];
    if !space(after) && after != b'(' {
        return Ok(None);
    }
    let mut rest = trim_space(&prelude[PREFIX.len()..], cancel)?;
    if fold_prefix(rest, "all") && rest.len() > 3 && space(rest.as_bytes()[3]) {
        let after_all = trim_space(&rest[3..], cancel)?;
        if !fold_prefix(after_all, "and") || after_all.len() <= 3 || !space(after_all.as_bytes()[3])
        {
            return Ok(None);
        }
        rest = trim_space(&after_all[3..], cancel)?;
    }
    let bytes = rest.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'(' || bytes[bytes.len() - 1] != b')' {
        return Ok(None);
    }
    let inner = trim_space(&rest[1..rest.len() - 1], cancel)?;
    let mut colon = None;
    for (index, &c) in inner.as_bytes().iter().enumerate() {
        if index & 4095 == 0 {
            context(cancel)?;
        }
        match c {
            b'(' | b')' | b',' | b';' => return Ok(None),
            b':' => {
                if colon.is_some() {
                    return Ok(None);
                }
                colon = Some(index);
            }
            _ => {}
        }
    }
    let Some(colon) = colon else {
        return Ok(if inner.eq_ignore_ascii_case("prefers-reduced-motion") {
            Some("reduce")
        } else {
            None
        });
    };
    let feature = trim_space(&inner[..colon], cancel)?;
    if !feature.eq_ignore_ascii_case("prefers-reduced-motion") {
        return Ok(None);
    }
    let value = trim_space(&inner[colon + 1..], cancel)?;
    Ok(if value.eq_ignore_ascii_case("reduce") {
        Some("reduce")
    } else if value.eq_ignore_ascii_case("no-preference") {
        Some("no-preference")
    } else {
        None
    })
}
fn stylesheet_declarations(
    source: &str,
    input: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<(BTreeMap<String, String>, Option<String>), String> {
    let error = |reason: String| format!("d2svgimport: {source}: {reason}");
    let data = input.as_bytes();
    let mut declarations = BTreeMap::new();
    let mut origin = None;
    let mut start = 0;
    while start <= data.len() {
        context(cancel)?;
        let mut end = start;
        while end < data.len() && data[end] != b';' {
            end += 1;
            if end & 4095 == 0 {
                context(cancel)?;
            }
        }
        let raw = trim_space(&input[start..end], cancel)?;
        start = if end == data.len() {
            data.len() + 1
        } else {
            end + 1
        };
        if raw.is_empty() {
            continue;
        }
        let mut colon = None;
        for (index, &byte) in raw.as_bytes().iter().enumerate() {
            if index & 4095 == 0 {
                context(cancel)?;
            }
            if byte == b':' {
                colon = Some(index);
                break;
            }
        }
        let malformed = || error("malformed stylesheet declaration".into());
        let colon = colon.filter(|&n| n > 0).ok_or_else(malformed)?;
        let property = trim_space(&raw[..colon], cancel)?;
        let value = trim_space(&raw[colon + 1..], cancel)?;
        if property.len() > 64 {
            return Err(malformed());
        }
        let property =
            String::from_utf8(d2_rs_core::ir::go_lowercase(property.as_bytes())).unwrap();
        if property.is_empty()
            || !property
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'-')
            || value.is_empty()
        {
            return Err(malformed());
        }
        if is_animation_property(&property) {
            continue;
        }
        if is_transform_origin_property(&property) {
            if origin.is_none() {
                origin = Some(property);
            }
            continue;
        }
        if !PROPERTIES.contains(&property.as_str()) {
            return Err(error(format!(
                "unsupported stylesheet property {property:?}"
            )));
        }
        if property == "transform" {
            return Err(error(
                "unsupported stylesheet transform; use the transform presentation attribute".into(),
            ));
        }
        for (index, byte) in value.bytes().enumerate() {
            if index & 4095 == 0 {
                context(cancel)?;
            }
            if byte == b'!' {
                return Err(error("unsupported !important in <style>".into()));
            }
        }
        declarations.insert(property, value.into());
    }
    context(cancel)?;
    Ok((declarations, origin))
}
fn canceled(err: &str) -> bool {
    err.contains("context canceled") || err.contains("context deadline exceeded")
}
fn parse_origin_rule(
    source: &str,
    selector: &str,
    property: String,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<TransformOriginRule, String> {
    let mut rule = TransformOriginRule {
        classes: Vec::new(),
        ids: Vec::new(),
        tags: Vec::new(),
        match_all: false,
        property,
    };
    for part in selector.split(',') {
        let part = trim_space(part, cancel)?;
        match simple_class_selector(source, part, cancel) {
            Ok(class) => {
                rule.classes.push(class);
                continue;
            }
            Err(err) if canceled(&err) => return Err(err),
            Err(_) => {}
        }
        if let Some(id) = simple_id_selector(part, cancel)? {
            rule.ids.push(id);
            continue;
        }
        if let Some(tag) = simple_tag_selector(part, cancel)? {
            rule.tags.push(tag);
            continue;
        }
        rule.match_all = true;
        return Ok(rule);
    }
    context(cancel)?;
    Ok(rule)
}
fn simple_class_selector(
    source: &str,
    selector: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<String, String> {
    let error = |reason: &str| format!("d2svgimport: {source}: {reason}");
    let bytes = selector.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'.' {
        return Err(error(if selector.starts_with('@') {
            "CSS at-rules in <style> are unsupported"
        } else {
            "unsupported stylesheet selector"
        }));
    }
    let class = &selector[1..];
    for (index, byte) in class.bytes().enumerate() {
        if index & 4095 == 0 {
            context(cancel)?;
        }
        if index == 0 {
            if !byte.is_ascii_alphabetic() && byte != b'_' {
                return Err(error("unsupported stylesheet selector"));
            }
        } else if !byte.is_ascii_alphanumeric() && !b"_-".contains(&byte) {
            return Err(error("unsupported stylesheet selector"));
        }
    }
    context(cancel)?;
    Ok(class.to_owned())
}
fn simple_id_selector(
    selector: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<Option<String>, String> {
    let bytes = selector.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'#' {
        return Ok(None);
    }
    let id = &selector[1..];
    for (index, byte) in id.bytes().enumerate() {
        if index & 4095 == 0 {
            context(cancel)?;
        }
        if index == 0 {
            if !byte.is_ascii_alphabetic() && byte != b'_' {
                return Ok(None);
            }
        } else if !byte.is_ascii_alphanumeric() && !b"_-".contains(&byte) {
            return Ok(None);
        }
    }
    context(cancel)?;
    Ok(Some(id.to_owned()))
}
fn simple_tag_selector(
    selector: &str,
    cancel: Option<&d2_rs_core::CancellationToken>,
) -> Result<Option<String>, String> {
    if selector.is_empty() {
        return Ok(None);
    }
    for (index, byte) in selector.bytes().enumerate() {
        if index & 4095 == 0 {
            context(cancel)?;
        }
        if !byte.is_ascii_alphabetic() {
            return Ok(None);
        }
    }
    context(cancel)?;
    Ok(Some(selector.to_owned()))
}
#[cfg(all(test, feature = "oracle-fixtures"))]
mod tests {
    use super::*;
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn original_stylesheet_rules_classes_and_style_element() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-stylesheet-v090.json"
        ))
        .unwrap();
        for row in rows.as_array().unwrap() {
            let token = d2_rs_core::CancellationToken::new();
            let cancel = match row["cancel"].as_str().unwrap_or("") {
                "cancelled" => {
                    token.cancel();
                    Some(&token)
                }
                "deadline" => {
                    token.expire();
                    Some(&token)
                }
                _ => None,
            };
            let value = row["value"].as_str().unwrap_or("");
            let operation = row["operation"].as_str().unwrap();
            let result: Result<serde_json::Value, String> = match operation {
                "parse" => {
                    parse("math", value, cancel).map(|v| serde_json::to_value(v.rules).unwrap())
                }
                "classes" => classes(Some(value), cancel).map(|(v, set)| {
                    assert_eq!(v.len(), set.len());
                    serde_json::to_value(v).unwrap()
                }),
                "element" => validate_element(
                    "math",
                    &BTreeMap::from([("type".into(), value.into())]),
                    &["type".into()],
                    0,
                    cancel,
                )
                .map(|_| serde_json::Value::Null),
                _ => {
                    let order: Vec<String> = serde_json::from_value(row["order"].clone()).unwrap();
                    validate_element(
                        "math",
                        &BTreeMap::from([("type".into(), "text/css".into())]),
                        &order,
                        row["children"].as_u64().unwrap() as usize,
                        cancel,
                    )
                    .map(|_| serde_json::Value::Null)
                }
            };
            assert_eq!(
                result.as_ref().err().map(String::as_str).unwrap_or(""),
                row["error"].as_str().unwrap(),
                "{row}"
            );
            if let Ok(output) = result {
                if operation != "order" {
                    assert_eq!(output, row["output"], "{row}");
                }
            }
        }
    }
}
#[cfg(test)]
mod v0101 {
    use super::*;
    #[test]
    fn strips_comments_skips_keyframes_and_animation_properties() {
        let sheet = parse(
            "math",
            ".a{fill:red}/* keep */ @keyframes pulse{from{opacity:0}to{opacity:1}} .paint{fill:#127944;animation-duration:2s;-webkit-transform-origin:center}",
            None,
        )
        .unwrap();
        assert_eq!(sheet.rules.len(), 2);
        assert_eq!(sheet.rules[0].declarations["fill"], "red");
        assert_eq!(sheet.rules[1].declarations["fill"], "#127944");
        assert!(
            !sheet.rules[1]
                .declarations
                .contains_key("animation-duration")
        );
        assert_eq!(sheet.transform_origin.len(), 1);
        assert_eq!(sheet.transform_origin[0].classes, ["paint"]);
        assert_eq!(
            sheet.transform_origin[0].property,
            "-webkit-transform-origin"
        );
    }
    #[test]
    fn reduced_motion_keeps_paint_and_rejects_no_preference_paint() {
        let sheet = parse(
            "math",
            "@media (prefers-reduced-motion: reduce){.a{fill:red;animation:none}}",
            None,
        )
        .unwrap();
        assert_eq!(sheet.rules[0].declarations["fill"], "red");
        let err = parse(
            "math",
            "@media (prefers-reduced-motion: no-preference){.a{fill:red}}",
            None,
        )
        .unwrap_err();
        assert!(err.contains("no-preference"), "{err}");
        let err = parse(
            "math",
            "@media (prefers-reduced-motion: reduce) and (min-width: 1px){.a{fill:red}}",
            None,
        )
        .unwrap_err();
        assert!(err.contains("at-rules"), "{err}");
    }
    #[test]
    fn nesting_limit_and_comment_markers() {
        let nested = format!(
            "{}{}",
            "@media (prefers-reduced-motion: reduce){".repeat(9),
            "}".repeat(9)
        );
        let err = parse("math", &nested, None).unwrap_err();
        assert!(err.contains("nesting exceeds limit"), "{err}");
        let seven = format!(
            "{}{}",
            "@media (prefers-reduced-motion: reduce){".repeat(7),
            "}".repeat(7)
        );
        assert!(parse("math", &seven, None).is_ok());
        let err = parse("math", ".a{fill:red}*/", None).unwrap_err();
        assert!(err.contains("malformed CSS comment"), "{err}");
        let err = parse("math", ".a{fill:red}/*", None).unwrap_err();
        assert!(err.contains("unterminated CSS comment"), "{err}");
    }
}
