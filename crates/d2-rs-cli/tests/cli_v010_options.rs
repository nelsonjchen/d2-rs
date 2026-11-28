// SPDX-License-Identifier: MPL-2.0
//! d2cli v0.10.0 option contracts: ELK layout flags (layout_elk.go), source
//! scale and appendix settings (main.go:351-356, 581-587), output parent
//! creation (main.go:1126) and target validation (main.go:435-451).
use std::{fs, path::PathBuf, process::Command};

fn workspace(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("d2-v010-options-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

fn d2(root: &PathBuf, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .current_dir(root)
        .env_remove("SCALE")
        .env_remove("D2_FORCE_APPENDIX")
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn elk_layout_flags_are_registered_validated_and_forwarded() {
    let root = workspace("elk");
    fs::write(root.join("in.d2"), "a -> b\nb -> c\na -> c\n").unwrap();
    let help = d2(&root, &["layout", "elk"]);
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(
        help.contains("using the flag name without \"--\" (for example, elk-mergeEdges: true).")
    );
    assert!(help.contains("--elk-mergeEdges "), "{help}");
    assert!(
        help.contains("(default \"fruchterman_reingold\")"),
        "{help}"
    );

    // elkBoolValue lower-cases before strconv.ParseBool.
    let merged = d2(
        &root,
        &["-l", "elk", "--elk-mergeEdges=TrUe", "in.d2", "merged.svg"],
    );
    assert!(merged.status.success(), "{merged:?}");
    let plain = d2(&root, &["-l", "elk", "in.d2", "plain.svg"]);
    assert!(plain.status.success(), "{plain:?}");
    assert_ne!(
        fs::read(root.join("merged.svg")).unwrap(),
        fs::read(root.join("plain.svg")).unwrap()
    );

    // A rejected value is a usage error only once ELK is resolved.
    let rejected = d2(
        &root,
        &["-l", "elk", "--elk-edgeRouting=bogus", "in.d2", "o.svg"],
    );
    assert_eq!(
        String::from_utf8(rejected.stderr).unwrap(),
        "err: failed to compile in.d2: bad usage: elk-edgeRouting=\"bogus\": expected orthogonal or polyline\nerr: Run with --help to see usage.\n"
    );
    assert!(
        d2(&root, &["--elk-edgeRouting=bogus", "in.d2", "dagre.svg"])
            .status
            .success()
    );
    let parse = d2(
        &root,
        &["-l", "elk", "--elk-nodeNode=abc", "in.d2", "o.svg"],
    );
    assert!(
        String::from_utf8(parse.stderr)
            .unwrap()
            .contains("invalid argument \"abc\" for \"--elk-nodeNode\" flag: must be a number")
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn source_scale_and_appendix_apply_unless_a_flag_or_environment_sets_them() {
    let root = workspace("config");
    fs::write(
        root.join("in.d2"),
        "vars: {d2-config: {scale: 0.5; force-appendix: true}}\na -> b\na.tooltip: t\n",
    )
    .unwrap();
    let svg = |args: &[&str]| {
        let output = d2(&root, &[args, &["in.d2", "o.svg"]].concat());
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(fs::read(root.join("o.svg")).unwrap()).unwrap()
    };
    let configured = svg(&[]);
    assert!(configured.contains(r#"viewBox="0 0 272 573" width="136" height="287""#));
    // An explicit nonpositive scale keeps the automatic sentinel.
    let automatic = svg(&["--scale=-1"]);
    assert!(automatic.contains(r#"viewBox="0 0 272 573"><svg"#));
    // The source appendix adds the tooltip entry; the flag overrides it.
    let without = svg(&["--force-appendix=false"]);
    assert!(configured.len() > without.len());
    assert_eq!(svg(&["--force-appendix=true"]), configured);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn output_parents_are_created_and_targets_validated_before_reading_input() {
    let root = workspace("output");
    fs::write(root.join("in.d2"), "a -> b\n").unwrap();
    let nested = d2(&root, &["in.d2", "d/e/o.svg"]);
    assert!(nested.status.success(), "{nested:?}");
    assert!(root.join("d/e/o.svg").is_file());
    // os.MkdirAll's ENOTDIR text is the POSIX errno message.
    #[cfg(unix)]
    {
        let blocked = d2(&root, &["in.d2", "in.d2/o.svg"]);
        let blocked = String::from_utf8(blocked.stderr).unwrap();
        assert!(
            blocked.starts_with("err: failed to compile in.d2: mkdir "),
            "{blocked}"
        );
        assert!(blocked.ends_with("/in.d2: not a directory\n"), "{blocked}");
    }
    let target = d2(
        &root,
        &["--target", "layers.x; wrong", "missing.d2", "o.svg"],
    );
    assert_eq!(
        String::from_utf8(target.stderr).unwrap(),
        "err: bad usage: invalid target: layers.x; wrong\nerr: Run with --help to see usage.\n"
    );
    fs::remove_dir_all(root).unwrap();
}
