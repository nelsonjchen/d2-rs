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
            "1134c9076346bb8a3315a81215aff1dd41d31e34d891d2954a8ee25baa64bb0d",
            "{layout}"
        );
    }
    let nested = "g: {grid-columns: 2\na\nb: {shape: hexagon; style.3d: true}\n}\n";
    assert_eq!(
        svg_digest("dagre", nested),
        "805df47869d337b5a0b9b25d124dd9962efb94a98f4cc93847773155dce7cd04"
    );
    assert_eq!(
        svg_digest("elk", nested),
        "ab530612a79755107e7649ca75f48749acb6aede7916ac849e54b072643d1370"
    );
}
