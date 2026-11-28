// SPDX-License-Identifier: MPL-2.0
//! D2 v0.10.0 d2lsp/lspserver/colors.go, colors.

use super::lsp_range;
use super::semantic::{attribute_path, keyword, literal_string_value, path_parts, scalar_text};
use d2_rs_core::ast::{self, Child, Node as _};
use serde_json::{Value, json};

pub(super) fn colors(root: &ast::Map) -> Value {
    let mut out = Vec::new();
    for child in root.children() {
        visit(&child, false, &mut out);
    }
    Value::Array(out)
}

fn visit(node: &Child, in_style_map: bool, out: &mut Vec<Value>) {
    match node {
        Child::Map(_) | Child::Array(_) => {
            for child in node.children() {
                visit(&child, in_style_map, out);
            }
        }
        Child::Key(key) => {
            let key = key.read();
            let mut last = String::new();
            let mut in_style = in_style_map;
            if let Some(path) = attribute_path(&key) {
                let parts = path_parts(&path.read());
                if let Some(i) = parts.len().checked_sub(1) {
                    let word = |part: &Option<ast::StringBox>| {
                        part.as_ref()
                            .and_then(ast::StringBox::unbox)
                            .map(|name| keyword(&name))
                            .unwrap_or_default()
                    };
                    last = word(&parts[i]);
                    if i > 0 {
                        in_style = word(&parts[i - 1]) == "style";
                    }
                }
            }
            if in_style
                && matches!(last.as_str(), "fill" | "stroke" | "font-color")
                && let Some(color) = color_value(&key)
            {
                out.push(color);
            }
            if let Some(value) = key.value.unbox() {
                visit(&value, last == "style" && key.value.map.is_some(), out);
            }
        }
        _ => {}
    }
}

fn color_value(key: &ast::Key) -> Option<Value> {
    let value = literal_string_value(key)?;
    // csscolorparser Parse, then Clamp.
    let rgba = d2_rs_math::svg_color::parse(&scalar_text(&value))?.map(|c| c.clamp(0.0, 1.0));
    // Relative CSS color functions can compute NaN, which JSON cannot represent.
    if rgba.iter().sum::<f64>().is_nan() {
        return None;
    }
    let range = value.range();
    let [red, green, blue, alpha] = rgba.map(go_number);
    Some(json!({
        "range": lsp_range(range.start, range.end),
        "color": { "red": red, "green": green, "blue": blue, "alpha": alpha },
    }))
}

/// encoding/json writes an integral float64 without a fraction.
fn go_number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}
