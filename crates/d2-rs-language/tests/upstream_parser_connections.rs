// SPDX-License-Identifier: MPL-2.0
use d2_rs_core::ast::{Child, Shared};
use d2_rs_language::{format::format, parse, parse_key, parse_map_key, parse_value};

// D2 v0.10.0 d2parser/{edge_index,edge_group,empty_filter,path_separator,edge_operator}_test.go.
#[test]
fn malformed_connection_syntax_recovers_at_the_next_entry() {
    for (source, start, width, message) in [
        (
            "(a -> b)[1 2].label: ok",
            8,
            5,
            "edge index must be a nonnegative decimal integer or *",
        ),
        (
            "(a -> b)[9223372036854775808]",
            8,
            21,
            "edge index is too large",
        ),
        ("(a -> b)[1", 8, 2, "unterminated edge index"),
        (
            "scope.(a -> b",
            6,
            7,
            "edge groups must be terminated with )",
        ),
        (
            "\"scope\"(a -> b)[0]",
            7,
            1,
            "expected . before scoped connection",
        ),
        ("!&", 0, 2, "filter requires a key or connection"),
        ("a.", 1, 1, "expected a key segment after ."),
        (
            "a.<->style.shadow: true",
            1,
            1,
            "expected a key segment after .",
        ),
        ("(a -> b.)", 7, 1, "expected a key segment after ."),
        ("(a -> b)[0].", 11, 1, "expected a key segment after ."),
        (
            "(a -> b)[0].style.",
            17,
            1,
            "expected a key segment after .",
        ),
        ("x: [@item.]", 9, 1, "expected a key segment after ."),
        ("x: ${name.}", 9, 1, "expected a key segment after ."),
        (
            "\"build\" - server",
            8,
            1,
            "use -- for an undirected connection",
        ),
    ] {
        let parsed = parse("input.d2", format!("{source}\nnext").as_bytes(), None);
        let errors = parsed
            .error
            .unwrap_or_else(|| panic!("accepted {source:?}"));
        let diagnostics = errors.errors.unwrap();
        let [diagnostic] = &diagnostics[..] else {
            panic!("{source:?}: {diagnostics:?}");
        };
        assert!(
            diagnostic.message.ends_with(message),
            "{source:?}: {diagnostic:?}"
        );
        assert_eq!(diagnostic.range.start.byte, start, "{source:?}");
        assert_eq!(diagnostic.range.end.byte, start + width, "{source:?}");
        let nodes = parsed.map.nodes.unwrap();
        let next = nodes.iter().last().unwrap();
        let next = next.read();
        let next = next.map_key.as_ref().unwrap().read();
        assert_eq!(
            next.key.as_ref().unwrap().read().string_ida().unwrap(),
            ["next"]
        );
    }
}

#[test]
fn grouped_connections_keep_scope_endpoints_and_index() {
    let key = parse_map_key("!& scope.(get() -> save())[ \t0012\u{a0}].call()".as_bytes()).unwrap();
    assert!(key.not_ampersand);
    let edges = key.edges.unwrap();
    let edge = edges.get(0).unwrap();
    let edge = edge.read();
    let edge = edge.as_ref().unwrap().read();
    assert_eq!(
        edge.src.as_ref().unwrap().read().string_ida().unwrap(),
        ["get()"]
    );
    assert_eq!(
        edge.dst.as_ref().unwrap().read().string_ida().unwrap(),
        ["save()"]
    );
    assert_eq!(
        *key.edge_index.unwrap().read().int.as_ref().unwrap().read(),
        12
    );
    assert!(key.edge_key.is_some());
    assert!(key.key.is_some());
    assert!(parse("input.d2", b"(a -> b); next", None).error.is_none());
}

