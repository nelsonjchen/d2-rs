// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.10.1 d2renderers/d2svg/fill_patterns.go.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;

use super::xml::{Decoder, Token};

/// d2ast.FillPatterns, in declaration order. `none` emits a rule and no def.
pub(crate) const FILL_PATTERNS: [&str; 5] = ["none", "dots", "lines", "grain", "paper"];

/// `(?i:url)\(\s*["']?#([^\s)"']+)["']?\s*\)`. Only `url` is case-insensitive.
static FILL_PATTERN_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i:url)\(\s*["']?#([^\s)"']+)["']?\s*\)"#).expect("fill pattern url")
});

/// d2svg.usedFillPatterns. `classes` is the caller's map; `None` is Go's nil.
pub(crate) fn used_fill_patterns(
    source: &str,
    diagram_hash: &str,
    classes: Option<&BTreeSet<String>>,
) -> BTreeSet<&'static str> {
    let mut candidates = BTreeSet::new();
    let custom = !super::stylesheet::uses_default_stylesheet();
    let base = super::render::BASE_STYLESHEET;
    let mut need_scan = encoded_pattern_name(source);
    for pattern in FILL_PATTERNS {
        let class = format!("{pattern}-overlay");
        let in_classes = classes.is_some_and(|set| set.contains(&class));
        let in_base = custom && base.contains(pattern);
        if !in_classes && !source.contains(pattern) && !in_base {
            continue;
        }
        let reference = format!("#{pattern}-{diagram_hash}");
        let has_ref = source.contains(&reference);
        let unknown_class = (custom || classes.is_none()) && source.contains(&class);
        need_scan = need_scan || has_ref || unknown_class;
        if in_classes || unknown_class || has_ref || (custom && base.contains(&reference)) {
            candidates.insert(pattern);
        }
    }
    if custom || !need_scan {
        return candidates;
    }
    match scan_used(source, diagram_hash) {
        Scan::Eof { mut used, opaque } => {
            if opaque {
                used.extend(candidates);
            }
            used
        }
        Scan::TokenError { mut used } => {
            used.extend(candidates);
            used
        }
        Scan::DecodeError => candidates,
    }
}

enum Scan {
    Eof {
        used: BTreeSet<&'static str>,
        opaque: bool,
    },
    TokenError {
        used: BTreeSet<&'static str>,
    },
    DecodeError,
}

