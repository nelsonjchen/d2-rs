// SPDX-License-Identifier: MPL-2.0
//! TALA sequence-step parity regressions from the wide differential sweep
//! (seed 12, case 279, and the step-shape cases found while fixing it).
//! Every expected value is taken from the D2 release CLI output for the same
//! input and `--tala-seeds 1` (the older 6a7b4837 values predate v0.10.0's
//! step-run identification). The step `shape_paths` are regenerated from the
//! v0.10.1 release, which also draws each fused step's shared border run
//! (d2svg/shared_shafts.go) as its own path after the step outline.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str) -> String {
    let output = run_tala(source);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn run_tala(source: &str) -> std::process::Output {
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
    process.wait_with_output().unwrap()
}

/// `d` of every connection path.
fn routes(document: &roxmltree::Document) -> Vec<String> {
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

fn view_box(document: &roxmltree::Document) -> String {
    document
        .root_element()
        .attribute("viewBox")
        .unwrap()
        .to_owned()
}

/// Outline paths of the `shape` groups (steps render as paths).
fn shape_paths(document: &roxmltree::Document) -> Vec<String> {
    document
        .descendants()
        .filter(|node| node.attribute("class") == Some("shape"))
        .flat_map(|node| node.children().filter(|child| child.has_tag_name("path")))
        .map(|node| node.attribute("d").unwrap().to_owned())
        .collect()
}

fn shape_rectangles(document: &roxmltree::Document) -> Vec<[String; 2]> {
    document
        .descendants()
        .filter(|node| node.attribute("class") == Some("shape"))
        .flat_map(|node| node.children().filter(|child| child.has_tag_name("rect")))
        .map(|node| ["x", "y"].map(|key| node.attribute(key).unwrap().to_owned()))
        .collect()
}

/// `(text, x, y)` of every edge label.
fn edge_labels(document: &roxmltree::Document) -> Vec<(String, String, String)> {
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("text")
                && node
                    .attribute("class")
                    .is_some_and(|class| class.contains("text-italic"))
        })
        .map(|node| {
            (
                node.text().unwrap_or_default().to_owned(),
                node.attribute("x").unwrap().to_owned(),
                node.attribute("y").unwrap().to_owned(),
            )
        })
        .collect()
}

#[test]
fn labeled_step_transitions_stay_explicit_in_a_container() {
    // step_paths.go implicitStepTransition: a labeled transition is not an
    // ordinary wedge, so the four steps stay separate nodes with explicit
    // edges. Expected values: v0.10.0 release.
    let svg = render_tala(
        "direction: left\nc: {\n\
         n0: {shape: step; label: \"stage 0\"}\n\
         n1: {shape: step; label: \"stage 1\"}\n\
         n2: {shape: step; label: \"stage 2\"}\n\
         n3: {shape: step; label: \"stage 3\"}\n\
         n0 -> n1: next\nn1 -> n2: next\nn2 -> n3: next\n}\n\
         outside -> c.n0\nc.n3 -> done\n",
    );
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 1267 707");
    assert_eq!(
        shape_rectangles(&document),
        [["0", "142"], ["79", "0"], ["897", "439"]]
    );
    assert_eq!(
        shape_paths(&document),
        [
            "M 60 202 L 160 202 L 195 253 L 160 303 L 60 303 L 95 253 Z",
            "M 330 202 L 430 202 L 465 253 L 430 303 L 330 303 L 365 253 Z",
            "M 600 202 L 700 202 L 735 253 L 700 303 L 600 303 L 635 253 Z",
            "M 870 202 L 970 202 L 1005 253 L 970 303 L 870 303 L 905 253 Z",
        ]
    );
    assert_eq!(
        routes(&document),
        [
            "M 196 252 L 360 252",
            "M 466 252 L 630 252",
            "M 736 252 L 900 252",
            "M 128 68 L 128 198",
            "M 937 305 L 937 435",
        ]
    );
}

#[test]
fn nested_step_vessel_keeps_horizontal_bounds_for_direction_counts() {
    // direct.go counts restored endpoints using the sequence vessel's box.
    // sequence.go resizeWithWork overlaps the four horizontal steps; treating
    // them as a padded column invents a rightward edge and mirrors the board.
    let svg = render_tala(
        "direction: left\nc: {\n\
         n0: {shape: step}\nn1: {shape: step}\n\
         n2: {shape: step}\nn3: {shape: step}\n\
         n0 -> n1\nn1 -> n2\nn2 -> n3\n}\n\
         outside -> c.n0\nc.n3 -> done\n",
    );
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 625 707");
    assert_eq!(
        shape_rectangles(&document),
        [["0", "142"], ["226", "0"], ["271", "439"]]
    );
    assert_eq!(
        shape_paths(&document),
        [
            "M 60 202 L 127 202 L 162 253 L 127 303 L 60 303 L 95 253 Z",
            "M 127 303 L 60 303 L 95 253 L 60 202 L 127 202",
            "M 127 202 L 194 202 L 229 253 L 194 303 L 127 303 L 162 253 Z",
            "M 194 303 L 127 303 L 162 253 L 127 202 L 194 202",
            "M 194 202 L 261 202 L 296 253 L 261 303 L 194 303 L 229 253 Z",
            "M 261 303 L 194 303 L 229 253 L 194 202 L 261 202",
            "M 261 202 L 328 202 L 363 253 L 328 303 L 261 303 L 296 253 Z",
        ]
    );
    assert_eq!(
        routes(&document),
        [
            "M 224 33 L 103 33 S 93 33 93 43 L 93 198",
            "M 324 305 L 324 435",
        ]
    );
}

