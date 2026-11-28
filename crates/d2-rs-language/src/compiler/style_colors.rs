// SPDX-License-Identifier: MPL-2.0
//! D2 lib/color.ValidColor, including its distinct ordinary/gradient grammars.
use d2_rs_core::{ir::go_lowercase, parse_d2_float};

fn lower(value: &str) -> String {
    String::from_utf8(go_lowercase(value.as_bytes())).expect("Unicode lowercase is UTF-8")
}

fn named(value: &str) -> bool {
    super::config::D2_NAMED_COLORS
        .split_ascii_whitespace()
        .any(|name| name == value)
}

fn hex(value: &str, lengths: &[usize]) -> bool {
    lengths.contains(&value.len()) && value.bytes().all(|c| c.is_ascii_hexdigit())
}

// Go unicode.IsSpace and strings.TrimSpace. Neither BOM nor zero-width space
// separates a gradient stop from its offset.
fn space(c: char) -> bool {
    matches!(c, '\t'..='\r' | ' ' | '\u{85}' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
        | '\u{205f}' | '\u{3000}')
}

pub(super) fn valid_color(value: &str) -> bool {
    if let Some((_, _, stops)) = gradient_parts(value) {
        return stops.iter().all(|stop| {
            split_gradient_stop(stop).is_some_and(|(color, position)| {
                (position.is_empty() || parse_gradient_position(position).is_some())
                    && d2_rs_math::svg_color::parse(color).is_some()
            })
        });
    }
    named(&lower(value))
        || value
            .strip_prefix('#')
            .is_some_and(|digits| hex(digits, &[3, 6]))
}

pub(super) fn gradient_parts(value: &str) -> Option<(&'static str, &str, Vec<&str>)> {
    let (radial, params) = value
        .strip_prefix("linear-gradient(")
        .map(|params| (false, params))
        .or_else(|| {
            value
                .strip_prefix("radial-gradient(")
                .map(|params| (true, params))
        })
        .and_then(|(radial, params)| params.strip_suffix(')').map(|params| (radial, params)))
        .filter(|(_, params)| !params.is_empty() && !params.contains('\n'))?;
    // D2 splitParams keeps empty comma-separated entries but omits a final
    // empty buffer, and never rejects an unmatched inner parenthesis itself.
    let mut list = Vec::new();
    let mut nesting = 0usize;
    let mut start = 0;
    for (index, c) in params.char_indices() {
        match c {
            ',' if nesting == 0 => {
                list.push(&params[start..index]);
                start = index + 1;
            }
            '(' => nesting += 1,
            ')' if nesting > 0 => nesting -= 1,
            _ => {}
        }
    }
    if start < params.len() {
        list.push(&params[start..]);
    }
    let first = list.first()?.trim_matches(space);
    let has_direction = if radial {
        matches!(first, "circle" | "ellipse")
    } else {
        first.ends_with("deg") || first.starts_with("to ")
    };
    let direction = if has_direction {
        list.remove(0);
        if list.is_empty() {
            return None;
        }
        first
    } else {
        ""
    };
    Some((if radial { "radial" } else { "linear" }, direction, list))
}

pub(super) fn parse_gradient_position(position: &str) -> Option<f64> {
    let (number, divisor) = position
        .strip_suffix('%')
        .map_or((position, 1.0), |p| (p, 100.0));
    parse_d2_float(number)
        .filter(|value| value.is_finite())
        .map(|value| value / divisor)
}

/// Only whitespace outside a color function separates its offset.
pub(super) fn split_gradient_stop(stop: &str) -> Option<(&str, &str)> {
    let stop = stop.trim_matches(space);
    let mut depth = 0;
    for (index, rune) in stop.char_indices() {
        match rune {
            '(' => depth += 1,
            ')' if depth == 0 => return None,
            ')' => depth -= 1,
            _ if depth == 0 && space(rune) => {
                return Some((&stop[..index], stop[index..].trim_matches(space)));
            }
            _ => {}
        }
    }
    (depth == 0).then_some((stop, ""))
}

#[cfg(test)]
mod tests {
    #[test]
    #[cfg(feature = "oracle-fixtures")]
    fn original_go_ordinary_colors_and_gradient_stop_acceptance() {
        let fixture: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/style-color-go-master.json"
        ))
        .unwrap();
        let cases = fixture.as_array().unwrap();
        assert_eq!(cases.len(), 807);
        for case in cases {
            let input = case["input"].as_str().unwrap();
            assert_eq!(
                super::valid_color(input),
                case["valid"].as_bool().unwrap(),
                "{input:?}"
            );
        }
    }
}
