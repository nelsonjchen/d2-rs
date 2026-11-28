// SPDX-License-Identifier: MPL-2.0
use d2_rs_text::markdown::{
    closure::find_closure,
    inline::{CodeSpanValue, InlineNode, parse_code_span},
    reader_api::ReaderCursor,
    text::SourceRanges,
};
use serde_json::{Value, json};

use super::hex;

pub fn ranges(value: &SourceRanges, source: &[u8]) -> Value {
    let indices = value.indices();
    let owned = matches!(value, SourceRanges::Empty);
    json!({
        "indices": (!owned).then_some(indices),
        "bytes": hex(&value.bytes(source)),
        "decoded": hex(&value.decoded(source)),
        "owned": owned,
    })
}

pub fn closure(reader: &mut impl ReaderCursor, opener: u8, closer: u8, source: &[u8]) -> Value {
    let value = find_closure(reader, opener, closer);
    json!({"ok": value.is_some(), "value": ranges(&value.unwrap_or_default(), source)})
}

pub fn code_span(reader: &mut impl ReaderCursor, source: &[u8]) -> Value {
    match parse_code_span(reader) {
        InlineNode::Text(text) => json!({
            "kind": "Text",
            "value": ranges(&SourceRanges::from_index(text.segment.index()), source),
        }),
        InlineNode::CodeSpan { value } => {
            let indices = value.indices();
            let owned = matches!(value, CodeSpanValue::Owned(_));
            json!({
                "kind": "CodeSpan",
                "value": {
                    "indices": (!indices.is_empty()).then_some(indices),
                    "bytes": hex(&value.bytes(source)),
                    "decoded": hex(&value.normalized(source)),
                    "owned": owned,
                }
            })
        }
    }
}
