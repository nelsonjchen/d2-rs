// SPDX-License-Identifier: MPL-2.0
//! TALA v0.10.0 step-run identification (grouping/step_paths.go) and
//! post-selection connector clearance (step_connectors.go). A fused run
//! renders without connectors; every other transition stays explicit. The
//! connector counts mirror upstream's step_grouping_test.go, and the routes
//! are the D2 v0.10.0 release CLI output for the same input at
//! `--tala-seeds 1`.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str) -> String {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "--tala-seeds", "1", "-", "-"])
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
    String::from_utf8(output.stdout).unwrap()
}

/// `d` of every connection path.
fn routes(source: &str) -> Vec<String> {
    let svg = render_tala(source);
    let document = roxmltree::Document::parse(&svg).unwrap();
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("path")
                && node
                    .attribute("class")
                    .is_some_and(|class| class.starts_with("connection"))
        })
        .map(|node| node.attribute("d").unwrap().to_owned())
        .collect()
}

fn steps(widths: [u32; 3], extra: &str) -> String {
    let mut source = String::from("direction: right\n");
    for (name, width) in ["A", "B", "C"].iter().zip(widths) {
        source.push_str(&format!(
            "{name}: {{shape: step; width: {width}; height: 56}}\n"
        ));
    }
    source + "A -> B -> C\n" + extra
}

#[test]
fn only_an_ordered_path_of_ordinary_transitions_fuses() {
    let three = "a: {shape: step}\nb: {shape: step}\nc: {shape: step}\n";
    for (edges, connectors) in [
        ("a -> b -> c\n", 0),
        ("a -- b -- c\n", 0),
        ("c -> b -> a\n", 0),
        ("a -> b: go\nb -> c\n", 2),
        ("a -> b\nc -> b\n", 2),
        ("a -> b -> c\na -> c\n", 3),
        ("a <-> b\nb -> c\n", 2),
        ("a -> b -> c\n(a -> b)[0].style.stroke: red\n", 2),
        ("a -> b -> c\n(b -> c)[0].tooltip: hi\n", 2),
    ] {
        assert_eq!(
            routes(&format!("{three}{edges}")).len(),
            connectors,
            "{edges}"
        );
    }
}

#[test]
fn a_row_fuses_only_when_it_reads_rightward() {
    for (direction, connectors) in [("right", 0), ("left", 2), ("up", 2), ("down", 2)] {
        let source = format!(
            "Workflow: {{direction: {direction}\n A: {{shape: step}}\nB: {{shape: step}}\n C: {{shape: step}}\n A -> B -> C}}\n"
        );
        assert_eq!(routes(&source).len(), connectors, "{direction}");
    }
}

#[test]
fn fused_steps_share_one_wedge_depth() {
    assert_eq!(routes(&steps([30, 30, 30], "")).len(), 0);
    assert_eq!(routes(&steps([30, 90, 100], "")).len(), 2);
    assert_eq!(routes(&steps([36, 90, 100], "")).len(), 0);
}

#[test]
fn a_later_opaque_face_keeps_a_side_caption_explicit() {
    let row = |order: &str, extra: &str| {
        let mut source = String::from("direction: right\n");
        for name in order.chars() {
            let decoration = if name == 'B' {
                "label.near: outside-right-center"
            } else {
                ""
            };
            source.push_str(&format!(
                "{name}: {{shape: step; width: 120; height: 65; {decoration}}}\n"
            ));
        }
        source + "A -> B -> C\n" + extra
    };
    assert_eq!(routes(&row("ABC", "")).len(), 2);
    assert_eq!(routes(&row("ACB", "")).len(), 0);
    assert_eq!(routes(&row("ABC", "C.style.opacity: 0.99\n")).len(), 2);
    assert_eq!(routes(&row("ABC", "C.style.opacity: 0.5\n")).len(), 0);
    assert_eq!(routes(&row("ABC", "C.style.fill: transparent\n")).len(), 0);
}

#[test]
fn an_unpainted_step_keeps_its_connectors() {
    let source = "C: {shape: step}\nA: {shape: step}\nB: Middle {shape: step; style.fill: transparent; style.stroke-width: 0}\nA -> B -> C\n";
    assert_eq!(routes(source).len(), 2);
}

#[test]
fn a_connector_slides_clear_of_a_side_caption() {
    let source = "direction: right
A: First {shape: step; width: 120; height: 65}
B: \"Middle\" {shape: step; width: 120; height: 65; label.near: outside-right-center}
C: Last {shape: step; width: 120; height: 65}
A -> B -> C
";
    assert_eq!(routes(source), ["M 121 32 L 270 32", "M 342 14 L 491 14"]);
}

#[test]
fn a_35_wide_step_splits_its_width_between_the_chevron_ports() {
    // nodeshape.stepSnapPoints uses shape.StepWedgeWidth, which halves a
    // width of at most 35. The bottom ports of `a` sit under its face.
    let source = "a: {shape: step; width: 35; height: 120}
b -> a
c -> a
d -> a
a -> e
a -> f
";
    assert_eq!(
        routes(source),
        [
            "M 27 68 L 27 106 S 27 116 37 116 L 111 116 S 121 116 121 126 L 121 162",
            "M 121 68 L 121 162",
            "M 233 68 L 233 106 S 233 116 223 116 L 131 116 S 121 116 121 126 L 121 162",
            "M 121 288 L 121 326 S 121 336 131 336 L 171 336 S 181 336 181 346 L 181 382",
            "M 121 288 L 121 326 S 121 336 111 336 L 89 336 S 79 336 79 346 L 79 382",
        ]
    );
}
