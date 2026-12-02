// SPDX-License-Identifier: MPL-2.0
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn d2(directory: &Path, env: &[(&str, &str)], args: &[&str]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
    command.current_dir(directory);
    for name in ["D2_SKETCH", "D2_THEME", "D2_ISOMETRIC", "D2_RS_NO_BROWSER"] {
        command.env_remove(name);
    }
    command.env("BROWSER", "0");
    for (name, value) in env {
        command.env(name, value);
    }
    command.args(args).output().unwrap()
}

#[test]
fn svg_fits_local_images_and_leaves_unbundled_remote_images_to_the_viewer() {
    // d2svg/shape_image.go: size-known images use a clipped SVG viewport.
    // With remote bundling disabled the source remains a browser image.
    let root = std::env::temp_dir().join(format!("d2-svg-fit-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(
        root.join("art.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"/>"#,
    )
    .unwrap();
    fs::write(
        root.join("input.d2"),
        r#"
local: {shape: image {src: ./art.svg; fit: cover; position: bottom-right}; width: 24; height: 24}
remote: {shape: image {src: "https://example.invalid/photo.svg?a=1&b=2"; fit: none; position: top-left}}
"#,
    ).unwrap();
    let result = d2(
        &root,
        &[],
        &["--bundle=false", "--layout=dagre", "input.d2", "-"],
    );
    fs::remove_dir_all(&root).unwrap();
    assert!(result.status.success(), "{result:?}");
    let svg = String::from_utf8(result.stdout).unwrap();
    assert!(svg.contains("overflow=\"hidden\"><image href=\"data:image/svg+xml"));
    assert!(svg.contains("transform=\"matrix(3 0 0 3 -12 0)\""));
    assert!(svg.contains(
        r#"<img data-d2-image-fit="" src="https://example.invalid/photo.svg?a=1&amp;b=2""#
    ));
    assert!(svg.contains("object-fit:none;object-position:0% 0%"));
}

#[test]
fn play_reads_theme_and_sketch_from_flags_or_environment() {
    // d2cli/play.go: GetInt64("theme")/GetBool("sketch") see explicit flags
    // first, then xmain's environment defaults; source config is not read.
    // The URL uses lib/urlenc.Encode and is logged at info level.
    let root = std::env::temp_dir().join(format!("d2-play-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("input.d2"), "a -> b\n").unwrap();
    let url = |sketch: u8, theme: i64| {
        format!(
            "info: opening playground: https://play.d2lang.com/?script=SlTQtVNI4gIMAA==&sketch={sketch}&theme={theme}&\n"
        )
    };
    for (env, args, expected) in [
        (&[][..], &["play", "input.d2"][..], url(0, 0)),
        (&[], &["--sketch", "play", "input.d2"], url(1, 0)),
        (&[], &["play", "-s", "-t", "3", "input.d2"], url(1, 3)),
        (&[], &["play", "-t", "Terminal", "input.d2"], url(0, 300)),
        (&[], &["play", "--theme=0454", "input.d2"], url(0, 300)),
        (
            &[("D2_SKETCH", "true"), ("D2_THEME", "4")],
            &["play", "input.d2"],
            url(1, 4),
        ),
        (&[("D2_THEME", "0300")], &["play", "input.d2"], url(0, 300)),
        (
            &[("D2_SKETCH", "true")],
            &["--sketch=false", "play", "input.d2"],
            url(0, 0),
        ),
        (
            &[],
            &["--pad=5", "--layout=elk", "play", "input.d2"],
            url(0, 0),
        ),
    ] {
        let result = d2(&root, env, args);
        assert!(result.status.success(), "{args:?}: {result:?}");
        assert_eq!(
            String::from_utf8(result.stderr).unwrap(),
            expected,
            "{args:?}"
        );
    }
    let result = d2(&root, &[], &["--isometric", "play", "input.d2"]);
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("failed to parse flags: unknown flag: --isometric")
    );
    // xbrowser.Open runs `sh -sc '<BROWSER> "$1"'`; a failure only warns.
    // A function keeps the URL argument away from `exit`: bash (macOS's sh)
    // rejects `exit 3 <url>` as too many arguments, dash ignores the extra.
    let result = d2(
        &root,
        &[("BROWSER", "fail() { exit 3; }; fail")],
        &["play", "input.d2"],
    );
    assert!(result.status.success(), "{result:?}");
    let stderr = String::from_utf8(result.stderr).unwrap();
    assert!(stderr.contains("warn: failed to open browser to https://play.d2lang.com/"));
    assert!(stderr.ends_with("(out: \"\"): exit status 3\n"), "{stderr}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn subcommands_dispatch_on_the_first_positional_after_flags() {
    // d2cli.Run switches on ms.Opts.Flags.Arg(0) after pflag removed flags.
    let root = std::env::temp_dir().join(format!("d2-subcommand-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("input.d2"), "a -> b\n").unwrap();
    for args in [
        &["--sketch", "validate", "input.d2"][..],
        &["--pad=5", "fmt", "input.d2"],
        &["--theme=3", "themes"],
        &["-s", "layout", "elk"],
        &["layout", "--sketch", "elk"],
        &["--center", "version"],
    ] {
        let result = d2(&root, &[], args);
        assert!(result.status.success(), "{args:?}: {result:?}");
    }
    let plain = d2(&root, &[], &["layout", "elk"]).stdout;
    assert_eq!(d2(&root, &[], &["--sketch", "layout", "elk"]).stdout, plain);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_stdout_keeps_unchanged_input_and_check_uses_environment() {
    // d2cli/fmt.go always writes formatted stdin outside check or diff mode.
    for (args, input, expected_status, stdout) in [
        (&["fmt", "-"][..], "a -> b\n", 0, &b"a -> b\n"[..]),
        (
            &["fmt", "-"][..],
            "a->b\n",
            1,
            &b"\x1b[2m1970-01-01T00:00:00Z\x1b[0m \x1b[33mWARN \x1b[0m -\n"[..],
        ),
        (
            &["fmt", "--check=false", "-"][..],
            "a->b\n",
            0,
            &b"a -> b\n"[..],
        ),
    ] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_d2-rs"));
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("SOURCE_DATE_EPOCH", "0")
            .env_remove("D2_CHECK");
        if input == "a->b\n" {
            command.env("D2_CHECK", "1");
        }
        let mut child = command.spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(expected_status), "{result:?}");
        assert_eq!(result.stdout, stdout, "{result:?}");
    }
}

#[test]
fn fmt_diff_preserves_files_and_reports_check_failure() {
    // D2 v0.10.0 d2cli/fmt.go emits one relative-path patch per changed input.
    let root = std::env::temp_dir().join(format!("d2-fmt-diff-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("first.d2"), b"a->b\n").unwrap();
    fs::write(root.join("second.d2"), b"c->d\n").unwrap();
    fs::write(root.join("unchanged.d2"), b"e -> f\n").unwrap();
    let expected = b"--- a/first.d2\n+++ b/first.d2\n@@ -1 +1 @@\n-a->b\n+a -> b\n\
                     --- a/second.d2\n+++ b/second.d2\n@@ -1 +1 @@\n-c->d\n+c -> d\n";
    // pflag v1.1.0 emits type-specific errors for scalar values.
    for (option, flag, reason) in [
        ("--diff=maybe", "--diff", "must be true or false"),
        ("--pad=maybe", "--pad", "must be an integer"),
        ("--scale=maybe", "--scale", "must be a number"),
    ] {
        let invalid = d2(&root, &[], &["fmt", option, "first.d2"]);
        assert_eq!(invalid.status.code(), Some(1));
        assert_eq!(
            String::from_utf8(invalid.stderr).unwrap(),
            format!(
                "err: bad usage: failed to parse flags: invalid argument \"maybe\" for \"{flag}\" flag: {reason}\nerr: Run with --help to see usage.\n"
            )
        );
        assert!(invalid.stdout.is_empty());
    }
    for (check, code, stderr) in [
        ("--check=false", 0, &b""[..]),
        (
            "--check",
            1,
            &b"err: found 2 unformatted files. Run d2 fmt to fix.\n"[..],
        ),
    ] {
        let result = d2(
            &root,
            &[],
            &[
                "fmt",
                "--diff",
                check,
                "first.d2",
                "unchanged.d2",
                "second.d2",
            ],
        );
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        assert_eq!(result.stdout, expected);
        assert_eq!(result.stderr, stderr);
        assert_eq!(fs::read(root.join("first.d2")).unwrap(), b"a->b\n");
        assert_eq!(fs::read(root.join("second.d2")).unwrap(), b"c->d\n");
        assert_eq!(fs::read(root.join("unchanged.d2")).unwrap(), b"e -> f\n");
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fmt_diff_marks_an_unterminated_stdin_line() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--diff", "fmt", "-"])
        .env_remove("D2_CHECK")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a->b").unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        result.stdout,
        b"--- a/stdin\n+++ b/stdin\n@@ -1 +1 @@\n-a->b\n\\ No newline at end of file\n+a -> b\n"
    );
    assert!(result.stderr.is_empty());
}

#[cfg(feature = "oracle-fixtures")]
#[test]
fn default_svg_output_is_byte_identical_to_upstream_golden() {
    // The v0.10.0 release emits the stamped sanity/basic/dagre/sketch.exp.svg
    // golden through the public CLI, including the XML and version attributes.
    let golden = d2_rs_testdata::oracle_fixture!("tests/fixtures/sanity-basic-dagre-v090.svg");
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=dagre", "--pad=0", "--bundle=false", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a -> b\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8(output.stdout).unwrap(), golden);
}
