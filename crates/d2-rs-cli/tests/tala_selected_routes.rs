// SPDX-License-Identifier: MPL-2.0
//! TALA selected-route refinements, branch-slot ordering and straight-line
//! port choice (d2layouts/d2talalayout at v0.10.0). Every expected route is
//! taken from the official v0.10.0 release CLI on arm64.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str, seed: &str) -> String {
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
    String::from_utf8(output.stdout).unwrap()
}

fn routes(svg: &str) -> Vec<String> {
    let document = roxmltree::Document::parse(svg).unwrap();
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

/// coordinator.go routeLineGuarded charges NonCenterPortCost by point value:
/// on a 1x1 square the bottom-left port equals the left face's center, so the
/// straight line leaves from the corner nearer its target.
#[test]
fn straight_line_ports_count_coincident_centers() {
    let svg = render_tala(
        r#"g: {
  grid-rows: 2
  row: "" {
    grid-columns: 4
    s1: ""
    r: "" {shape: square; width: 1; height: 1}
    s2: ""
    s3: ""
  }
  router: Router {width: 300}
}
g.row.r -> g.router
"#,
        "1",
    );
    assert_eq!(
        routes(&svg),
        ["M 259.202548 172.33414 L 196.594904 316.33172"]
    );
}

/// sibling_order.go orderEquivalentBranchSlots moves the interchangeable
/// branches n1..n3 to their slots in declaration order, with their routes.
/// Routes regenerated from the official v0.10.1 release CLI on arm64.
#[test]
fn equivalent_branches_take_their_slots_in_declaration_order() {
    let svg = render_tala("n0 -> n1\nn0 -> n2\nn0 -> n3\nn1 -> n5\nn2 -> n5\n", "1");
    assert_eq!(
        routes(&svg),
        [
            "M 80 33 L 41 33 S 31 33 31 43 L 31 142",
            "M 113 68 L 113 142",
            "M 146 33 L 185 33 S 195 33 195 43 L 195 142",
            "M 31 214 L 31 268",
            "M 113 214 L 113 268",
        ]
    );
}
