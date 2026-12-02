// SPDX-License-Identifier: MPL-2.0
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn render(directory: &Path, flags: &[&str], output: &str) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(directory)
        .env_remove("D2_DARK_THEME")
        .args(["--layout=dagre", "--omit-version"])
        .args(flags)
        .args(["input.d2", output])
        .output()
        .unwrap()
}

#[test]
fn stdout_format_environment_applies_only_to_stdout() {
    // d2cli/stdout_format_env_test.go and main.go preserve explicit
    // --stdout-format, including the empty value, for both destinations.
    let root = std::env::temp_dir().join(format!("d2-stdout-format-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("input.d2"), "a\n").unwrap();
    let run = |value: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .current_dir(&root)
            .env("D2_STDOUT_FORMAT", value)
            .args(args)
            .output()
            .unwrap()
    };
    let ascii = run("TXT", &["input.d2", "-"]);
    assert!(ascii.status.success(), "{ascii:?}");
    assert!(ascii.stdout.starts_with("┌".as_bytes()), "{ascii:?}");
    let named = run("invalid", &["input.d2", "named.svg"]);
    assert!(named.status.success(), "{named:?}");
    assert!(
        fs::read(root.join("named.svg"))
            .unwrap()
            .starts_with(b"<?xml")
    );
    let explicit = run("invalid", &["--stdout-format=", "input.d2", "-"]);
    assert!(explicit.status.success(), "{explicit:?}");
    assert!(explicit.stdout.starts_with(b"<?xml"), "{explicit:?}");
    assert!(!run("invalid", &["input.d2", "-"]).status.success());
    let inferred = run("invalid", &["--stdout-format=txt", "input.d2"]);
    assert!(inferred.status.success(), "{inferred:?}");
    assert!(
        fs::read(root.join("input.svg"))
            .unwrap()
            .starts_with("┌".as_bytes())
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn render_refuses_to_overwrite_input_or_its_aliases() {
    // d2cli/export_test.go TestRefuseToOverwriteSource.
    let root = std::env::temp_dir().join(format!("d2-same-file-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let source = b"a -> b\n";
    fs::write(root.join("input.d2"), source).unwrap();
    fs::hard_link(root.join("input.d2"), root.join("hard.svg")).unwrap();
    std::os::unix::fs::symlink("input.d2", root.join("sym.svg")).unwrap();
    for output in ["input.d2", "hard.svg", "sym.svg"] {
        let result = render(&root, &[], output);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("input and output refer to the same file: input.d2")
        );
        assert_eq!(fs::read(root.join(output)).unwrap(), source);
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn text_export_applies_layout_substitution_after_source_config() {
    // d2cli/export_test.go TestTextExportHonorsSourceLayout.
    let root = std::env::temp_dir().join(format!("d2-text-layout-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("input.d2"),
        "vars: {d2-config: {layout-engine: tala}}\na: {top: 60; left: 30}\na -> b",
    )
    .unwrap();
    let run = |flags: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .current_dir(&root)
            .env_remove("D2_LAYOUT")
            .args(flags)
            .args(["--stdout-format=txt", "input.d2", "-"])
            .output()
            .unwrap()
    };
    let configured = run(&[]);
    assert!(configured.status.success(), "{configured:?}");
    let explicit = run(&["--layout=tala"]);
    assert!(explicit.status.success(), "{explicit:?}");
    assert_eq!(configured.stdout, explicit.stdout);
    let dagre = run(&["--layout=DAGRE"]);
    assert_eq!(dagre.status.code(), Some(1), "{dagre:?}");
    assert!(String::from_utf8_lossy(&dagre.stderr).contains("layout engine \"elk\""));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn render_ignores_values_that_only_other_modes_consume() {
    // Pinned d2cli.Run: --dark-theme -1 means unset (main.go darkThemeFlag
    // sentinel), --port is an unvalidated string outside watch mode, and
    // --check applies only to `fmt`.
    let root = std::env::temp_dir().join(format!("d2-flag-values-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("input.d2"), "a -> b\n").unwrap();
    let plain = render(&root, &[], "plain.svg");
    assert!(plain.status.success(), "{plain:?}");
    let expected = fs::read(root.join("plain.svg")).unwrap();
    for (index, flags) in [
        &["--dark-theme=200", "--dark-theme=-1"][..],
        &["--dark-theme", "-1"],
        &["--port=abc"],
        &["--check=false"],
        &["--check"],
        &["--debug=false"],
        &["--scale=NaN"],
        &["--scale=-Inf"],
    ]
    .into_iter()
    .enumerate()
    {
        let output = format!("out{index}.svg");
        let result = render(&root, flags, &output);
        assert!(result.status.success(), "{flags:?}: {result:?}");
        assert_eq!(fs::read(root.join(&output)).unwrap(), expected, "{flags:?}");
    }
    let result = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(&root)
        .env("D2_DARK_THEME", "-1")
        .args(["--layout=dagre", "--omit-version", "input.d2", "env.svg"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(root.join("env.svg")).unwrap(), expected);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn links_distinguish_dotted_board_names_from_board_paths() {
    // v0.10.0 d2cli/main.go boardLinkID and relink quote each literal name.
    let root = std::env::temp_dir().join(format!("d2-link-collide-{}", std::process::id()));
    for (index, layers) in [
        r#"{"x.layers.y": {a}; x: {layers: {y: {b}}}}"#,
        r#"{x: {layers: {y: {b}}}; "x.layers.y": {a}}"#,
    ]
    .into_iter()
    .enumerate()
    {
        let work = root.join(index.to_string());
        fs::create_dir_all(&work).unwrap();
        fs::write(
            work.join("input.d2"),
            format!(
                "z: {{link: root.layers.x.layers.y}}\nq: {{link: root.layers.\"x.layers.y\"}}\nlayers: {layers}\n"
            ),
        )
        .unwrap();
        let result = render(&work, &[], "out.svg");
        assert!(result.status.success(), "{result:?}");
        let index_svg = fs::read_to_string(work.join("out/index.svg")).unwrap();
        assert!(index_svg.contains("href=\"x/y.svg\""), "{layers}");
        assert!(index_svg.contains("href=\"x.layers.y.svg\""), "{layers}");
    }
    fs::remove_dir_all(root).unwrap();
}

fn render_env(directory: &Path, env: &[(&str, &str)], flags: &[&str], output: &str) -> Vec<u8> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
    command.current_dir(directory);
    for name in ["D2_SKETCH", "D2_ANIMATE_INTERVAL", "D2_CENTER"] {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    let result = command
        .args(["--layout=dagre", "--omit-version"])
        .args(flags)
        .args(["input.d2", output])
        .output()
        .unwrap();
    assert!(result.status.success(), "{env:?} {flags:?}: {result:?}");
    fs::read(directory.join(output)).unwrap()
}

#[test]
fn explicit_and_environment_sketch_values_precede_source_config() {
    // main.go keeps sketchFlag when D2_SKETCH is non-empty or the flag was
    // set; d2lib applyConfigs only fills a nil Sketch. xmain.getEnv treats an
    // empty value as unset.
    let root = std::env::temp_dir().join(format!("d2-sketch-order-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("input.d2"), "a -> b\n").unwrap();
    let plain = render_env(&root, &[], &[], "plain.svg");
    let sketched = render_env(&root, &[], &["--sketch"], "sketched.svg");
    assert_ne!(plain, sketched);
    fs::write(
        root.join("input.d2"),
        "vars: {d2-config: {sketch: true}}\na -> b\n",
    )
    .unwrap();
    let configured_plain = render_env(&root, &[], &["--sketch=false"], "flag.svg");
    assert_eq!(
        configured_plain,
        render_env(&root, &[("D2_SKETCH", "false")], &[], "env.svg")
    );
    assert_eq!(
        configured_plain,
        render_env(
            &root,
            &[("D2_SKETCH", "true")],
            &["--sketch=false"],
            "both.svg"
        )
    );
    assert_ne!(configured_plain, render_env(&root, &[], &[], "config.svg"));
    assert_eq!(
        render_env(&root, &[("D2_SKETCH", "")], &[], "empty.svg"),
        render_env(&root, &[], &[], "config2.svg")
    );
    // A zero D2_ANIMATE_INTERVAL is the Int64 default: no animation.
    fs::write(root.join("input.d2"), "a\nsteps: {one: {b}}\n").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(&root)
        .env("D2_ANIMATE_INTERVAL", "0")
        .args(["--layout=dagre", "input.d2", "steps.svg"])
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    assert!(root.join("steps/one.svg").is_file());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn paged_exports_resolve_dotted_board_links() {
    // v0.10.0 d2cli/paged.go indexPagedBoards uses boardLinkID, including
    // literal dots in quoted names (TestPagedLinksToDottedBoardName).
    let root = std::env::temp_dir().join(format!("d2-paged-dup-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("input.d2"),
        "a.link: layers.\"x.layers.y\"\nlayers: {\"x.layers.y\": {a}; x: {layers: {y: {b}}}}\n",
    )
    .unwrap();
    for (output, signature) in [("out.pdf", &b"%PDF"[..]), ("out.pptx", &b"PK"[..])] {
        let result = render(&root, &[], output);
        assert!(result.status.success(), "{result:?}");
        let bytes = fs::read(root.join(output)).unwrap();
        assert!(bytes.starts_with(signature));
    }
    fs::remove_dir_all(root).unwrap();
}

fn run_animation(flags: &[&str], input: &str, output: &str, stdin: Option<&str>) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=dagre", "--animate-interval=500", "--pad=20"])
        .args(flags)
        .args([input, output])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(source) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}

#[test]
fn animated_document_from_stdin_writes_one_svg_to_stdout() {
    // v0.10.0 d2cli/main.go renders frames in memory, then writes the wrapper
    // through writeWithStatus. There is no multi-file output in this path.
    let output = run_animation(&[], "-", "-", Some("a -> b\nlayers: {one: {c -> d}}"));
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.starts_with("<?xml"));
    assert!(svg.contains("d2Version=\"v0.10.1\""));
    assert_eq!(svg.matches("animation: d2Transition-").count(), 2);

    let empty = run_animation(&[], "-", "-", Some("layers: {one: {}}"));
    assert!(empty.status.success(), "{empty:?}");
    assert!(empty.stdout.is_empty());
}

#[test]
fn stopped_connection_icon_finishes_its_trip_on_the_next_step() {
    // d2animate/icon_timeline.go transfers the live icon with its original
    // 750 ms transit. The next step stops launching icons after 500 ms.
    let source = "a -> b: {icon.shape: circle; icon.style.animated: 750ms}\n\
                  steps.stop: {(a -> b)[0].icon.style.animated: 0/s}";
    let output = run_animation(&[], "-", "-", Some(source));
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert_eq!(svg.matches(r#"class="d2-icon-tour-clock""#).count(), 2);
    assert!(svg.contains("--d2-icon-film-ms:1000ms;--d2-icon-start:0.5;"));
    assert!(svg.contains(r#"style="--d2-icon-origin:-0.5;--d2-icon-transit:0.75""#));
    assert_eq!(svg.matches("--d2-icon-phase:mod(").count(), 1);
}

#[test]
fn grid_step_keeps_fractional_shape_translation() {
    // d2lib/grid_motion.go keeps the movement between the integer anchors
    // and d2svg/d2svg.go applies it to the cell's group.
    let source = "vars.d2-config.animate-duration: 120ms\n\
                  pool: {grid-rows: 1; a: {width: 100; height: 50}; b: {width: 50; height: 50}}\n\
                  steps.shift: {pool.a.width: 50; pool.b.width: 100}";
    let output = run_animation(&[], "-", "-", Some(source));
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains(r#"<g class="cG9vbC5i" transform="translate(-0.390625 0)">"#));
}

#[cfg(feature = "oracle-fixtures")]
#[test]
fn animated_destination_matches_upstream_cli_exit_status() {
    let cases: Vec<serde_json::Value> = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
        "tests/fixtures/animation-io-source-v090.json"
    ))
    .unwrap();
    assert_eq!(cases.len(), 6);
    let root = std::env::temp_dir().join(format!("d2-animation-io-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    for case in cases {
        let source = case["input"].as_str().unwrap();
        let path = root.join("input.d2");
        let output_path = root.join("output.svg");
        std::fs::write(&path, source).unwrap();
        let input = if case["stdin"] == true {
            "-"
        } else {
            path.to_str().unwrap()
        };
        let output = if case["stdout"] == true {
            "-"
        } else {
            output_path.to_str().unwrap()
        };
        let target = case["target"]
            .as_str()
            .map(|target| format!("--target={target}"));
        let flags: Vec<_> = target.as_deref().into_iter().collect();
        let result = run_animation(&flags, input, output, (input == "-").then_some(source));
        assert_eq!(
            result.status.code().map(i64::from),
            case["expected_exit"].as_i64(),
            "{}: {result:?}",
            case["name"]
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn authored_animation_timing_and_overrides_reach_svg_playback() {
    // v0.10.1 d2target.TweenFrameCount samples 80ms at five points, including 60%.
    let source =
        br#"vars: {charge: 100%; d2-config: {animate-duration: 80ms; animate-interval: 100ms}}
bar: "${charge}"
steps: {empty: {vars: {charge: 0%}}}"#;
    for (environment, flags, timing, sampled) in [
        (None, None, 200, true),
        (Some("160"), None, 260, true),
        (Some("0"), Some("--animate-duration=80"), 200, true),
        (Some("160"), Some("--animate-duration=0"), 200, false),
        (Some("0"), None, 200, false),
        (None, Some("--target=steps.empty"), 100, false),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
        command
            .env_remove("D2_ANIMATE_INTERVAL")
            .env_remove("D2_ANIMATE_DURATION");
        if let Some(duration) = environment {
            command.env("D2_ANIMATE_DURATION", duration);
        }
        let mut child = command
            .args(["--layout=dagre", "--stdout-format=svg"])
            .args(flags)
            .args(["-", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(source).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let svg = String::from_utf8(output.stdout).unwrap();
        assert!(svg.contains(&format!("{timing}ms steps(1,end) infinite")));
        assert_eq!(svg.contains(">60%</text>"), sampled);
    }
}

#[test]
fn sampled_stroke_width_retains_fractional_precision() {
    // d2ir/tween.go setTweenValue and d2compiler.compileStyleFieldInit.
    let result = run_animation(
        &[],
        "-",
        "-",
        Some(
            "vars: {d2-config: {animate-duration: 80ms}}\nnode.style.stroke-width: 1\nsteps: {thicken: {node.style.stroke-width: 2}}",
        ),
    );
    assert!(result.status.success(), "{result:?}");
    let svg = String::from_utf8(result.stdout).unwrap();
    // At the third of five samples, v0.10.1 emits 1.4px in its motion track.
    assert!(svg.contains("stroke-width:1.4;") || svg.contains("stroke-width:1.4px"));
}

#[test]
fn quoted_variable_stroke_width_keeps_its_sample_residual() {
    // d2ir compile.go: a quoted string that is exactly one substitution
    // copies the variable's TweenOffset (d2lib TestCompileFractionalStrokeWidths).
    let result = run_animation(
        &[],
        "-",
        "-",
        Some(
            "vars: {n: 0; d2-config: {animate-duration: 80ms}}\nclasses: {route: {style.stroke-width: \"${n}\"}}\na: {class: route}\nsteps: {grow: {vars: {n: 1}}}",
        ),
    );
    assert!(result.status.success(), "{result:?}");
    let svg = String::from_utf8(result.stdout).unwrap();
    assert!(svg.contains("stroke-width:0.4;"));
}

#[test]
fn animated_svg_places_progress_below_the_scaled_artwork() {
    // v0.10.1 d2animate.TestSVGProgressHeightAtExportSize and TestSVGProgressColor.
    let source =
        "a: \"\" {width: 60; height: 40; style.fill: red}\nsteps: {next: {a.style.fill: blue}}";
    let output = run_animation(
        &[
            "--pad=0",
            "--scale=1.26",
            "--center",
            "--animate-progress-color=lime",
        ],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains(r#"viewBox="0 0 79 63" width="79" height="63""#));
    assert!(svg.contains(r#"width="79" height="53" viewBox="-1 -1 62 42" preserveAspectRatio="xMidYMid meet" data-d2-animation="d2-"#));
    assert!(svg.contains(r#"d="M0 53h38v18H0zM42 53h37v18H42z""#));
    assert!(svg.contains(r#"style="fill:lime;animation:d2Progress-"#));
}

#[test]
fn animated_svg_linked_subtree_selects_the_authored_step_and_its_footer() {
    // v0.10.1 d2animate.TestCompiledLinkedLayersZeroZoomWithStepsAndMultiHop.
    let source = r##"home
layers."top.level": {
    style.fill: "#fff"
    portal: {link: layers.detail.steps.next}
    outside: {link: root}
    layers.detail: {
        style.fill: "#111"
        item
        steps.next: {extra; style.fill: "#fff"}
    }
}
"##;
    let output = run_animation(
        &[r#"--target=layers."top.level".*"#, "--animate-duration=0"],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    let (_, art) = svg.split_once(r#"data-d2-animation=""#).unwrap();
    let (hash, _) = art.split_once('"').unwrap();
    let link = format!("d2-layer-link-{hash}-0");
    assert!(svg.contains(&format!(r##"href="#{link}" xlink:href="#{link}""##)));
    assert!(svg.contains(r#"href="root" xlink:href="root""#));
    let target = format!("#{link}:target~*>.d2-layer-{hash}-1");
    assert!(svg.contains(&format!(
        "{target}>g{{animation:var(--d2-slot) -500ms infinite;animation-play-state:var(--d2-step-play,running)}}"
    )));
    assert!(svg.contains(&format!(
        "--d2-slot:d2LayerStep-{hash}-2 1000ms steps(1,end);"
    )));
    assert!(svg.contains(&format!(r#"<filter id="d2-ink-{hash}-"#)));
}

#[test]
fn animated_svg_linked_camera_extends_outgoing_slots() {
    // v0.10.1 d2animate.TestLayerZoomPlayback and TestCompiledLinkedLayersZeroAndPositiveZoom.
    let source = r##"vars.d2-config.animate-duration: 400ms
style.fill: "#fff"
a: {link: layers.detail}
layers.detail: {
    style.fill: "#111"
    b: {link: root}
}
"##;
    for (duration, viewport, total, cameras) in [
        ("400", "0 0 72 85", 800, 4),
        ("40", "0 0 72 85", 400, 4),
        ("0", "-1 -18 72 85", 400, 0),
    ] {
        let flag = format!("--animate-duration={duration}");
        let output = run_animation(
            &["--animate-interval=200", "--pad=0", &flag],
            "-",
            "-",
            Some(source),
        );
        assert!(output.status.success(), "{output:?}");
        let svg = String::from_utf8(output.stdout).unwrap();
        assert!(svg.contains(&format!(
            r#"class="d2-svg" width="72" height="85" viewBox="{viewport}""#
        )));
        assert!(svg.contains(&format!(" {total}ms steps(1,end) infinite")));
        assert!(svg.contains(&format!(" {total}ms linear infinite")));
        assert_eq!(svg.matches("@keyframes d2-click-").count(), cameras);
        assert_eq!(svg.contains("steps(1,jump-end)!important"), cameras > 0);
        assert_eq!(svg.contains(r#"<filter id="d2-ink-"#), cameras > 0);
    }
}

#[test]
fn animated_svg_linked_camera_pulls_back_through_ancestors() {
    // v0.10.1 d2animate.PullbackPoses and writeClickZooms.
    let source = r##"vars.d2-config.animate-duration: 401ms
style.fill: "#fff"
a: { link: layers.middle; width: 40; height: 25 }
extra
layers.middle: {
    style.fill: "#111"
    b: { link: layers.leaf; width: 30; height: 40 }
    detail
    layers.leaf: {
        c: { link: root }
        more
        style.fill: "#eee"
    }
}
"##;
    let output = run_animation(
        &["--animate-interval=200", "--pad=0"],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains("1453ms steps(1,end) infinite"));
    assert_eq!(svg.matches("@keyframes d2-click-").count(), 7);
    assert!(svg.contains("var(--d2-click-time,651ms) linear both"));
    assert!(svg.contains("50%{transform:matrix(1,0,0,1,0,0);opacity:0.55;filter:blur(1.2px);"));
    assert!(svg.contains("56.25%{transform:matrix(3.328668,0,0,3.328668,-25.697553,-98.968392);"));
}

#[test]
fn animated_svg_tween_links_target_authored_boards() {
    // Go validates the sample against its authored board, and link
    // destinations always resolve to exact poses.
    let source = r#"vars.d2-config.animate-duration: 101ms
a: "" {width: 60; height: 40; link: steps.next; style.fill: red}
steps: {next: {a: {link: root; style.fill: blue}}}
"#;
    let output = run_animation(
        &["--animate-interval=200", "--pad=0"],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    let (_, art) = svg.split_once(r#"data-d2-animation=""#).unwrap();
    let (hash, _) = art.split_once('"').unwrap();
    assert_eq!(svg.matches(" href=\"#d2-layer-link-").count(), 9);
    let select = |id, frame| {
        format!("#d2-layer-link-{hash}-{id}:target~*>#d2-frame-{hash}-{frame}{{opacity:1")
    };
    assert!(svg.contains(&select(0, 8)));
    for i in 1..=8 {
        assert!(svg.contains(&select(i, 0)));
    }
}

#[test]
fn animated_svg_compacts_paint_tracks_across_board_changes() {
    // Go v0.10.1 d2animate/partial_motion.go: use a local clock for each
    // compatible run and keep the authored replacement as its own hold.
    let source = r#"vars.d2-config.animate-duration: 101ms
a: "" {width: 60; height: 40; style.fill: red}
style.fill: transparent
steps: {
    blue: {a.style.fill: blue}
    swap: {a: null; b: "" {width: 60; height: 40; style.fill: lime}}
    black: {b.style.fill: black}
}"#;
    let result = run_animation(
        &["--animate-interval=200", "--pad=0"],
        "-",
        "-",
        Some(source),
    );
    assert!(result.status.success(), "{result:?}");
    let svg = String::from_utf8(result.stdout).unwrap();
    let (_, root) = svg.split_once("data-d2-animation=\"").unwrap();
    let (hash, _) = root.split_once('"').unwrap();
    let first = format!("d2Motion-{hash}-step1-1-2");
    assert!(svg.contains(&format!(
        "@keyframes {first}-still{{25%{{fill:#ff0000}}37.625%{{fill:#0000ff}}100%{{fill:#0000ff}}}}"
    )));
    assert!(svg.contains("26.803571428%{fill:#db0024}"));
    assert!(svg.contains(&format!(
        "@keyframes d2MotionBoard-{hash}-9{{0%{{opacity:0}}50%{{opacity:1}}75%,100%{{opacity:0}}}}"
    )));
    assert!(svg.contains(&format!(
        "animation:d2MotionStep-{hash}-10 800ms steps(1,end) infinite"
    )));
    assert!(!svg.contains(&format!("@keyframes d2Transition-{hash}-")));
}

#[test]
fn sketch_svg_preserves_fractional_display_ticks_after_ink_sampling() {
    // v0.10.1 d2lib/grid_steps.go keeps seven uniform samples for 101 ms.
    let source = r#"vars.d2-config.animate-duration: 101ms
a: "" {width: 60; height: 40; style.fill: red}
steps: {next: {a.style.fill: blue}}"#;
    let output = run_animation(
        &["--animate-interval=200", "--pad=0", "--sketch"],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    assert_eq!(svg.matches("400ms steps(1,end) infinite").count(), 9);
    assert!(svg.contains("53.607142857%{clip-path:none}"));
    assert!(svg.contains("75.25%{clip-path:none}"));
}

#[test]
fn animated_svg_eases_dimensions_while_paint_follows_the_display_clock() {
    // v0.10.1 d2ir/tween_style.go uses cubic travel for shape geometry.
    let source = r#"vars.d2-config.animate-duration: 100ms
a: "" {width: 80; height: 60; style: {fill: red; stroke-width: 0}}
steps: {grow: {a: {width: 296; height: 114; style.fill: blue}}}"#;
    let output = run_animation(
        &["--animate-interval=200", "--pad=0"],
        "-",
        "-",
        Some(source),
    );
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    for (width, height, fill) in [(84, 61, "#d5002b"), (264, 106, "#5500aa")] {
        assert!(svg.split("<rect ").any(|part| {
            part.split_once('>').is_some_and(|(rect, _)| {
                rect.contains(&format!(r#"width="{width}" height="{height}""#))
                    && rect.contains(&format!(r#"fill="{fill}""#))
            })
        }));
    }
}

#[test]
fn selected_import_keeps_module_bindings_in_plain_and_markdown_samples() {
    // Pinned d2ir/tween_test.go TestTweenSelectedImportKeepsLexicalBindings.
    let root = std::env::temp_dir().join(format!("d2-animation-import-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("input.d2"),
        r#"vars: {unit: volts; d2-config: {animate-interval: 1s; animate-duration: 80ms}}
layers: {sensor: @module.layers.panel}"#,
    )
    .unwrap();
    fs::write(
        root.join("module.d2"),
        r#"vars: {unit: watts}
layers: {panel: {
  vars: {p: 0}
  meter: "Reading ${p} ${unit}"
  steps: {load: {
    vars: {p: 4; reading: ${p}}
    note: |md Reading ${reading} ${unit} |
    group: {vars.unit: kW; note: |md ${reading} ${unit} |}
  }}
}}"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(&root)
        .env_remove("D2_ANIMATE_INTERVAL")
        .env_remove("D2_ANIMATE_DURATION")
        .args([
            "--layout=dagre",
            "--target=layers.sensor.*",
            "--stdout-format=svg",
            "input.d2",
            "-",
        ])
        .output()
        .unwrap();
    fs::remove_dir_all(root).unwrap();
    assert!(output.status.success(), "{output:?}");
    let svg = String::from_utf8(output.stdout).unwrap();
    for value in [0, 2, 4] {
        assert!(
            svg.matches(&format!(">Reading {value} watts</text>"))
                .count()
                >= 2
        );
        assert!(svg.contains(&format!(">{value} kW</text>")));
    }
}
