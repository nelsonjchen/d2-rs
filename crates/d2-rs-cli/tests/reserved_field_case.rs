// SPDX-License-Identifier: MPL-2.0
use std::io::Write;
use std::process::{Command, Stdio};

// Outcomes of the official D2 v0.10.1 release for capitalized reserved keys.
// v0.10.1 dispatches unquoted keys through d2ast.Keyword, so mixed-case
// spellings behave like their lowercase keywords. The constraint diagnostic
// names the hyphenated sql-table shape. Quoted names stay literal objects.
const EMPTY_SUCCESS: &[&str] = &[
    "Label: rectangle\n",
    "Shape: rectangle\n",
    "Icon: rectangle\n",
    "Tooltip: rectangle\n",
    "Link: rectangle\n",
    "Near: rectangle\n",
    "Class: rectangle\n",
    "Vars: rectangle\n",
    "LİNK: rectangle\n",
    "Classes: rectangle\n",
    "Class: { x }\n",
];

const DIAGNOSTICS: &[(&str, &str)] = &[
    (
        "Constraint: rectangle\n",
        "-:1:1: \"constraint\" keyword can only be used in \"sql-table\" shapes\n",
    ),
    (
        "Width: rectangle\n",
        "-:1:8: non-integer width \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Height: rectangle\n",
        "-:1:9: non-integer height \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Direction: rectangle\n",
        "-:1:12: direction must be one of up, down, right, left, got \"rectangle\"\n",
    ),
    (
        "Top: rectangle\n",
        "-:1:6: non-integer top \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Left: rectangle\n",
        "-:1:7: non-integer left \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Grid-rows: rectangle\n",
        "-:1:12: non-integer grid-rows \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Grid-columns: rectangle\n",
        "-:1:15: non-integer grid-columns \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Grid-gap: rectangle\n",
        "-:1:11: non-integer grid-gap \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Vertical-gap: rectangle\n",
        "-:1:15: non-integer vertical-gap \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Horizontal-gap: rectangle\n",
        "-:1:17: non-integer horizontal-gap \"rectangle\": strconv.Atoi: parsing \"rectangle\": invalid syntax\n",
    ),
    (
        "Style: rectangle\n",
        "-:1:1: \"style\" expected to be set to a map of key-values, or contain an additional keyword like \"style.opacity: 0.4\"\n",
    ),
    (
        "shape: { x }\n",
        "-:1:1: reserved field shape does not accept composite\n",
    ),
    (
        "Shape: { x }\n",
        "-:1:1: reserved field shape does not accept composite\n",
    ),
    (
        "SHAPE: { x }\n",
        "-:1:1: reserved field shape does not accept composite\n",
    ),
    (
        "ſhape: { x }\n",
        "-:1:1: reserved field shape does not accept composite\n",
    ),
    (
        "a: { Shape: { x } }\n",
        "-:1:6: reserved field shape does not accept composite\n",
    ),
    (
        "shape: { x }; Shape: { y }\n",
        "-:1:15: reserved field shape does not accept composite\n",
    ),
    (
        "Width: { x }; Shape: { y }\n",
        // d2compiler/compile.go:663 validates map-shaped options after fields.
        "-:1:1: reserved field Width does not accept composite\nerr: -:1:15: reserved field shape does not accept composite\n",
    ),
    ("Label: { x }\n", "-:1:10: unexpected field x\n"),
    (
        "Width: { x }\n",
        "-:1:1: reserved field Width does not accept composite\n",
    ),
    (
        "Height: { x }\n",
        "-:1:1: reserved field Height does not accept composite\n",
    ),
    (
        "Direction: { x }\n",
        "-:1:1: reserved field Direction does not accept composite\n",
    ),
    (
        "Near: { x }\n",
        "-:1:1: reserved field Near does not accept composite\n",
    ),
    // d2compiler/connection_icon.go:130 identifies the icon scope.
    ("Icon: { x }\n", "-:1:9: unexpected field x in icon\n"),
    ("Tooltip: { x }\n", "-:1:12: unexpected field x\n"),
    (
        "Link: { x }\n",
        "-:1:1: reserved field Link does not accept composite\n",
    ),
    (
        "Constraint: { x }\n",
        "-:1:1: \"constraint\" keyword can only be used in \"sql-table\" shapes\n",
    ),
];

const LITERAL_OBJECTS: &[&str] = &["\"Width\": rectangle\n"];

#[test]
fn capitalized_reserved_keys_follow_the_release_keyword_dispatch() {
    for engine in ["dagre", "elk", "tala"] {
        for source in EMPTY_SUCCESS {
            let output = compile(source, engine);
            assert!(output.status.success(), "{engine}: {source}");
            assert!(output.stdout.is_empty(), "{engine}: {source}");
            assert!(output.stderr.is_empty(), "{engine}: {source}");
        }
        for (source, diagnostic) in DIAGNOSTICS {
            assert_diagnostic(source, engine, diagnostic);
        }
        for source in LITERAL_OBJECTS {
            let output = compile(source, engine);
            assert!(output.status.success(), "{engine}: {source}");
            assert!(
                String::from_utf8(output.stdout)
                    .unwrap()
                    .contains(">rectangle</text>"),
                "{engine}: {source}"
            );
        }
    }
}

fn assert_diagnostic(source: &str, engine: &str, diagnostic: &str) {
    let output = compile(source, engine);
    assert_eq!(output.status.code(), Some(1), "{engine}: {source}");
    assert!(output.stdout.is_empty(), "{engine}: {source}");
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!("err: failed to compile -: {diagnostic}"),
        "{engine}: {source}"
    );
}

fn compile(source: &str, engine: &str) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args([&format!("--layout={engine}"), "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}
