// SPDX-License-Identifier: MPL-2.0
use std::{fs, path::Path, process::Command};

// Upstream 816c893b6, e2etests-cli/import_from_another_directory;
// nested traversal also exercises the owning file's path at each import hop.
fn check_imports(nested: bool) {
    let root = std::env::temp_dir().join(format!(
        "d2-rs-native-imports-{}-{nested}",
        std::process::id()
    ));
    fs::create_dir_all(root.join("gallery/sub")).unwrap();
    let source = "tower -> receiver";
    fs::write(root.join("reference.d2"), source).unwrap();
    fs::write(root.join("tideglass.d2"), "unrelated").unwrap();
    fs::write(root.join("gallery/radio.d2"), "...@tideglass").unwrap();
    fs::write(
        root.join("gallery/tideglass.d2"),
        if nested { "...@sub/relay" } else { source },
    )
    .unwrap();
    fs::write(root.join("gallery/sub/relay.d2"), "...@../signal").unwrap();
    fs::write(root.join("gallery/signal.d2"), source).unwrap();
    let render = |input: &Path, output: &str| {
        let result = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .current_dir(&root)
            .arg("--scale=.2")
            .arg(input)
            .arg(output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        fs::read(root.join(output)).unwrap()
    };
    let expected = render(Path::new("reference.d2"), "reference.gif");
    assert!(expected.starts_with(b"GIF89a"));
    for input in [
        Path::new("gallery/radio.d2").to_path_buf(),
        root.join("gallery/radio.d2"),
    ] {
        assert_eq!(render(&input, "radio.gif"), expected, "{}", input.display());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn imports_beside_the_importing_file() {
    check_imports(false);
}

#[test]
fn nested_imports_beside_each_importing_file() {
    check_imports(true);
}

#[test]
fn local_file_policy_applies_to_imports_and_images() {
    // e2etests-cli TestE2E allow_local_files_false_import and
    // allow_local_files_false_icon, plus the native raster resolver.
    let root = std::env::temp_dir().join(format!("d2-local-files-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("import.d2"), "x: @x").unwrap();
    fs::write(root.join("x.d2"), "shape: circle").unwrap();
    fs::write(root.join("icon.d2"), "x: { icon: ./secret.svg }").unwrap();
    fs::write(
        root.join("secret.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><desc>local-secret</desc></svg>"#,
    )
    .unwrap();
    let run = |value: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .current_dir(&root)
            .env("D2_ALLOW_LOCAL_FILES", value)
            .args(args)
            .output()
            .unwrap()
    };
    for (input, output) in [
        ("import.d2", "-"),
        ("icon.d2", "icon.svg"),
        ("icon.d2", "icon.png"),
    ] {
        let result = run("true", &["--allow-local-files=false", input, output]);
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("local-file access is disabled"));
    }
    let svg = fs::read_to_string(root.join("icon.svg")).unwrap();
    assert!(!svg.contains("data:image/svg+xml"));
    assert!(!fs::exists(root.join("icon.png")).unwrap());
    let denied = run("false", &["import.d2", "-"]);
    assert_eq!(denied.status.code(), Some(1), "{denied:?}");
    assert!(String::from_utf8_lossy(&denied.stderr).contains("local-file access is disabled"));
    let allowed = run("false", &["--allow-local-files", "import.d2", "-"]);
    assert!(allowed.status.success(), "{allowed:?}");
    fs::remove_dir_all(root).unwrap();
}
