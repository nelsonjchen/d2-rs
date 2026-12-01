// SPDX-License-Identifier: MPL-2.0
//! Go TestParallelBandsFitAnIndependentMerge. Framed hierarchy ranks share one
//! transverse band, and growing an unfixed receiver only happens when that
//! face makes its own incident routes straight.
use std::io::Write;
use std::process::{Command, Stdio};

const WORKFLOW: &str = "\
shape: hierarchy
direction: left
g2.p3 -> g3.p0
g1.p2 -> g2.p0
g0.p2 -> g1.p2
g1.p0 -> g2.p1
g1.p2 -> g2.p2
g1.p3 -> g2.p0
g0.p0 -> g1.p3
g0.p1 -> g1.p3
g0.p0 -> g1.p2
g1.p3 -> g2.p2
g2.p2 -> g3.p1
g0.p0 -> g3.p1
g0.p0 -> g1.p1
g1.p1 -> g2.p3
g0.p1 -> g1.p0
g1.p1 -> g2.p1
g2.p2 -> g3.p2
g0.p3 -> g1.p1
g2.p0 -> g3.p1
g2.p3 -> g3.p1
g2.p1 -> g3.p1
g1.p0 -> g2.p2
";

fn render(source: &str) -> String {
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

fn shape_id(class: &str) -> Option<String> {
    let token = class.split_whitespace().next()?;
    let bytes =
        base64::engine::Engine::decode(&base64::engine::general_purpose::URL_SAFE, token).ok()?;
    String::from_utf8(bytes).ok()
}

fn shape_box(document: &roxmltree::Document<'_>, id: &str) -> (i64, i64, i64, i64) {
    for node in document.descendants() {
        if node.tag_name().name() != "g" {
            continue;
        }
        let Some(class) = node.attribute("class") else {
            continue;
        };
        if shape_id(class).as_deref() != Some(id) {
            continue;
        }
        let rect = node
            .descendants()
            .find(|child| child.tag_name().name() == "rect")
            .unwrap_or_else(|| panic!("{id} has no rect"));
        let number = |name: &str| {
            rect.attribute(name)
                .unwrap_or_else(|| panic!("{id} rect missing {name}"))
                .parse::<f64>()
                .unwrap()
                .round() as i64
        };
        return (number("x"), number("y"), number("width"), number("height"));
    }
    panic!("missing shape {id}");
}

fn straight_routes(document: &roxmltree::Document<'_>) -> (usize, bool) {
    let mut straight = 0usize;
    let mut tips = std::collections::BTreeSet::new();
    let mut coincident = false;
    for node in document.descendants() {
        if node.tag_name().name() != "path" {
            continue;
        }
        let class = node.attribute("class").unwrap_or("");
        if !class.split_whitespace().any(|token| token == "connection") {
            continue;
        }
        let path = node.attribute("d").unwrap_or("");
        let points = path
            .split_whitespace()
            .filter(|token| {
                token
                    .chars()
                    .all(|ch| ch.is_ascii_digit() || ch == '-' || ch == '.')
            })
            .collect::<Vec<_>>();
        // `M x y L x y` is four numbers. A bend adds another pair.
        if points.len() == 4 {
            straight += 1;
        }
        if points.len() >= 2 {
            let tip = (
                points[points.len() - 2].to_owned(),
                points[points.len() - 1].to_owned(),
            );
            coincident |= !tips.insert(tip);
        }
    }
    (straight, coincident)
}

fn assert_shared_frames(document: &roxmltree::Document<'_>) {
    let mut band = None;
    for id in ["g0", "g1", "g2", "g3"] {
        let (_x, y, _width, height) = shape_box(document, id);
        match band {
            None => band = Some((y, height)),
            Some((band_y, band_height)) => {
                assert_eq!(
                    (y, height),
                    (band_y, band_height),
                    "{id} left the shared band"
                );
            }
        }
    }
}

#[test]
fn independent_merge_shares_one_band_and_grows_the_receiver() {
    // v0.10.1 grows g3.p1 so the shared face straightens its incident routes.
    // Box from `.reference/bin/d2-v0.10.1-release` (`d2 --version` = v0.10.1)
    // on this arm64 host: x=60 y=169 width=120 height=160.
    let svg = render(WORKFLOW);
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_shared_frames(&document);
    assert_eq!(shape_box(&document, "g3.p1"), (60, 169, 120, 160));
    let (straight, coincident) = straight_routes(&document);
    assert!(!coincident, "coincident arrivals");
    assert!(
        straight >= 11,
        "got {straight} straight routes, want at least 11"
    );
}

#[test]
fn fixed_receiver_keeps_authored_size() {
    let svg = render(&format!("{WORKFLOW}g3.p1: {{width: 120; height: 120}}\n"));
    let document = roxmltree::Document::parse(&svg).unwrap();
    assert_shared_frames(&document);
    let (_x, _y, width, height) = shape_box(&document, "g3.p1");
    assert_eq!((width, height), (120, 120));
    let (straight, coincident) = straight_routes(&document);
    assert!(!coincident, "coincident arrivals");
    assert!(
        straight >= 10,
        "got {straight} straight routes, want at least 10"
    );
}
