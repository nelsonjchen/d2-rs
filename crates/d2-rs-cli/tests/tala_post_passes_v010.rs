// SPDX-License-Identifier: MPL-2.0
//! TALA rules from d2layouts/d2talalayout at v0.10.0: aspect-ratio-1 frame
//! fitting (layoutgraph/node.go fittedDimensions), fixed tree junctions
//! (trees/layout.go handleTreeSubgraph), caption-face packing corners
//! (packing/combine.go compactCorners), upright endpoint-caption rank
//! spacing (trees/geometry.go spacingToChildren) and the post-selection
//! passes clearIsolatedFrameDecoration (frame_clearance.go) and
//! considerHandoffs (handoffs.go). Every expected value is taken from the
//! official v0.10.0 release CLI on arm64.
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

/// fittedDimensions: a circle takes the larger side after its authored
/// height, so the tile is centered in a 320 x 320 frame.
#[test]
fn circle_frame_honors_authored_height() {
    let document = render_tala(
        "Zone: {shape: circle; height: 320\n  tile: Window {width: 80; height: 60}\n}\n",
    );
    assert_eq!(
        shape_boxes(&document),
        ["ellipse 160 160 160 160", "120 130 80 60"]
    );
}

/// handleTreeSubgraph: a fixed junction stays in the placement graph, so
/// both pinned nodes keep their coordinates.
#[test]
fn fixed_tree_junction_keeps_its_coordinates() {
    let document = render_tala(
        "direction: right\nReview: {left: 125; top: 165}\nReference: {left: 600; top: 165}\n\
         Intake -> Review -> Verify\nReview -> Audit\nReview -> Settle\n",
    );
    assert_eq!(
        &shape_boxes(&document)[..2],
        ["125 165 97 66", "600 165 116 66"]
    );
}

/// clearIsolatedFrameDecoration: the oval's anchored title pushes its only
/// tile below it without growing the frame.
#[test]
fn isolated_oval_clears_its_title() {
    let document = render_tala(
        "Pool: Expansion {shape: oval; label.near: top-center\n Worker: Worker {width: 120; height: 65}\n}\n",
    );
    assert_eq!(
        shape_boxes(&document),
        ["ellipse 159.5 86.5 159.5 86.5", "100 72 120 65"]
    );
}

/// spacingToChildren: captions at the parent end of a fan use their upright
/// height for the rank gap.
#[test]
fn tree_rank_gap_uses_upright_endpoint_captions() {
    let document = render_tala(
        "direction: down\n\
         Hub -> Review: {source-arrowhead: Reconciled domestic payments}\n\
         Hub -> Audit: {source-arrowhead: Confirmed authorization window}\n\
         Hub -> Archive: {source-arrowhead: Records scheduled for archival}\n\
         Hub -> Export: {source-arrowhead: Outside institutional approval}\n\
         Hub -> Send: {source-arrowhead: Deferred pending verification}\n",
    );
    assert_eq!(
        &shape_boxes(&document)[1..],
        [
            "0 254 97 66",
            "147 254 84 66",
            "281 254 99 66",
            "430 254 92 66",
            "572 254 81 66"
        ]
    );
}

/// considerHandoffs: two facing panels become parallel rows of matched
/// pairs with straight primary connections.
#[test]
fn facing_panels_become_parallel_handoff_rows() {
    let document = render_tala(
        "direction: right\n\
         events: Published events {\n  placed: Order placed\n  stock: Stock changed\n  payment: Card captured\n  refund: Refund issued\n  disputed: Dispute opened\n}\n\
         workers: Subscribers {\n  dispatch: Fulfillment\n  stock: Availability\n  ledger: Sales ledger\n  refund: Reimbursements\n  disputes: Risk review\n}\n\
         events.placed -> workers.dispatch\nevents.stock -> workers.stock\nevents.payment -> workers.ledger\n\
         events.refund -> workers.refund\nevents.disputed -> workers.disputes\nevents.placed -> workers.stock\n\
         events.payment -> workers.dispatch\nevents.refund -> workers.ledger\nevents.disputed -> workers.refund\n",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "0 0 246 514",
            "326 0 213 514",
            "85 148 137 66",
            "73 56 149 66",
            "76 240 146 66",
            "78 332 144 66",
            "67 424 155 66",
            "350 148 123 66",
            "350 56 128 66",
            "350 240 132 66",
            "350 332 165 66",
            "350 424 127 66"
        ]
    );
}
