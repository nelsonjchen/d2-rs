// SPDX-License-Identifier: MPL-2.0
use d2_rs_core::ast::{BlockString, Child, Shared};
use d2_rs_language::{compiler::compile_ir, format::format, ir, parse, parse_value};

// D2 v0.10.0 d2parser/block_test.go.
#[test]
fn exact_fences_round_trip_and_stop_at_the_next_entry() {
    for (fence, body) in [
        ("!#", "the old ##| spelling stays in the body"),
        ("§§", "before §|"),
        ("§!🞧", "text 🞧|"),
        ("!?!", "before !?"),
        ("!|!", "before !|?"),
    ] {
        let source = format!("x: |{fence}txt {body}{fence}|; next\n");
        let mut text = source.as_bytes().to_vec();
        let mut end = source.find("; next").unwrap();
        for pass in 0..2 {
            let parsed = parse("test.d2", &text, None);
            assert!(parsed.error.is_none(), "{source:?}: {:?}", parsed.error);
            {
                let nodes = parsed.map.nodes.as_ref().unwrap();
                assert_eq!(nodes.len(), 2);
                let node = nodes.get(0).unwrap();
                let node = node.read();
                let key = node.map_key.as_ref().unwrap().read();
                let block = key.value.block_string.as_ref().unwrap().read();
                assert_eq!((&*block.quote, &*block.tag), (fence, "txt"));
                assert_eq!(block.value.as_bytes(), body.as_bytes());
                assert_eq!(block.range.end.byte, end as i64);
            }
            let formatted = format(&Child::Map(Shared::new(parsed.map)));
            if pass == 1 {
                assert_eq!(formatted, text);
            }
            text = formatted;
            end = text.iter().position(|byte| *byte == b'\n').unwrap();
        }
    }
}

#[test]
fn partial_closing_fences_are_preserved_at_eof() {
    for tail in ["##|", "!", "!#"] {
        let body = format!("body {tail}");
        let source = format!("x: |!#txt {body}");
        let parsed = parse("test.d2", source.as_bytes(), None);
        let diagnostic = parsed.error.unwrap().to_string();
        assert!(diagnostic.ends_with("terminated with !#|"), "{diagnostic}");
        let node = parsed.map.nodes.unwrap().get(0).unwrap();
        let node = node.read();
        let key = node.map_key.as_ref().unwrap().read();
        let block = key.value.block_string.as_ref().unwrap().read();
        assert_eq!(block.value.as_bytes(), body.as_bytes());
    }
    let parsed = parse("test.d2", br#"""" one " and two """#, None);
    let diagnostic = parsed.error.unwrap().to_string();
    assert!(
        diagnostic.ends_with(r#"terminated with """"#),
        "{diagnostic}"
    );
    let node = parsed.map.nodes.unwrap().get(0).unwrap();
    let node = node.read();
    let comment = node.block_comment.as_ref().unwrap().read();
    assert_eq!(comment.value.as_bytes(), br#"one " and two """#);
}

#[test]
fn whitespace_only_blocks_keep_literal_indentation() {
    for body in ["  \n\t", "\n\n", "\u{2003}\n\n \t"] {
        let source = format!("outer: {{\n  x: |txt\n{body}\n  |\n  \"\"\"\n{body}\n  \"\"\"\n}}\n");
        let parsed = parse("test.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        assert_eq!(
            format(&Child::Map(Shared::new(parsed.map))),
            source.as_bytes()
        );
    }
}

#[test]
fn block_indentation_counts_columns_across_rune_widths() {
    let body = "\u{2003}λ\n\tsecond\n\u{2003}\u{3000}third\n\u{2003}\n\u{2003}last";
    let expected = "λ\n second\n\u{3000}third\n\nlast";
    let source = format!("x: |txt\n{body}\n|\n\"\"\"\n{body}\n\"\"\"next\n");
    let mut text = source.into_bytes();
    for _ in 0..2 {
        let parsed = parse("test.d2", &text, None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let nodes = parsed.map.nodes.as_ref().unwrap();
        assert_eq!(nodes.len(), 3);
        let block = nodes
            .get(0)
            .unwrap()
            .read()
            .map_key
            .as_ref()
            .unwrap()
            .read()
            .value
            .block_string
            .clone()
            .unwrap();
        let comment = nodes.get(1).unwrap().read().block_comment.clone().unwrap();
        assert_eq!(block.read().value.as_bytes(), expected.as_bytes());
        assert_eq!(comment.read().value.as_bytes(), expected.as_bytes());
        text = format(&Child::Map(Shared::new(parsed.map)));
    }
}

#[test]
fn array_block_comments_do_not_create_an_ir_value() {
    // D2 v0.10.0 d2ir.compileArray skips both comment forms.
    let rendered = |entries: &str| {
        let source = format!(
            "classes: {{a: {{style.fill: red}}; b: {{style.stroke: blue}}}}\nd: {{class: [{entries}]}}"
        );
        let parsed = parse("test.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
        assert!(compiler.errors.is_empty(), "{:?}", compiler.errors);
        ir::format(&compiler.arena, root)
    };
    assert_eq!(rendered(r#"a; """ note """; b"#), rendered("a; b"));
}

#[test]
fn formatter_extends_a_colliding_fence_by_its_last_rune() {
    let body = "one !§| two |!§§ three";
    let ast = Child::Block(Shared::new(BlockString {
        quote: "!§".into(),
        tag: "txt".into(),
        value: body.into(),
        ..BlockString::default()
    }));
    let formatted = format(&ast);
    assert_eq!(
        formatted,
        "|!§§§txt one !§| two |!§§ three !§§§|".as_bytes()
    );
    let reparsed = parse_value(&formatted).unwrap();
    let Child::Block(block) = &reparsed else {
        panic!("expected a block")
    };
    assert_eq!(block.read().value.as_bytes(), body.as_bytes());
    assert_eq!(format(&reparsed), formatted);
}
