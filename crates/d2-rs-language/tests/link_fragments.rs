// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use d2_rs_core::ast::{Child, Shared};
use d2_rs_language::compiler::{compile_ir, lower_graph};
use d2_rs_language::{format::format, parse};

/// `d2parser/link_fragment_test.go` and `d2 fmt` from `d2-v0.10.1-release`.
/// A board or shape `link` keeps a contiguous HTTP(S) fragment. Other scopes,
/// quoted keys, and non-URL prefixes still treat `#` as a comment.
#[test]
fn http_link_fragments_match_go_fmt() {
    let cases = [
        (
            "guide.link: https://example.org/guide?q=1#install",
            "guide.link: https://example.org/guide?q=1#install\n",
        ),
        (
            "guide.LINK: https://example.org/guide?q=1#install # note",
            "guide.link: https://example.org/guide?q=1#install # note\n",
        ),
        (
            "guide.link: https://example.org/#",
            "guide.link: https://example.org/#\n",
        ),
        (
            "guide.link: https://example.org/# # note",
            "guide.link: https://example.org/# # note\n",
        ),
        (
            "guide.link: https://example.org/guide?q=1#install# note",
            "guide.link: https://example.org/guide?q=1#install # note\n",
        ),
        (
            "guide.link: https://example.org/ #note",
            "guide.link: https://example.org/ # note\n",
        ),
        (
            "guide.link: https://example.org/# note",
            "guide.link: https://example.org/ # note\n",
        ),
        (
            "guide.link: https://example.org/a\\;b#install",
            "guide.link: https://example.org/a\\;b#install\n",
        ),
        (
            "guide.link: https://example.org/# ; old note",
            "guide.link: https://example.org/ # ; old note\n",
        ),
        (
            "guide.link: https://example.org/# } old note",
            "guide.link: https://example.org/ # } old note\n",
        ),
        (
            "vars.link: https://example.org/guide?q=1#install",
            "vars.link: https://example.org/guide?q=1 # install\n",
        ),
        (
            "classes.link: https://example.org/guide?q=1#install",
            "classes.link: https://example.org/guide?q=1 # install\n",
        ),
        (
            "layers.link: https://example.org/guide?q=1#install",
            "layers.link: https://example.org/guide?q=1 # install\n",
        ),
        (
            "guide.link: https://example.org/guide\\#install",
            "guide.link: https://example.org/guide\\#install\n",
        ),
        (
            "(a -> b)[0].link: https://example.org/guide?q=1#install",
            "(a -> b)[0].link: https://example.org/guide?q=1#install\n",
        ),
        (
            "a -> b: https://example.org/guide?q=1#install",
            "a -> b: https://example.org/guide?q=1 # install\n",
        ),
        (
            "guide.\"link\": https://example.org/guide?q=1#install",
            "guide.\"link\": https://example.org/guide?q=1 # install\n",
        ),
        (
            "guide.label: https://example.org/guide?q=1#install",
            "guide.label: https://example.org/guide?q=1 # install\n",
        ),
        (
            "guide.link: layers.next#note",
            "guide.link: layers.next # note\n",
        ),
        ("guide.link: https://#note", "guide.link: https:// # note\n"),
        (
            "guide: {link: https://example.org/guide#install}",
            "guide: {link: https://example.org/guide#install}\n",
        ),
        (
            "a -> b: {link: https://example.org/guide#install}",
            "a -> b: {link: https://example.org/guide#install}\n",
        ),
        (
            "steps.s1: {x.link: https://example.org/guide#install}",
            "steps.s1: {x.link: https://example.org/guide#install}\n",
        ),
        (
            "x.link: https://example.org/#{x}",
            "x.link: https://example.org/\\# {x}\n",
        ),
        (
            "classes.box.link: https://example.org/a#b",
            "classes.box.link: https://example.org/a#b\n",
        ),
        (
            "scenarios.one.link: https://example.org/a#b",
            "scenarios.one.link: https://example.org/a#b\n",
        ),
        (
            "layers.detail.link: https://example.org/a#b",
            "layers.detail.link: https://example.org/a#b\n",
        ),
        (
            "x.link: http://example.org/a#b",
            "x.link: http://example.org/a#b\n",
        ),
        ("a -> b: {LAYERS: x}", "a -> b: {LAYERS: x}\n"),
        ("a -> b: {VARS: x}", "a -> b: {vars: x}\n"),
        (
            "guide.link: https://user:pass@example.org/a#b",
            "guide.link: https://user:pass@example.org/a#b\n",
        ),
        (
            "guide.link: https://example.org/#тест",
            "guide.link: https://example.org/#тест\n",
        ),
        (
            "guide.link: 'https://example.org/guide#install'",
            "guide.link: 'https://example.org/guide#install'\n",
        ),
        (
            "guide.link: \"https://example.org/guide#install\"",
            "guide.link: \"https://example.org/guide#install\"\n",
        ),
        (
            "guide.link: https://[::1]/a#b",
            "guide.link: https://[::1]/a#b\n",
        ),
        (
            "guide.link: https://example.org:8080/a#b",
            "guide.link: https://example.org:8080/a#b\n",
        ),
        (
            "guide.link: HTTP://example.org/a#b",
            "guide.link: HTTP://example.org/a#b\n",
        ),
        (
            "classes: {box: {link: https://example.org/a#b}}",
            "classes: {box: {link: https://example.org/a#b}}\n",
        ),
        (
            "layers.x: {link: https://example.org/a#b}",
            "layers.x: {link: https://example.org/a#b}\n",
        ),
    ];
    for (source, want) in cases {
        let formatted = format_source(source);
        assert_eq!(formatted, want, "source {source:?}");
        assert_eq!(format_source(&formatted), want, "second pass {source:?}");
    }
}

fn format_source(source: &str) -> String {
    let parsed = parse("links.d2", source.as_bytes(), None);
    assert!(
        parsed.error.as_ref().is_none_or(|error| error.is_empty()),
        "{source:?} -> {:?}",
        parsed.error
    );
    String::from_utf8(format(&Child::Map(Shared::new(parsed.map)))).unwrap()
}

#[test]
fn compiled_link_keeps_http_fragment() {
    // d2compiler stores the parsed scalar. A fragment that survived the
    // scanner must reach the source-graph link attribute.
    let parsed = parse(
        "links.d2",
        b"x.link: https://example.org/guide?q=1#install\n",
        None,
    );
    assert!(parsed.error.as_ref().is_none_or(|error| error.is_empty()));
    let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
    let graph = lower_graph(&compiler, root).unwrap();
    let id = graph.nodes().next().unwrap().0;
    let link =
        &graph.source_metadata.as_ref().unwrap().objects[&id].value["attributes"]["link"]["value"];
    assert_eq!(link, "https://example.org/guide?q=1#install");
}

#[test]
fn vars_link_hash_still_opens_a_comment() {
    // d2-v0.10.1-release: `vars: {link: https://example.org/a#b}` errors
    // because `#` is a comment under Variables and consumes the closing brace.
    let parsed = parse("links.d2", b"vars: {link: https://example.org/a#b}", None);
    let message = parsed
        .error
        .as_ref()
        .and_then(|error| error.errors.as_ref())
        .and_then(|errors| errors.first())
        .map(|error| error.message.as_str())
        .unwrap_or("");
    assert!(
        message.contains("maps must be terminated with }"),
        "{message}"
    );
}