/// encoding/xml walk. A clean non-opaque EOF drops candidates. A token error
/// unions them. A style or script decode error returns candidates and drops used.
fn scan_used(source: &str, diagram_hash: &str) -> Scan {
    let mut used = BTreeSet::new();
    let mut opaque = false;
    let mut decoder = Decoder::new(source);
    loop {
        let token = match decoder.token() {
            Ok(Some(token)) => token,
            Ok(None) => return Scan::Eof { used, opaque },
            Err(()) => return Scan::TokenError { used },
        };
        let Token::Start { name, attrs } = token else {
            continue;
        };
        match name.local.as_str() {
            "style" | "script" => {
                opaque = true;
                let text = match element_text(&mut decoder) {
                    Ok(text) => text,
                    Err(()) => return Scan::DecodeError,
                };
                for pattern in FILL_PATTERNS {
                    if text.contains(&format!("{pattern}-overlay"))
                        || text.contains(&format!("#{pattern}-{diagram_hash}"))
                    {
                        used.insert(pattern);
                    }
                }
            }
            "animate" | "animateTransform" | "animateMotion" | "set" | "foreignObject" => {
                opaque = true;
            }
            _ => {}
        }
        for attr in &attrs {
            if attr.name.local.to_lowercase().starts_with("on") {
                opaque = true;
            }
            match attr.name.local.as_str() {
                "class" => {
                    if !attr.name.space.is_empty() {
                        continue;
                    }
                    for class in class_tokens(&attr.value) {
                        let Some(prefix) = class.strip_suffix("-overlay") else {
                            continue;
                        };
                        if let Some(pattern) =
                            FILL_PATTERNS.into_iter().find(|name| *name == prefix)
                        {
                            used.insert(pattern);
                        }
                    }
                }
                "href" => {
                    if let Some(id) = attr.value.trim().strip_prefix('#') {
                        mark_pattern_id(&mut used, id, diagram_hash);
                    }
                }
                "fill" | "stroke" | "style" => {
                    if !attr.value.contains('(') {
                        continue;
                    }
                    for captures in FILL_PATTERN_URL.captures_iter(&attr.value) {
                        if let Some(id) = captures.get(1) {
                            mark_pattern_id(&mut used, id.as_str(), diagram_hash);
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// encoding/xml DecodeElement into a string: concatenated character data,
/// nested elements consumed. The start element is already taken.
fn element_text(decoder: &mut Decoder<'_>) -> Result<String, ()> {
    let mut depth = 1i32;
    let mut text = String::new();
    while depth > 0 {
        match decoder.token()? {
            Some(Token::Start { .. }) => depth += 1,
            Some(Token::End { .. }) => depth -= 1,
            Some(Token::CharData(data)) => text.push_str(&data),
            Some(_) => {}
            None => return Err(()),
        }
    }
    Ok(text)
}

/// Quote and whitespace entities cannot encode a pattern name. Any other `&#`
/// reference forces the XML pass. Not an entity parser: the compare is the
/// literal bytes between `&#` and the next `;`, or the tail if there is none.
fn encoded_pattern_name(mut source: &str) -> bool {
    loop {
        let Some((_, tail)) = source.split_once("&#") else {
            return false;
        };
        let (entity, rest) = tail.split_once(';').unwrap_or((tail, ""));
        match entity {
            "34" | "39" | "x9" | "xA" | "xD" => source = rest,
            _ => return true,
        }
    }
}

fn mark_pattern_id(used: &mut BTreeSet<&'static str>, id: &str, diagram_hash: &str) {
    let Some(prefix) = id.strip_suffix(&format!("-{diagram_hash}")) else {
        return;
    };
    if let Some(pattern) = FILL_PATTERNS.into_iter().find(|name| *name == prefix) {
        used.insert(pattern);
    }
}

/// theme.go themeRuleWhitespace, and only for runes below U+0080.
fn class_tokens(value: &str) -> impl Iterator<Item = &str> {
    value
        .split(|c: char| (c as u32) < 128 && matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{000c}'))
        .filter(|token| !token.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paper(body: &str) -> bool {
        used_fill_patterns(body, "d2-test", None).contains("paper")
    }

    #[test]
    fn fill_pattern_references_match_v0_10_1() {
        // fill_patterns_test.go TestFillPatternReferences. Nil class map.
        let cases = [
            (r#"<text>url(#paper-d2-test) paper-overlay</text>"#, false),
            (
                r#"<title>paper-overlay</title><!-- class="paper-overlay" -->"#,
                false,
            ),
            (
                r#"<rect class="not-paper-overlay paper-overlay-alt"/>"#,
                false,
            ),
            (r#"<rect class="other paper&#45;overlay"/>"#, true),
            (r#"<rect fill="url(#paper-d2-test)"/>"#, true),
            (r#"<rect fill="url(#paper-d2-test-other)"/>"#, false),
            (r##"<pattern href="#paper-d2-test-other"/>"##, false),
            (r#"<rect class="other&#160;paper-overlay"/>"#, false),
            (
                r#"<foreignObject><g class="paper&#45;overlay"/></foreignObject>"#,
                true,
            ),
            (r#"<rect style="fill: url( '#paper-d2-test' );"/>"#, true),
            (r##"<pattern href="#paper-d2-test"/>"##, true),
            (
                r#"<style>.highlight { fill: url(#paper-d2-test) }</style>"#,
                true,
            ),
            (
                r#"<style>.highlight { fill: url(#pap&#101;r-d2-test) }</style>"#,
                true,
            ),
            (
                r#"<g xmlns:custom="urn:custom" custom:class="paper-overlay"/>"#,
                false,
            ),
            (
                r#"<script>shape.classList.add("paper-overlay")</script>"#,
                true,
            ),
            (r#"<g onload="use('paper-overlay')"/>"#, true),
        ];
        for (body, want) in cases {
            assert_eq!(paper(body), want, "{body}");
        }
    }

    #[test]
    fn encoded_name_forces_a_scan_that_drops_a_stale_candidate() {
        let classes = BTreeSet::from(["paper-overlay".to_owned()]);
        assert!(
            used_fill_patterns("<text>paper-overlay</text>", "d2-test", Some(&classes))
                .contains("paper")
        );
        assert!(
            !used_fill_patterns("<text>paper&#45;overlay</text>", "d2-test", Some(&classes))
                .contains("paper")
        );
    }

    #[test]
    fn token_error_keeps_candidates_and_decode_error_drops_used() {
        assert!(paper(r#"<rect class="not-paper-overlay""#));
        assert!(!paper(
            r#"<style>.highlight { fill: url(#pap&#101;r-d2-test) }</g>"#
        ));
    }

    #[test]
    fn ignored_entities_do_not_force_a_scan() {
        let classes = BTreeSet::from(["paper-overlay".to_owned()]);
        for entity in ["34", "39", "x9", "xA", "xD"] {
            let body = format!("<text>&#{entity};</text>");
            assert!(
                used_fill_patterns(&body, "d2-test", Some(&classes)).contains("paper"),
                "{entity}"
            );
        }
        assert!(
            !used_fill_patterns("<text>&#45;</text>", "d2-test", Some(&classes)).contains("paper")
        );
        assert!(
            !used_fill_patterns("<text>&#x09;</text>", "d2-test", Some(&classes)).contains("paper")
        );
        // A missing semicolon whose tail is exactly one of the five is ignored.
        assert!(!encoded_pattern_name("&#34"));
        assert!(!encoded_pattern_name("&#x9"));
        assert!(encoded_pattern_name("&#34x"));
        assert!(encoded_pattern_name("&#xa;"));
        assert!(encoded_pattern_name("&#X9;"));
        assert!(encoded_pattern_name("&#034;"));
    }

    #[test]
    fn render_fill_pattern_usage_matches_v0_10_1() {
        // fill_patterns_test.go TestRenderFillPatternUsage.
        for frame in ["", "d2-frame"] {
            for (name, class, shape, root, want) in [
                ("literal label", "", "", "", false),
                ("partial class", "not-paper-overlay", "", "", false),
                ("exact class", "another paper-overlay", "", "", true),
                ("shape pattern", "", "paper", "", true),
                ("root pattern", "", "", "PAPER", true),
            ] {
                let diagram: crate::target::TargetDiagram =
                    serde_json::from_value(serde_json::json!({
                        "shapes": [{
                            "id": "a",
                            "type": "rectangle",
                            "width": 100,
                            "height": 60,
                            "opacity": 1,
                            "label": "How to style paper-overlay",
                            "labelWidth": 160,
                            "labelHeight": 16,
                            "fontSize": 14,
                            "classes": [class],
                            "fillPattern": shape,
                        }],
                        "root": {"fillPattern": root},
                    }))
                    .unwrap_or_else(|error| panic!("{frame}/{name}: {error}"));
                let opts = super::super::render::RenderOpts {
                    master_id: frame.to_owned(),
                    pad: Some(0),
                    ..Default::default()
                };
                let svg = String::from_utf8(super::super::render::render(&diagram, &opts).unwrap())
                    .unwrap();
                for fragment in ["<pattern id=\"paper-", ".paper-overlay{fill:url(#paper-"] {
                    assert_eq!(
                        svg.contains(fragment),
                        want,
                        "{frame}/{name} contains {fragment}"
                    );
                }
            }
        }
    }
}
