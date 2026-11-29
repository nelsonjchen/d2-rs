// SPDX-License-Identifier: MPL-2.0
//! TALA placement and label stages from d2layouts/d2talalayout at v0.10.0:
//! tightenPinnedNear for D2 input, the edge-label collision repair, the
//! already-centered Equidistance case and the is1N1 terminal endpoints.
//! Every expected value is taken from the official v0.10.0 release CLI on
//! arm64.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str, seed: &str) -> roxmltree::Document<'static> {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "--tala-seeds", seed, "-", "-"])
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
    let svg: &'static str = String::from_utf8(output.stdout).unwrap().leak();
    roxmltree::Document::parse(svg).unwrap()
}

/// The first rect of every shape group, as `x y width height`.
fn shape_boxes(document: &roxmltree::Document<'_>) -> Vec<String> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("g") && node.attribute("class") == Some("shape"))
        .filter_map(|group| group.descendants().find(|node| node.has_tag_name("rect")))
        .map(|rect| {
            ["x", "y", "width", "height"]
                .map(|name| rect.attribute(name).unwrap())
                .join(" ")
        })
        .collect()
}

/// Edge-label anchors, as `x y`.
fn edge_labels(document: &roxmltree::Document<'_>) -> Vec<String> {
    document
        .descendants()
        .filter(|node| {
            node.has_tag_name("text")
                && node
                    .attribute("class")
                    .is_some_and(|class| class.starts_with("text-italic"))
        })
        .map(|text| {
            format!(
                "{} {}",
                text.attribute("x").unwrap(),
                text.attribute("y").unwrap()
            )
        })
        .collect()
}

/// pinned_near.go tightenPinnedNear, as in compound_near_test.go: the tile
/// attached to the pin closes to the node gap below it. The gate reads the
/// lowered D2 object attributes, so CLI input reaches it.
#[test]
fn pinned_near_closes_only_the_requested_gap() {
    let document = render_tala(
        "Anchor: Here {left: 300; top: 350; width: 90; height: 62}\n\
         Job: Main {near: Anchor}\n\
         t0: Tile 0\n\
         t1: Tile 1\n",
        "3",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "300 350 90 62",
            "270 432 79 66",
            "270 264 83 66",
            "270 178 83 66"
        ]
    );
}

/// pinned_near.go requires `Style == Style{FontSize}`: any other declared
/// style keeps the packed tile where it is.
#[test]
fn pinned_near_keeps_styled_tiles_in_place() {
    let document = render_tala(
        "Anchor: Here {left: 300; top: 350; width: 90; height: 62}\n\
         Job: Main {near: Anchor}\n\
         t0: Tile 0\n\
         t1: Tile 1\n\
         t0.style.fill: red\n",
        "3",
    );
    assert_eq!(
        shape_boxes(&document)[1..2],
        ["270 450 79 66".to_owned()][..],
        "the tile attached to the pin must not move"
    );
}

/// edge_placement.go placeMovableEdgeLabels: after the greedy pass, a label
/// whose every clear position is blocked by one placed label moves together
/// with that label to the best clear pair.
#[test]
fn edge_label_repair_moves_a_blocking_label_pair() {
    let label = "\"first label\\nsecond line\\nthird line\\nfourth line\"";
    let document = render_tala(
        &format!(
            "direction: up\nshape: hierarchy\na -> b: {label}\na -> b: {label}\na -> b: {label}\n"
        ),
        "1",
    );
    assert_eq!(
        edge_labels(&document),
        ["26.5 221", "129.5 261", "215.5 181"]
    );
}

/// equidistance.go: a node already centered between its neighbors is not
/// reported as moved, so the following AlignAxes stage does not run.
#[test]
fn equidistance_skips_an_already_centered_node() {
    let document = render_tala("x -> y\ny -> z\nx -> abcd\nx -> z\nfree\n", "1");
    assert_eq!(
        shape_boxes(&document),
        [
            "160 0 53 66",
            "319 0 54 66",
            "240 160 52 66",
            "0 0 80 66",
            "0 86 74 66"
        ]
    );
}

/// discovery.go is1N1: an edge attached directly to a terminal container and
/// one redirected from its descendant are different endpoints, so the chain
/// is a valid automatic hierarchy rather than a 1-N-1 diamond.
#[test]
fn hierarchy_terminals_count_direct_and_redirected_endpoints() {
    let document = render_tala(
        "c: {a; b}\nd: {e}\na -> b\nc -> d\nc.a -> d.e: new0\nf1 -> c\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "0 126 349 186",
            "0 423 173 186",
            "369 0 53 66",
            "369 132 53 66",
            "57 0 59 66",
            "60 186 53 66",
            "236 186 53 66",
            "60 483 53 66"
        ]
    );
}