#[test]
fn literals_keep_punctuation_and_dollars_in_context() {
    // D2 v0.10.0 d2parser/literal_punctuation_test.go.
    for name in [
        "R&D",
        "[canary]",
        "queue[1]",
        "]",
        "<worker>",
        "count < (limit)",
        "rank < @limit",
        r"a<\#b",
    ] {
        let parsed = parse_map_key(format!("{name}: ready").as_bytes()).unwrap();
        assert!(parsed.edges.is_none(), "{name}");
        assert_eq!(
            parsed.key.unwrap().read().string_ida().unwrap(),
            [name.replace("\\#", "#")]
        );
    }
    for source in ["a < b", "a <- b", "a <-> b", "a <= b", "(a -> b<)[0].label"] {
        assert_eq!(
            parse_map_key(source.as_bytes())
                .unwrap()
                .edges
                .unwrap()
                .len(),
            1,
            "{source}"
        );
    }
    for source in ["$20", "$", "cash$", "$HOME", "$$", "in $ and £"] {
        for source in [source.to_owned(), format!("\"{source}\"")] {
            let parsed = parse_value(source.as_bytes()).unwrap();
            assert_eq!(format(&parsed), source.as_bytes());
        }
    }
    let source = b"[...$10; before[; {arr[0]: value]}; [$5]; ...${vars}; @file]";
    let array = parse_value(source).unwrap();
    assert_eq!(format(&array), source);
    let Child::Array(array) = array else {
        panic!("expected the enclosing array")
    };
    assert_eq!(array.read().nodes.as_ref().unwrap().len(), 6);
}

#[test]
fn hash_labels_round_trip_with_comments_and_substitutions() {
    // D2 v0.10.0 d2parser/hex_color_test.go.
    for label in [
        "#on-call team",
        "#工程",
        "#12345678",
        "#Aa23fF",
        "#ticket\\ ",
    ] {
        let value = parse_value(label.as_bytes()).unwrap();
        assert_eq!(format(&value), label.as_bytes());
    }
    let source = b"alert: #${team}\\#ops# note\nx: #\\\n # next\n";
    let parsed = parse("labels.d2", source, None);
    assert!(parsed.error.is_none(), "{:?}", parsed.error);
    assert_eq!(
        format(&Child::Map(Shared::new(parsed.map))),
        b"alert: #${team}\\#ops # note\nx: \\# # next\n"
    );
}

#[test]
fn standalone_parsers_report_the_first_unconsumed_rune() {
    // D2 v0.10.0 d2parser/{fragment,token_boundary}_test.go.
    assert!(parse_map_key(b"!").is_ok());
    for (error, column, width, suffix) in [
        (
            parse_key(b"a -> b").unwrap_err(),
            2,
            1,
            "unexpected '-' after key",
        ),
        (
            parse_key(b"a.  ").unwrap_err(),
            1,
            1,
            "expected a key segment after .",
        ),
        (
            parse_map_key(b"(a -> b)[0]]").unwrap_err(),
            11,
            1,
            "unexpected ']' after map key",
        ),
        (
            parse_value("\"one\"  β".as_bytes()).unwrap_err(),
            7,
            2,
            "unexpected 'β' after value",
        ),
        (
            parse_map_key(b"x: @").unwrap_err(),
            3,
            1,
            "import requires a path",
        ),
        (
            parse_map_key(b"x: ${}").unwrap_err(),
            3,
            2,
            "substitution requires a variable name",
        ),
    ] {
        let diagnostics = error.cause.unwrap().errors.unwrap();
        let [diagnostic] = &diagnostics[..] else {
            panic!("{diagnostics:?}")
        };
        assert!(diagnostic.message.ends_with(suffix), "{diagnostic:?}");
        assert_eq!(diagnostic.range.start.byte, column);
        assert_eq!(diagnostic.range.end.byte, column + width);
    }
    for source in [r"a\.", r#""a.""#] {
        assert_eq!(
            parse_key(source.as_bytes()).unwrap().string_ida().unwrap(),
            ["a."]
        );
    }
}
