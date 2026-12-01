// SPDX-License-Identifier: MPL-2.0

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn gif_stdout(source: &[u8], flags: &[&str]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(flags)
        .args(["--stdout-format=gif", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(source).unwrap();
    child.wait_with_output().unwrap()
}

fn assert_gif_error(output: Output, error: &str) {
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        format!("err: failed to compile -: {error}\n")
    );
}

#[test]
fn sampled_gif_distinguishes_scene_and_frame_bounds_errors() {
    // d2cli/raster.go wraps buildSceneWithResourcesAndLinks and
    // gifDocumentFrameBounds separately in the v0.10.0 release.
    for (source, error) in [
        (
            "x: |rust\n\"😀\"\n|\nsteps: {one: {a}}\n",
            "GIF board 0 scene: scene: shape \"x\" code token 0:1: missing glyph U+1F600 at byte 0",
        ),
        (
            "a: \"\" {width: 2000; height: 2000}\nsteps: {one: {a.style.fill: red}}\n",
            "GIF board 0: GIF frame pixels exceed the 2097152-pixel limit",
        ),
    ] {
        let output = gif_stdout(
            source.as_bytes(),
            &[
                "--layout=dagre",
                "--pad=0",
                "--animate-interval=163",
                "--animate-duration=61",
            ],
        );
        assert_gif_error(output, error);
    }
}

#[test]
fn gif_limits_distinguish_a_single_board_from_the_total_frame_count() {
    const PER_BOARD: &str = "GIF requires 1801 frames per board, exceeding the 1800-frame limit";
    const TOTAL: &str = "GIF animation exceeds the 1800-frame limit";
    let steps = b"a: \"\" {width: 10; height: 10}\nsteps: {next: {a.style.fill: red}}\n";
    let broken_image = br#"a: A
layers: {second: {b: B {shape: image; icon: "data:image/png;base64,YnJva2VuIGZpbGU="}}}
"#;
    // raster.go admits the schedule before wrapping board errors or loading
    // images, including when the animation uses a sampled target tree.
    for (source, interval, duration, error) in [
        (b"a: A\n".as_slice(), "60001", "0", PER_BOARD),
        (steps.as_slice(), "60000", "0", TOTAL),
        (steps.as_slice(), "60001", "0", PER_BOARD),
        (broken_image.as_slice(), "30001", "43", TOTAL),
        (broken_image.as_slice(), "60001", "43", PER_BOARD),
    ] {
        let output = gif_stdout(
            source,
            &[
                "--layout=dagre",
                "--pad=0",
                "--animate-interval",
                interval,
                "--animate-duration",
                duration,
            ],
        );
        assert_gif_error(output, error);
    }
}

#[test]
fn sampled_tala_gif_keeps_pinned_boards_in_world_coordinates() {
    for group in ["steps", "scenarios"] {
        let source = format!(
            "a: \"\" {{left: 20; top: 20; width: 60; height: 48; style: {{fill: red; stroke-width: 0}}}}\n{group}: {{move: {{a.left: 140}}}}\n"
        );
        let output = gif_stdout(
            source.as_bytes(),
            &[
                "--layout=tala",
                "--tala-seeds=1",
                "--pad=0",
                "--scale=0.3",
                "--animate-interval=101",
                "--animate-duration=81",
            ],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = options.read_info(output.stdout.as_slice()).unwrap();
        assert_eq!((reader.width(), reader.height()), (54, 15));
        for x in [0, 36] {
            for delay in [2, 3, 3, 3] {
                let frame = reader.read_next_frame().unwrap().unwrap();
                assert_eq!(frame.delay, delay);
                assert_eq!(
                    frame
                        .buffer
                        .chunks_exact(4)
                        .position(|pixel| pixel == [255, 0, 0, 255]),
                    Some(x)
                );
            }
        }
        assert!(reader.read_next_frame().unwrap().is_none());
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
    let output = gif_stdout(
        source,
        &[
            "--layout=tala",
            "--tala-seeds=1",
            "--pad=0",
            "--animate-interval=30",
        ],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options.read_info(output.stdout.as_slice()).unwrap();
    // Captured from the D2 v0.10.1 release on arm64: the progress footer adds
    // 10 rows, and later pictures are encoded as changed rectangles.
    assert_eq!((reader.width(), reader.height()), (170, 40));
    // d2cli/gif_viewport.go and raster.go place related boards in world
    // coordinates and center the independent layer in the final GIF.
    let mut canvas = vec![[0u8; 4]; 170 * 40];
    for (rect, color, x, y) in [
        ((0, 0, 170, 40), [255, 0, 0, 255], 40, 0),
        ((0, 0, 91, 40), [0, 0, 255, 255], 79, 9),
        ((0, 0, 91, 40), [255, 0, 0, 255], 0, 0),
        ((0, 0, 170, 40), [255, 0, 0, 255], 140, 0),
        ((104, 38, 66, 2), [255, 0, 0, 255], 140, 0),
    ] {
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!((frame.left, frame.top, frame.width, frame.height), rect);
        assert_eq!(frame.delay, 3);
        for (index, pixel) in frame.buffer.chunks_exact(4).enumerate() {
            if pixel[3] != 0 {
                let row = frame.top as usize + index / frame.width as usize;
                let column = frame.left as usize + index % frame.width as usize;
                canvas[row * 170 + column].copy_from_slice(pixel);
            }
        }
        assert_eq!(
            canvas.iter().position(|pixel| *pixel == color),
            Some(y * 170 + x),
        );
    }
    assert!(reader.read_next_frame().unwrap().is_none());
}

#[test]
fn positive_duration_shares_a_scenarios_drawable_sibling_camera() {
    // d2cli.gifViewports with tweenScenarios, and markPinnedGIFBoards.
    // `a` moves 0 → 40 → 80. A layer under the second scenario interrupts
    // ScenarioPredecessors, so the third scenario at x=400 stays on its own
    // camera and does not widen the GIF. v0.10.1-release, with the playback
    // track disabled, renders this at 100x20.
    let source = br#"
vars: {
  d2-config: {layout-engine: tala; animate-interval: 100ms; animate-duration: 80ms}
}
a: "" {left: 0; top: 0; width: 20; height: 20; style: {fill: red; stroke-width: 0}}
scenarios: {
  first: {a.left: 40}
  second: {
    a.left: 80
    layers: {
      child: {
        c: "" {width: 20; height: 20; style: {fill: blue; stroke-width: 0}}
      }
    }
  }
  third: {a.left: 400}
}
"#;
    let output = gif_stdout(
        source,
        &["--pad=0", "--tala-seeds=1", "--animate-progress=false"],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut options = gif::DecodeOptions::new();
    options.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = options.read_info(output.stdout.as_slice()).unwrap();
    assert_eq!((reader.width(), reader.height()), (100, 20));
    let mut saw_root = false;
    let mut saw_second = false;
    let mut saw_interrupted = false;
    while let Some(frame) = reader.read_next_frame().unwrap() {
        let at = |x: usize, color: &[u8; 4]| {
            let start = x * 4;
            frame.buffer.get(start..start + 4) == Some(color.as_slice())
        };
        saw_root |= at(0, &[255, 0, 0, 255]);
        saw_second |= at(80, &[255, 0, 0, 255]);
        // The interrupted scenario is centered in the shared camera, not at x=400.
        saw_interrupted |= at(40, &[255, 0, 0, 255]) && !at(0, &[255, 0, 0, 255]);
    }
    assert!(saw_root && saw_second && saw_interrupted);
}
