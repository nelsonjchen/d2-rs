// SPDX-License-Identifier: MPL-2.0
//! TALA hierarchy sifting at v0.10.0 (d2layouts/d2talalayout/internal/
//! hierarchy/sifting.go `improved`): at equal crossings, an escape pass
//! accepts a position by length, and an ordinary pass needs a length gain
//! beyond geo.PRECISION. Expected values: the official v0.10.0 release CLI
//! on arm64, for upstream testdata/shared-source.d2 at seed 2.
use std::io::Write;
use std::process::{Command, Stdio};

const SHARED_SOURCE: &str = "g0: Group 0 {
  n0: Step 0 / 0
  n1: Step 0 / 1
  n2: Step 0 / 2
}
g1: Group 1 {
  n0: Step 1 / 0
  n1: Step 1 / 1
  n2: Step 1 / 2
}
g2: Group 2 {
  n0: Step 2 / 0
  n1: Step 2 / 1
  n2: Step 2 / 2
}
g3: Group 3 {
  n0: Step 3 / 0
  n1: Step 3 / 1
  n2: Step 3 / 2
}
g4: Group 4 {
  n0: Step 4 / 0
  n1: Step 4 / 1
  n2: Step 4 / 2
}
g0.n2 -> g2.n2
g2.n2 -> g3.n0
g0.n2 -> g1.n2
g1.n2 -> g4.n0
g1.n0 -> g3.n0
g1.n1 -> g2.n1
g2.n0 -> g4.n1
g2.n0 -> g4.n2
g2.n1 -> g4.n1
g0.n1 -> g2.n0
g3.n0 -> g4.n0
g2.n2 -> g4.n0
";

#[test]
fn equal_crossing_sifting_compares_lengths() {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "--tala-seeds", "2", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    process
        .stdin
        .take()
        .unwrap()
        .write_all(SHARED_SOURCE.as_bytes())
        .unwrap();
    let output = process.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_eq!(
        document.root_element().attribute("viewBox"),
        Some("0 0 1865 1492")
    );
    let routes = document
        .descendants()
        .filter(|node| {
            node.has_tag_name("path")
                && node
                    .attribute("class")
                    .is_some_and(|class| class.starts_with("connection"))
        })
        .map(|node| node.attribute("d").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        routes,
        [
            "M 704 93 L 1179 93 S 1189 93 1189 103 L 1189 608",
            "M 1171 680 L 1171 773 S 1171 783 1161 783 L 371 783 S 361 783 361 793 L 361 884",
            "M 647 128 L 647 221 S 647 231 637 231 L 124 231 S 114 231 114 241 L 114 332",
            "M 114 404 L 114 1187 S 114 1197 124 1197 L 285 1197",
            "M 325 404 L 325 884",
            "M 960 404 L 960 608",
            "M 1438 680 L 1438 1187 S 1438 1197 1428 1197 L 1213 1197",
            "M 1495 645 L 1513 645 S 1523 645 1523 655 L 1523 1160",
            "M 960 680 L 960 1187 S 960 1197 970 1197 L 1096 1197",
            "M 1438 128 L 1438 608",
            "M 343 956 L 343 1160",
            "M 1207 680 L 1207 773 S 1207 783 1197 783 L 888 783 S 878 783 878 793 L 878 1187 S 878 1197 868 1197 L 402 1197",
        ]
    );
}
