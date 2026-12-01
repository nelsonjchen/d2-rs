// SPDX-License-Identifier: MPL-2.0
use std::io::Write;
use std::process::{Command, Stdio};

fn svg_digest(layout: &str, source: &str) -> String {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args([&format!("--layout={layout}"), "--omit-version", "-", "-"])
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
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    ring::digest::digest(&ring::digest::SHA256, &output.stdout)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[test]
fn grid_cell_3d_hexagon_reserves_half_depth_above() {
    // Complete SVGs from pinned D2 v0.10.0, --omit-version, for each
    // layout. d2grid sizes cells with Object.GetMargin, whose
    // GetModifierElementAdjustments gives a 3D hexagon a top margin of the
    // Go integer constant THREE_DEE_OFFSET / 2 = 7, not the full 15.
    let root = "grid-rows: 2\na\nb: {shape: hexagon; style.3d: true}\n";
    for layout in ["dagre", "elk", "tala"] {
        assert_eq!(
            svg_digest(layout, root),
            "3aa045a3c8d88a80d60eb1838d23651d121668bb14eb712b36944e268cd1286e",
            "{layout}"
        );
    }
    let nested = "g: {grid-columns: 2\na\nb: {shape: hexagon; style.3d: true}\n}\n";
    assert_eq!(
        svg_digest("dagre", nested),
        "1d151f41efef76c59c459f4d428ce833cd2bea122b89f46ab3106d01ab163a42"
    );
    assert_eq!(
        svg_digest("elk", nested),
        "7deceb0555f3a4479358ebd6c8d2544b787f5aa62bcda517e09774b48e9befa4"
    );
}
