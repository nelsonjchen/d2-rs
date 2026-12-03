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
    // d2cli/raster.go v0.10.1: an interval above 1800*65535*10 is a range
    // error. A still or step board past the 30fps count encodes as holds.
    // An animated board past 1800 frames is the total-frame error. A
    // duration on a motionless tree uses that hold schedule, then the
    // board image error.
    const TOTAL: &str = "GIF animation exceeds the 1800-frame limit";
    const RANGE: &str = "GIF board interval 1179630001ms is outside the supported range";
    const IMAGE: &str = "GIF board 1 scene: scene: shape \"b\" image asset: imageasset: probe \"data:image/png\": unsupported or malformed image with MIME type \"image/png\"";
    let pulse = b"x: {style.animated: true}\n";
    let two = b"a: A\nlayers: {second: {b: {style.animated: true}}}\n";
    let broken_image = br#"a: A
layers: {second: {b: B {shape: image; icon: "data:image/png;base64,YnJva2VuIGZpbGU="}}}
"#;
    for (source, interval, duration, error) in [
        (pulse.as_slice(), "60001", "0", TOTAL),
        (two.as_slice(), "60000", "0", TOTAL),
        (b"a: A\n".as_slice(), "1179630001", "0", RANGE),
        (broken_image.as_slice(), "30001", "43", IMAGE),
        (broken_image.as_slice(), "60001", "43", IMAGE),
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
    let still = gif_stdout(
        b"a: A\n",
        &[
            "--layout=dagre",
            "--pad=0",
            "--animate-interval",
            "60001",
            "--animate-duration",
            "0",
        ],
    );
    assert!(
        still.status.success(),
        "{}",
        String::from_utf8_lossy(&still.stderr)
    );
    assert!(still.stdout.starts_with(b"GIF89a"));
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
        // v0.10.1 paints the progress footer on a configured interval, so the
        // canvas is the 15px board plus the 10px footer. Disposal-1 subrects
        // omit unchanged rows; the world x is read from the composited screen.
        assert_eq!((reader.width(), reader.height()), (54, 25));
        let width = usize::from(reader.width());
        let height = usize::from(reader.height());
        let mut screen = vec![0_u8; width * height * 4];
        // The pinned v0.10.1 CLI splits the first hold for progress, then
        // samples the eased pin before holding its authored destination.
        // See d2ir/tween_style.go appendGeometry and d2cli/gif_viewport_test.go.
        for (delay, x) in [
            (3, 0),
            (4, 0),
            (4, 0),
            (2, 0),
            (2, 4),
            (2, 18),
            (2, 33),
            (3, 36),
        ] {
            let frame = reader.read_next_frame().unwrap().unwrap();
            assert_eq!(frame.delay, delay);
            let frame_width = usize::from(frame.width);
            let left = usize::from(frame.left);
            let top = usize::from(frame.top);
            for row in 0..usize::from(frame.height) {
                let src = row * frame_width * 4;
                let dst = ((top + row) * width + left) * 4;
                screen[dst..dst + frame_width * 4]
                    .copy_from_slice(&frame.buffer[src..src + frame_width * 4]);
            }
            assert_eq!(
                screen
                    .chunks_exact(4)
                    .position(|pixel| pixel == [255, 0, 0, 255]),
                Some(x)
            );
        }
        assert!(reader.read_next_frame().unwrap().is_none());
    }
}

#[test]
fn tala_gif_no_duration_uses_the_streaming_schedule() {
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
    // v0.10.1 has no duration here, so this is the still/streaming schedule,
    // not the sampled camera. The release GIF is 170x40: the root and the
    // move step stay on that canvas, the independent layer and west scenario
    // are their own 91x40 frames, and the last frame is the progress footer.
    assert_eq!((reader.width(), reader.height()), (170, 40));
    let expected = [
        (0, 0, 170, 40, Some(40), None),
        (0, 0, 91, 40, None, Some(9 * 91 + 79)),
        (0, 0, 91, 40, Some(0), None),
        (0, 0, 170, 40, Some(140), None),
        (104, 38, 66, 2, None, None),
    ];
    for (left, top, width, height, red, blue) in expected {
        let frame = reader.read_next_frame().unwrap().unwrap();
        assert_eq!(
            (frame.left, frame.top, frame.width, frame.height),
            (left, top, width, height)
        );
        assert_eq!(frame.delay, 3);
        assert_eq!(
            frame
                .buffer
                .chunks_exact(4)
                .position(|pixel| pixel == [255, 0, 0, 255]),
            red
        );
        assert_eq!(
            frame
                .buffer
                .chunks_exact(4)
                .position(|pixel| pixel == [0, 0, 255, 255]),
            blue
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
