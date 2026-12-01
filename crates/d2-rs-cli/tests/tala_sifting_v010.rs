// SPDX-License-Identifier: MPL-2.0
//! TALA hierarchy sifting (d2layouts/d2talalayout/internal/hierarchy/sifting.go
//! `improved`): at equal crossings, an escape pass accepts a position by
//! length, and an ordinary pass needs a length gain beyond geo.PRECISION.
//! Expected values: the official v0.10.1 release CLI on arm64, for upstream
//! testdata/shared-source.d2 at seed 2.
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
        Some("0 0 1805 1482")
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
            "M 594 93 L 950 93 S 960 93 960 103 L 960 598",
            "M 904 635 L 371 635 S 361 635 361 645 L 361 874",
            "M 537 128 L 537 216 S 537 226 527 226 L 124 226 S 114 226 114 236 L 114 322",
            "M 114 394 L 114 1177 S 114 1187 124 1187 L 285 1187",
            "M 325 394 L 325 874",
            "M 848 359 L 1119 359 S 1129 359 1129 369 L 1129 598",
            "M 1322 635 L 1234 635 S 1224 635 1224 645 L 1224 1150",
            "M 1435 635 L 1453 635 S 1463 635 1463 645 L 1463 1150",
            "M 1115 670 L 1115 1177 S 1115 1187 1125 1187 L 1151 1187",
            "M 1378 128 L 1378 598",
            "M 343 946 L 343 1150",
            "M 960 670 L 960 1177 S 960 1187 950 1187 L 402 1187",
        ]
    );
}