#[test]
fn balance_symmetry_leaves_a_sequence_vessel_in_place() {
    // placement/symmetry.go isSimple excludes Graph.IsSequenceVessel, so the
    // n3-n4 vessel is not re-centred between n2 and n1; AlignAxes keeps n3
    // above n2.
    let svg =
        render_tala("n3.shape: step\nn4.shape: step\nn1 -- n2\nn2 -- n3\nn4 -- n3\nn1 -- n4\n");
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 434 438");
    assert_eq!(
        shape_paths(&document),
        [
            "M 0 0 L 67 0 L 102 51 L 67 101 L 0 101 L 35 51 Z",
            "M 67 101 L 0 101 L 35 51 L 0 0 L 67 0",
            "M 67 0 L 135 0 L 170 51 L 135 101 L 67 101 L 102 51 Z",
        ]
    );
    assert_eq!(
        shape_rectangles(&document),
        [
            ["170".to_owned(), "170".to_owned()],
            ["20".to_owned(), "170".to_owned()],
        ]
    );
}

#[test]
fn labeled_and_double_headed_step_edges_stay_explicit() {
    // Parallel, labeled and double-headed transitions never fuse
    // (step_paths.go paths and implicitStepTransition); the three edges
    // and their labels are routed between the two steps. Expected values:
    // v0.10.0 release.
    let svg = render_tala(
        "n3: { shape: step; label: \"queue worker billing\"; label.near: center-center }\n\
         n4: { shape: step; label: \"Title one two\" }\n\
         n4 <- n3: admin\nn3 -- n4: search\nn4 <-> n3: billing\n",
    );
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 762 362");
    assert_eq!(
        routes(&document),
        [
            "M 395 40 L 217 40",
            "M 234 80 L 415 80",
            "M 396 120 L 218 120"
        ]
    );
    assert_eq!(
        edge_labels(&document),
        [
            ("admin".to_owned(), "307".to_owned(), "29".to_owned()),
            ("search".to_owned(), "324.5".to_owned(), "69".to_owned()),
            ("billing".to_owned(), "307.5".to_owned(), "142".to_owned()),
        ]
    );
}

#[test]
fn parallel_step_edges_stay_explicit_in_a_container() {
    // step_paths.go: two edges between the same steps are parallel, and a
    // parallel edge inside one row rejects the run, so both stay routed.
    // Expected values: v0.10.0 release.
    let svg = render_tala("c: {\n  n3.shape: step\n  n4.shape: step\n  n3 -> n4\n  n3 -> n4\n}\n");
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 451 709");
    assert_eq!(
        shape_paths(&document),
        [
            "M 60 60 L 153 60 L 188 124 L 153 188 L 60 188 L 95 124 Z",
            "M 60 318 L 154 318 L 189 383 L 154 447 L 60 447 L 95 383 Z",
        ]
    );
    assert_eq!(
        routes(&document),
        ["M 102 190 L 102 314", "M 144 190 L 144 314"]
    );
}

#[test]
fn labeled_step_edges_keep_their_routes_in_a_down_flow() {
    // The labeled n3/n4 transitions stay explicit, so both steps take part
    // in ordinary placement and routing. Expected values: v0.10.0 release.
    let svg = render_tala(
        "direction: down\nn2: auth\nn3: { shape: step; label: \"queue worker billing\" }\n\
         n4: { shape: step }\nn2 -> n4\nn4 <- n3: admin\nn3 -- n4: search\n\
         n1 -- n2\nn2 -- n3\nn1 <- n4\n",
    );
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 525 640");
    assert_eq!(
        shape_rectangles(&document),
        [
            ["0".to_owned(), "213".to_owned()],
            ["220".to_owned(), "372".to_owned()],
        ]
    );
    assert_eq!(routes(&document)[0], "M 80 246 L 217 246");
}

#[test]
fn fused_step_keeps_explicit_label_position() {
    // labeling.Initialize also fixes the authored positions of a collapsed
    // run's members (v0.10.0 labeling/model.go:84-95), so the final label
    // pass keeps n3's caption above it. Expected values: v0.10.1 release.
    let svg = render_tala(
        "n3: { shape: step; label.near: outside-top-center }\nn4.shape: step\nn3 -> n4\n",
    );
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(view_box(&document), "0 0 372 328");
    assert_eq!(
        shape_paths(&document),
        [
            "M 0 0 L 67 0 L 102 51 L 67 101 L 0 101 L 35 51 Z",
            "M 67 101 L 0 101 L 35 51 L 0 0 L 67 0",
            "M 67 0 L 135 0 L 170 51 L 135 101 L 67 101 L 102 51 Z",
        ]
    );
    let labels = document
        .descendants()
        .filter(|node| node.has_tag_name("text"))
        .map(|node| {
            (
                node.text().unwrap_or_default().to_owned(),
                node.attribute("x").unwrap().to_owned(),
                node.attribute("y").unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        labels,
        [
            ("n3".to_owned(), "51".to_owned(), "-10".to_owned()),
            ("n4".to_owned(), "118.5".to_owned(), "56".to_owned()),
        ]
    );
}
