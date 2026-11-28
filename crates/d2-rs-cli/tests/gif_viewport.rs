// SPDX-License-Identifier: MPL-2.0

use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn gif_limits_distinguish_a_single_board_from_the_total_frame_count() {
    let source = b"a: \"\" {width: 10; height: 10}\nsteps: {next: {a.style.fill: red}}\n";
    for (interval, error) in [
        ("60000", "GIF animation exceeds the 1800-frame limit"),
        (
            "60001",
            "GIF requires 1801 frames per board, exceeding the 1800-frame limit",
        ),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .args([
                "--layout=dagre",
                "--pad=0",
                "--animate-interval",
                interval,
                "--stdout-format=gif",
                "-",
                "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(source).unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            format!("err: failed to compile -: {error}\n")
        );
    }
}

#[test]
fn tala_gif_keeps_one_camera_for_pinned_scenarios_and_steps() {
    let source = br#"
a: "" {left: 60; top: 50; width: 30; height: 30; style: {fill: red; stroke-width: 0}}
layers: {
  independent: {other: "" {left: 9500; top: 9500; width: 12; height: 12; style: {fill: blue; stroke-width: 0}}}
}
scenarios: {west: {a.left: 20}}
steps: {move: {a.left: 160}; hold: {}}
"#;
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args([
            "--layout=tala",
            "--tala-seeds=1",
            "--pad=0",
            "--animate-interval=30",
            "--stdout-format=gif",
            "-",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(source).unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options.read_info(output.stdout.as_slice()).unwrap();
    assert_eq!((reader.width(), reader.height()), (170, 30));
    // v0.10.0 d2cli/gif_viewport.go and raster.go place related boards in
    // world coordinates and center the independent layer in the final GIF.
    for (color, x, y) in [
        ([255, 0, 0, 255], 40, 0),
        ([0, 0, 255, 255], 79, 9),
        ([255, 0, 0, 255], 0, 0),
        ([255, 0, 0, 255], 140, 0),
        ([255, 0, 0, 255], 140, 0),
    ] {
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!(
            (frame.left, frame.top, frame.width, frame.height),
            (0, 0, 170, 30)
        );
        assert_eq!(frame.delay, 3);
        assert_eq!(
            frame
                .buffer
                .chunks_exact(4)
                .position(|pixel| pixel == color),
            Some(y * 170 + x),
        );
    }
    assert!(reader.read_next_frame().unwrap().is_none());
}
