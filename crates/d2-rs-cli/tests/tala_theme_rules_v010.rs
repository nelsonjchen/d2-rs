// SPDX-License-Identifier: MPL-2.0
//! TALA v0.10.0 reads the render theme's special rules (d2lib compileBoard
//! applies `renderOpts.ThemeID` before layout). `OuterContainerDoubleBorder`
//! and `C4` disable the post-selection step connector clearance
//! (step_connectors.go plainStepConnections) and the pinned-frame neighbor
//! pass; the `AllPaper` and `ContainerDots` fill patterns keep a transparent,
//! outline-free object painted (adapter.go hasFillPattern). The values are
//! the D2 v0.10.0 release CLI output for the same input at `--tala-seeds 1`.
use std::io::Write;
use std::process::{Command, Stdio};

/// The root viewBox and the `d` of every connection path.
fn render(source: &str, theme: u32) -> (String, Vec<String>) {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "--tala-seeds", "1", "--theme"])
        .arg(theme.to_string())
        .args(["-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    let document = roxmltree::Document::parse(&svg).unwrap();
    let view_box = document
        .root_element()
        .attribute("viewBox")
        .unwrap()
        .to_owned();
    let routes = document
        .descendants()
        .filter(|node| {
            node.has_tag_name("path")
                && node
                    .attribute("class")
                    .is_some_and(|class| class.starts_with("connection"))
        })
        .map(|node| node.attribute("d").unwrap().to_owned())
        .collect();
    (view_box, routes)
}

#[test]
fn double_border_and_c4_themes_keep_the_selected_step_connectors() {
    let source = "direction: right
A: First {shape: step; width: 120; height: 65}
B: \"Middle\" {shape: step; width: 120; height: 65; label.near: outside-right-center}
C: Last {shape: step; width: 120; height: 65}
A -> B -> C
";
    // The default theme slides the second connector clear of B's caption.
    assert_eq!(
        render(source, 0).1,
        ["M 121 32 L 270 32", "M 342 14 L 491 14"]
    );
    for (theme, view_box) in [(300, "0 0 802 292"), (303, "0 0 802 267")] {
        assert_eq!(
            render(source, theme),
            (
                view_box.to_owned(),
                vec![
                    "M 121 32 L 270 32".to_owned(),
                    "M 361 32 L 510 32".to_owned()
                ]
            ),
            "theme {theme}"
        );
    }
}

#[test]
fn paper_themes_paint_transparent_outline_free_steps() {
    // Unpainted, B keeps both transitions explicit; Origami's paper fill
    // paints it, so the three steps fuse into one row.
    let source = "A: {shape: step}
B: {shape: step; style.fill: \"linear-gradient(transparent, transparent)\"; style.stroke-width: 0}
C: {shape: step}
A -> B -> C
";
    assert_eq!(
        render(source, 0),
        (
            "0 0 298 707".to_owned(),
            vec![
                "M 48 103 L 48 199".to_owned(),
                "M 48 304 L 48 400".to_owned()
            ]
        )
    );
    assert_eq!(render(source, 302), ("0 0 416 303".to_owned(), vec![]));
    // An authored pattern replaces the theme rule.
    let none = source.replace(
        "style.stroke-width: 0}",
        "style.stroke-width: 0; style.fill-pattern: none}",
    );
    assert_eq!(render(&none, 302).1.len(), 2);
}

#[test]
fn double_border_themes_skip_the_pinned_frame_neighbor_pass() {
    let source = "Panel: Service {left: 200; top: 0; height: 400
  A: Intake {width: 90; height: 48}
  B: Audit {width: 90; height: 48}
  A -> B
}
Store: Partner {left: 500; top: 40; width: 90; height: 48}
";
    assert_eq!(
        render(source, 0),
        (
            "0 0 650 602".to_owned(),
            vec!["M 305 110 L 305 194".to_owned()]
        )
    );
    for (theme, view_box) in [(300, "0 0 663 602"), (302, "0 0 650 602")] {
        assert_eq!(
            render(source, theme),
            (view_box.to_owned(), vec!["M 352 84 L 436 84".to_owned()]),
            "theme {theme}"
        );
    }
}
