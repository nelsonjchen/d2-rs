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
    assert!(svg.contains("d2Version=\"v0.10.0\""));
    assert_eq!(svg.matches("animation: d2Transition-").count(), 2);

    let empty = run_animation(&[], "-", "-", Some("layers: {one: {}}"));
    assert!(empty.status.success(), "{empty:?}");
    assert!(empty.stdout.is_empty());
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
