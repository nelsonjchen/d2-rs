// SPDX-License-Identifier: MPL-2.0
use d2_rs_core::ast::{Array, ArrayNodeBox, Child, Map, Position, Range, Shared};
use d2_rs_language::{format::format, parse, parse_map_key, parse_value};

#[test]
fn preserves_board_order_and_literal_names() {
    // D2 v0.10.0 d2format/format.go's map order and field path scopes.
    let source = "\
VARS.SHAPE: blue
CLASSES.SHAPE: {Style.Fill: red}
Scenarios: {FIRST: {Shape: circle; box.LAYERS: LABEL}}
a
Steps: {}
b
";
    let expected = "\
vars.SHAPE: blue
classes.SHAPE: {style.fill: red}

scenarios: {FIRST: {shape: circle; box.LAYERS: LABEL}}
a

steps: {}
b
";
    for input in [source, expected] {
        let parsed = parse("test.d2", input.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        assert_eq!(
            format(&Child::Map(Shared::new(parsed.map))),
            expected.as_bytes(),
        );
    }
}

#[test]
fn preserves_literal_import_selectors_and_folded_tokens() {
    // D2 v0.10.0 d2format/format.go's import and continuation rules.
    let source = b"API-\\\n  >Worker\na: @\"file\".d2\nb: @\"NULL\"\nc: @STYLE\n";
    let expected = b"API\\->Worker\na: @\"file\".d2\nb: @\"NULL\"\nc: @STYLE\n";
    for input in [source.as_slice(), expected.as_slice()] {
        let parsed = parse("test.d2", input, None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        assert_eq!(format(&Child::Map(Shared::new(parsed.map))), expected);
    }
}

#[test]
fn escapes_parsed_values_moved_into_new_positions() {
    // D2 v0.10.0 d2format/literal_context_test.go.
    let nodes = [
        br"before]${v}after]".as_slice(),
        br"@file.field]name",
        b"#AbC",
    ]
    .into_iter()
    .map(|value| ArrayNodeBox::from_child(Some(parse_value(value).unwrap())))
    .collect::<Vec<_>>();
    let array = Child::Array(Shared::new(Array {
        nodes: Some(nodes.into()),
        ..Array::default()
    }));
    let expected = br"[before\]${v}after\]; @file.field\]name; \#AbC]";
    assert_eq!(format(&array), expected);
    assert_eq!(format(&parse_value(expected).unwrap()), expected);

    let mut key = parse_map_key(b"x: costs $").unwrap();
    key.primary = key.value.scalar_box();
    key.value = Default::default();
    key.value.map = Some(Shared::new(Map {
        range: Range {
            start: Position {
                column: 1,
                ..Default::default()
            },
            ..Range::default()
        },
        ..Map::default()
    }));
    assert_eq!(format(&Child::Key(Shared::new(key))), br"x: costs \$ {}",);
}
