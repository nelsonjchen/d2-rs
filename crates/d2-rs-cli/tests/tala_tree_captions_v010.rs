// SPDX-License-Identifier: MPL-2.0
//! TALA caption rules from d2layouts/d2talalayout at v0.10.0: the competing
//! annotation fallback in routeEdgesWithResourceGuards
//! (internal/routing/coordinator.go), reversed-edge arrowhead captions
//! (layoutgraph Edge.ArrowheadLabelTopLeft), zero-length leg removal
//! (patch.go buildEdgePatch) and the post-selection passes
//! clearPinnedFrameNeighbor (pinned_frame.go), clearCrowdedCaptions
//! (decoration_clearance.go), RefineCrowdedTreeFace
//! (internal/routing/tree_caption_lanes.go) and clearPackedTreeTile
//! (packed_tree_tile.go). Every expected value is taken from the official
//! v0.10.0 release CLI on arm64.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str) -> roxmltree::Document<'static> {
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
    let svg: &'static str = String::from_utf8(output.stdout).unwrap().leak();
    roxmltree::Document::parse(svg).unwrap()
}

/// The first rect or ellipse of every shape group.
fn shape_boxes(document: &roxmltree::Document<'_>) -> Vec<String> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("g") && node.attribute("class") == Some("shape"))
        .filter_map(|group| {
            group
                .descendants()
                .find(|node| node.has_tag_name("rect") || node.has_tag_name("ellipse"))
        })
        .map(|shape| {
            if shape.has_tag_name("ellipse") {
                let values = ["cx", "cy", "rx", "ry"].map(|name| shape.attribute(name).unwrap());
                format!("ellipse {}", values.join(" "))
            } else {
                ["x", "y", "width", "height"]
                    .map(|name| shape.attribute(name).unwrap())
                    .join(" ")
            }
        })
        .collect()
}

/// Every text element as "x y content", in document order.
fn texts(document: &roxmltree::Document<'_>) -> Vec<String> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("text"))
        .map(|text| {
            let content = text
                .descendants()
                .filter(|node| node.is_text())
                .filter_map(|node| node.text())
                .collect::<String>();
            format!(
                "{} {} {content}",
                text.attribute("x").unwrap(),
                text.attribute("y").unwrap()
            )
        })
        .collect()
}

/// clearCrowdedCaptions: the first step's automatic caption leaves the
/// fused row's alternating captions and takes the bottom-left position.
#[test]
fn crowded_step_caption_moves_clear() {
    let document = render_tala(
        "Payments: {\n direction: right\n\
         Intake: Validate incoming payment {shape: step; width: 120; height: 60}\n\
         Review: Check settlement window {shape: step; width: 120; height: 60}\n\
         Release: Release payment to merchant {shape: step; width: 120; height: 60}\n\
         Record: Record transaction state {shape: step; width: 120; height: 60}\n\
         Archive: Archive customer ledger {shape: step; width: 120; height: 60}\n\
         Intake -> Review -> Release -> Record -> Archive\n}\n",
    );
    assert_eq!(
        texts(&document),
        [
            "322.5 33 Payments",
            "115.5 141 Validate incoming payment",
            "243 50 Check settlement window",
            "328 141 Release payment to merchant",
            "434.5 50 Record transaction state",
            "530 141 Archive customer ledger"
        ]
    );
}

/// coordinator.go treeFallback and clearPackedTreeTile: the two annotated
/// branches leave the hub on separate ports, and the free tile slides
/// clear of the long caption.
#[test]
fn packed_tile_clears_competing_tree_captions() {
    let document = render_tala(
        "direction: left\nH: Main {width: 130; height: 75}\n\
         N0: Finish {width: 84; height: 85}\n\
         H -> N0: {source-arrowhead: Accepted for processing and release}\n\
         N1: Finish {width: 84; height: 85}\nH -> N1: {source-arrowhead: Q}\nOther\n",
    );
    assert_eq!(
        shape_boxes(&document),
        ["425 72 130 75", "0 135 84 85", "0 0 84 85", "104 154 87 66"]
    );
    assert_eq!(
        &texts(&document)[4..],
        ["302 132 Accepted for processing and release", "447 62 Q"]
    );
}

/// patch.go buildEdgePatch: a swapped tree port leaves a repeated bend,
/// which the patch drops instead of exporting a zero-length leg.
#[test]
fn repeated_route_point_is_not_exported() {
    let document = render_tala(
        "direction: down\nIssue: {width: 190; height: 84}\nStep0 -> Issue\n\
         Step1 -> Issue: {target-arrowhead: Review}\n\
         Step2 -> Issue: {source-arrowhead: Log; target-arrowhead: Log}\nStep3 -> Issue\n\
         Step4 -> Issue: {source-arrowhead: Log; target-arrowhead: Log}\nDetached\n",
    );
    assert_eq!(
        &texts(&document)[7..],
        [
            "191 253 Review",
            "333 87 Log",
            "335 214 Log",
            "584 87 Log",
            "427 269 Log"
        ]
    );
}

/// Edge.ArrowheadLabelTopLeft: a reversed edge measures its caption in the
/// authored orientation.
#[test]
fn reversed_edge_caption_uses_authored_orientation() {
    let document = render_tala(
        "direction: right\nH: Main {width: 80; height: 110}\nN0: Task {width: 98; height: 75}\nH -> N0\n\
         N1: Finish {width: 80; height: 50}\nN1 <- H: {target-arrowhead: 3.1}\n\
         N2: Finish {width: 64; height: 50}\nH -> N2: {source-arrowhead: 3.1}\n\
         N3: Finish {shape: oval; width: 80; height: 98}\nH -> N3\n",
    );
    assert_eq!(&texts(&document)[5..], ["95 174 3.1", "56 253 3.1"]);
}

/// RefineCrowdedTreeFace: one of two upright captions on the hub's bottom
/// face moves to a dogleg from the side facing the tree.
#[test]
fn crowded_tree_face_caption_moves_to_the_side() {
    let document = render_tala(
        "direction: left\nH: Hub {width: 126; height: 103}\n\
         N0: Review {width: 115; height: 116}\nN0 <- H: {target-arrowhead: Cleared for processing}\n\
         N1: Review {width: 73; height: 64}\n\
         N1 <- H: {target-arrowhead: Cleared for processing; source-arrowhead: Received}\n\
         N2: Review {width: 73; height: 64}\nH -> N2\nN3: Review {width: 115; height: 64}\nN3 <- H\n\
         N4: Review {width: 73; height: 48}\nN4 <- H\nN2 -> Audit\n",
    );
    assert_eq!(
        &texts(&document)[7..],
        [
            "596 327 Cleared for processing",
            "312.5 330 Received",
            "469 296 Cleared for processing"
        ]
    );
}

/// clearPinnedFrameNeighbor: the pinned frame's two children stack on its
/// authored height, and the frame narrows clear of the neighboring pin.
#[test]
fn pinned_frame_clears_its_neighbor() {
    let document = render_tala(
        "Panel: Service {left: 200; top: 0; height: 400\n  A: Intake {width: 90; height: 48}\n  \
         B: Audit {width: 90; height: 48}\n  A -> B\n}\n\
         Store: Partner {left: 500; top: 40; width: 90; height: 48}\n",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "200 0 210 400",
            "500 40 90 48",
            "260 60 90 48",
            "260 198 90 48"
        ]
    );
}
