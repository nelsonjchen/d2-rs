// SPDX-License-Identifier: MPL-2.0
//! A whitespace-only label is a nonempty scalar, so d2graph.SetDimensions
//! does not take the 100 px empty-label shortcut. The ruler measures it as
//! 0x0; GetDefaultSize adds INNER_LABEL_PADDING and SizeToContent fits each
//! shape around that 5x5 content box. The root viewBoxes are the D2 v0.10.0
//! release CLI output, identical on every engine.
use std::io::Write;
use std::process::{Command, Stdio};

fn view_box(source: &str, engine: &str) -> String {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout", engine, "--tala-seeds", "1", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    let document = roxmltree::Document::parse(&svg).unwrap();
    document
        .root_element()
        .attribute("viewBox")
        .unwrap()
        .to_owned()
}

#[test]
fn whitespace_labels_fit_each_shape_around_the_padded_empty_measurement() {
    for (source, expected) in [
        // 5 + 10 + 2 * 35 by 5 + 40 + 35.
        ("B: \"    \" {shape: step}\n", "0 0 287 282"),
        ("B: \"\\n\" {shape: step}\n", "0 0 287 282"),
        ("B: \"  \" {shape: step; height: 30}\n", "0 0 282 232"),
        ("B: \"    \"\n", "0 0 247 247"),
        ("B: \" \" {shape: circle}\n", "0 0 250 250"),
        ("B: \"    \" {shape: cloud}\n", "0 0 257 248"),
        // An empty scalar keeps the 100 px default.
        ("B: \"\" {shape: step}\n", "0 0 302 302"),
    ] {
        for engine in ["dagre", "elk", "tala"] {
            assert_eq!(view_box(source, engine), expected, "{engine}: {source}");
        }
    }
}

#[test]
fn elk_grows_icon_shapes_for_a_whitespace_label() {
    // d2elklayout adds LabelDimensions.Height + label.PADDING whenever
    // Object.HasLabel, including for a 0x0 whitespace measurement.
    let source = "B: \"  \" {icon: \"data:image/svg+xml;base64,PHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHdpZHRoPSIxNiIgaGVpZ2h0PSIxNiI+PC9zdmc+\"}\n";
    assert_eq!(view_box(source, "elk"), "0 0 252 257");
    assert_eq!(view_box(source, "dagre"), "0 0 252 252");
}

#[test]
fn a_fixed_width_whitespace_cloud_fails_render_validation_on_its_nan_ratio() {
    // SizeToContent leaves a 0x0 inner box, so d2graph stores
    // ContentAspectRatio 0/0 and d2target.ValidateRenderDiagram rejects it.
    // Exit code and stderr are the D2 v0.10.0 release CLI output.
    for (source, index) in [
        ("A -> B\nB: \" \" {shape: cloud; width: 60}\n", 1),
        ("B: \"  \" {shape: cloud; width: 60}\n", 0),
    ] {
        for engine in ["dagre", "elk", "tala"] {
            let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
                .args(["--layout", engine, "--tala-seeds", "1", "-", "-"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            process
                .stdin
                .take()
                .unwrap()
                .write_all(source.as_bytes())
                .unwrap();
            let output = process.wait_with_output().unwrap();
            assert_eq!(output.status.code(), Some(1), "{engine}: {source}");
            assert!(output.stdout.is_empty(), "{engine}: {source}");
            assert_eq!(
                String::from_utf8_lossy(&output.stderr),
                format!(
                    "err: failed to compile -: render target root.shapes[{index}].contentAspectRatio has invalid value NaN: must be finite and greater than zero\n"
                ),
                "{engine}: {source}"
            );
        }
    }
}
