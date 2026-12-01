// SPDX-License-Identifier: MPL-2.0
//! Go TestGroupedHandoffsAcrossNestedInterfaces and
//! TestGroupedHandoffsRespectUnequalNestingDepth. Nested panels become two
//! columns of straight handoffs; the bipartite interface keeps one crossing.

use std::io::Write;
use std::process::{Command, Stdio};

const NESTED: &str = "\
inputs.east.a
inputs.east.b
inputs.west.x
inputs.west.y
outputs.live.receive
outputs.deferred.flush
inputs.east.a -> outputs.live.receive
outputs.deferred.flush <- inputs.east.a
inputs.east.b -> outputs.deferred.flush
inputs.west.x -> outputs.live.receive
outputs.deferred.flush <- inputs.west.y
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

fn connection_points(document: &roxmltree::Document<'_>) -> Vec<[(f64, f64); 2]> {
    let mut routes = Vec::new();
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
            .map(|token| token.parse::<f64>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            points.len(),
            4,
            "grouped handoff route is not straight: {path}"
        );
        routes.push([(points[0], points[1]), (points[2], points[3])]);
    }
    routes
}

fn crossings(routes: &[[(f64, f64); 2]]) -> usize {
    let mut count = 0;
    for (index, route) in routes.iter().enumerate() {
        for other in &routes[..index] {
            if segments_cross(route[0], route[1], other[0], other[1]) {
                count += 1;
            }
        }
    }
    count
}

fn segments_cross(u0: (f64, f64), u1: (f64, f64), v0: (f64, f64), v1: (f64, f64)) -> bool {
    let udx = u1.0 - u0.0;
    let udy = u1.1 - u0.1;
    let vdx = v1.0 - v0.0;
    let vdy = v1.1 - v0.1;
    let denom = udy * vdx - udx * vdy;
    if denom == 0.0 {
        return false;
    }
    let uvdx = v0.0 - u0.0;
    let uvdy = v0.1 - u0.1;
    let s = (vdx * uvdy - vdy * uvdx) / denom;
    let t = (udx * uvdy - udy * uvdx) / denom;
    (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t)
}

fn assert_unique_ports(routes: &[[(f64, f64); 2]]) {
    let mut ports = std::collections::BTreeSet::new();
    for route in routes {
        for point in route {
            let key = (point.0.round() as i64, point.1.round() as i64);
            assert!(ports.insert(key), "shared face port at {key:?}");
        }
    }
}

#[test]
fn nested_interfaces_keep_one_straight_crossing() {
    for (name, prefix) in [
        ("automatic", ""),
        ("right", "direction: right\n"),
        ("hierarchy-right", "shape: hierarchy\ndirection: right\n"),
        ("left", "direction: left\n"),
        ("hierarchy-left", "shape: hierarchy\ndirection: left\n"),
    ] {
        let svg = render(&format!("{prefix}{NESTED}"));
        let document = roxmltree::Document::parse(&svg).unwrap();
        let routes = connection_points(&document);
        assert_eq!(routes.len(), 5, "{name}");
        assert_unique_ports(&routes);
        assert_eq!(crossings(&routes), 1, "{name}");
    }
}

#[test]
fn unequal_nesting_aligns_facing_ports() {
    let source = "\
direction: right
archive.group.inner.a -> pool.first
archive.group.inner.b -> pool.zones.warm.b
archive.c -> pool.zones.cool.c
";
    let svg = render(source);
    let document = roxmltree::Document::parse(&svg).unwrap();
    let routes = connection_points(&document);
    assert_eq!(routes.len(), 3);
    assert_eq!(crossings(&routes), 0);
    let start = routes[0][0].0.round() as i64;
    let end = routes[0][1].0.round() as i64;
    for route in &routes {
        assert_eq!(route[0].0.round() as i64, start, "staggered source ports");
        assert_eq!(route[1].0.round() as i64, end, "staggered target ports");
    }
}
