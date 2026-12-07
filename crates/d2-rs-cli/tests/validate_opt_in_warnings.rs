// SPDX-License-Identifier: MPL-2.0
//! `d2 validate --warn` and `--max-warnings`: d2cli/validate.go with the
//! opt-in rules of d2compiler.EnableWarning. With graph errors only source
//! facts survive, minus findings overlapping an error
//! (d2compiler/warn_mixed_test.go).
use std::process::Command;

fn validate(name: &str, source: &str, flags: &[&str]) -> (i32, String, String) {
    let dir = std::env::temp_dir().join(format!("d2rs-opt-in-warn-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("in.d2"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(&dir)
        .arg("validate")
        .args(flags)
        .arg("in.d2")
        .env_remove("D2_LAYOUT")
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    (
        output.status.code().unwrap(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

#[test]
fn opt_in_rules_are_silent_until_requested() {
    let source = "nope*.style.fill: blue\na.style.fill: green\na.style.fill: yellow\n";
    let (code, stdout, stderr) = validate("silent", source, &[]);
    assert_eq!((code, stderr.as_str()), (0, ""));
    assert!(stdout.starts_with("Success! [") && stdout.ends_with("in.d2] is valid D2.\n"));

    let (code, stdout, stderr) = validate(
        "both",
        source,
        &["--warn=unmatched-glob", "--warn", "overwritten-style"],
    );
    assert_eq!(code, 0);
    assert!(stdout.ends_with("in.d2] is valid D2.\n"));
    // The location prefix is the absolute input path.
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines.len(), 2, "{stderr}");
    assert!(lines[0].starts_with("warn: ") && lines[0].ends_with(
        "in.d2:1:1: [unmatched-glob] The selector \"nope*\" did not match any shapes while compiling this diagram."
    ), "{stderr}");
    assert!(lines[1].ends_with(
        "in.d2:2:1: [overwritten-style] The next assignment at 3:1 replaces green with yellow. Remove the earlier assignment."
    ), "{stderr}");
}

#[test]
fn max_warnings_fails_on_opt_in_findings() {
    let source = "a.style.fill: green\na.style.fill: yellow\n";
    let (code, stdout, stderr) = validate(
        "limit",
        source,
        &["--warn=overwritten-style", "--max-warnings=0"],
    );
    assert_eq!(code, 1);
    assert_eq!(stdout, "");
    assert!(
        stderr.ends_with("err: warning count 1 exceeds --max-warnings 0\n"),
        "{stderr}"
    );
    let (code, stdout, _) = validate(
        "json",
        source,
        &["--warn=overwritten-style", "--max-warnings=1", "--json"],
    );
    assert_eq!(code, 0);
    let report: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["valid"], true);
    assert_eq!(report["warning_count"], 1);
    let diagnostic = &report["diagnostics"][0];
    assert_eq!(diagnostic["severity"], "warning");
    assert_eq!(diagnostic["code"], "overwritten-style");
    assert_eq!(
        (
            &diagnostic["line"],
            &diagnostic["column"],
            &diagnostic["end_line"],
            &diagnostic["end_column"]
        ),
        (
            &serde_json::json!(1),
            &serde_json::json!(1),
            &serde_json::json!(1),
            &serde_json::json!(20)
        )
    );
    assert_eq!(
        diagnostic["message"],
        "The next assignment at 2:1 replaces green with yellow. Remove the earlier assignment."
    );
    let (code, _, stderr) = validate(
        "json-limit",
        source,
        &["--warn=overwritten-style", "--max-warnings=0", "--json"],
    );
    assert_eq!(code, 1);
    assert!(
        stderr.ends_with("err: warning count 1 exceeds --max-warnings 0\n"),
        "{stderr}"
    );
}

#[test]
fn graph_errors_keep_only_independent_source_findings() {
    const CONTRADICTION: &str = "*: {&shape: oval; !&shape: oval; style.fill: gold}";
    const GRAPH_ERROR: &str = "bad.style.opacity: 7";
    const OVERWRITE: &str = "a.style.fill: red\na.style.fill: gold";
    let mixed = format!(
        "a.style.fill: red\na.style.fill: potato\n{OVERWRITE}\nb.style.fill: gold\nb.style.fill: potato"
    );
    let table: &[(String, &[&str])] = &[
        (
            format!("{GRAPH_ERROR}\n{CONTRADICTION}"),
            &["contradictory-glob-filters"],
        ),
        (
            format!("{OVERWRITE}\n{GRAPH_ERROR}"),
            &["overwritten-style"],
        ),
        ("a.style.fill: red\na.style.fill: potato".into(), &[]),
        (
            mixed,
            &[
                "overwritten-style",
                "overwritten-style",
                "overwritten-style",
            ],
        ),
        (format!("unused*.style.fill: blue\n{GRAPH_ERROR}"), &[]),
        (format!("{OVERWRITE}\nmissing: ${{absent}}"), &[]),
    ];
    for (index, (source, want)) in table.iter().enumerate() {
        let (code, _, stderr) = validate(
            &format!("mixed{index}"),
            source,
            &["--warn=unmatched-glob", "--warn=overwritten-style"],
        );
        assert_eq!(code, 1, "{source}");
        let got: Vec<_> = stderr
            .lines()
            .filter(|line| line.starts_with("warn: "))
            .map(|line| line.split(['[', ']']).nth(1).unwrap())
            .collect();
        assert_eq!(&got, want, "{source}: {stderr}");
    }
}
