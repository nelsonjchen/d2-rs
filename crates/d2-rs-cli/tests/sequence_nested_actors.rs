// SPDX-License-Identifier: MPL-2.0
//! Sequence diagrams whose actors hold nested diagrams or message-less spans.
//! Expected values come from the D2 v0.10.1 release CLI for the same input.
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(layout: &str, source: &str) -> Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args([&format!("--layout={layout}"), "-", "-"])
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

/// `d` of every connection path, in document order.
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

#[test]
fn grid_actor_keeps_the_nested_dagre_edge_curve() {
    // LayoutNested extracts the grid actor `b`, lays out its cell container
    // `g` with dagre (which sets Edge.IsCurve), and InjectNested appends the
    // nested edges unchanged after d2sequence places the actors.
    let output = run(
        "dagre",
        "shape: sequence_diagram\na -> b\nb: {grid-rows: 2; x.a.b.c -> y; g: {c -> d}}\n",
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains(r#"viewBox="-89 -49 668 886""#));
    assert_eq!(
        routes(&svg),
        [
            "M 355.474289 179.71695 L 266.551421 328.5661",
            "M 361.5 342 C 361.5 380 361.5 400 361.5 436",
            "M 62 598 L 62 735",
            "M 315 598 L 315 735",
            "M 64 666 L 311 666",
        ]
    );
}

#[test]
fn sequence_grids_are_fitted_before_placement_and_restored_for_export() {
    // Pinned Go v0.10.1 amd64. LayoutNested extracts the v2 actor's grid and
    // the legacy message group's grid before placement. The legacy group's
    // injected cells make it render as a regular sequence shape afterward.
    let cases = [
        (
            "shape: sequence-diagram\nclient -> api: request\n\
             grid: {grid-columns: 2; grid-gap: 7; a -> b; c; d}\n",
            "d2-2413401458 d2-svg",
        ),
        (
            "shape: sequence_diagram\na; b; c\na -> b\n\
             grid: {grid-columns: 2; grid-gap: 7; a -> b; c; d}\n",
            "d2-2483363076 d2-svg",
        ),
    ];
    for engine in ["dagre", "elk", "tala"] {
        for (source, class) in cases {
            let output = run(engine, source);
            assert!(
                output.status.success(),
                "{engine}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let svg = String::from_utf8(output.stdout).unwrap();
            let svg = roxmltree::Document::parse(&svg).unwrap();
            assert!(
                svg.descendants()
                    .any(|node| node.has_tag_name("svg") && node.attribute("class") == Some(class)),
                "{engine}: {source}"
            );
        }
    }
}

/// `e.a.b.e` inside the grid actor resolves to the top-level actor `a`, so
/// `a.b.e` is a span without messages (top-left y = +Inf) and its parent span
/// `a.b` gets height math.Max(Inf-Inf, MIN_SPAN_HEIGHT) = NaN.
const MESSAGELESS_SPANS: &str =
    "shape:sequence_diagram\nh->a->m->you can\nyou can{grid-rows:2;e.a.b.e->r;d{e-}}\n";

#[test]
fn messageless_nested_span_height_is_nan_for_tala_routing() {
    // The cross-graph edge is routed by TALA RouteEdges, whose
    // validateD2Objects checks height before the infinite top-left.
    let output = run("tala", MESSAGELESS_SPANS);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap(),
        concat!(
            "warn: -:1:7: shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".\n",
            "err: failed to compile -: D2 object \"b\": height is outside the supported range: NaN\n"
        )
    );
}

#[test]
fn messageless_nested_span_position_is_infinite() {
    for layout in ["dagre", "elk"] {
        let output = run(layout, MESSAGELESS_SPANS);
        assert_eq!(output.status.code(), Some(1), "{layout}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            concat!(
                "warn: -:1:7: shape \"sequence_diagram\" uses the legacy sequence rules and will be removed in D2 1.0. To migrate, use \"sequence-diagram\" and mark message groups with \"shape: edge-group\".\n",
                "err: failed to compile -: object \"a.b\" has invalid position with infinity \
                 value: x=206.000000, y=+Inf\n"
            ),
            "{layout}"
        );
    }
}

#[test]
fn fractional_actor_baselines_measure_groups_before_container_shift() {
    // d2sequence.newSequenceDiagram widens the oval uniformly, retaining a
    // fractional actor baseline. placeGroups measures maxY-minY before
    // Layout calls sd.shift; padding first rounds the nested height to 76.
    // Both complete group rectangles below are from pinned Go on all engines.
    let source = r#"shape: sequence_diagram
a;b;c;d
a -> b
ggg: {
	a -> b: lala
}
group 1: {
  b -> c
	c -> b: ey
  nested guy: {
    c -> b: okay
  }
  b.t1 -> c.t1
  b.t1.t2 -> c.t1
  c.t1 -> b.t1
}
group b: {
  b -> c
	c."what would arnold say"
  c -> b: okay
}
choo: {
  d."this note"
}

probe: hello {shape: oval; style.fill: blue}
"#;
    for engine in ["dagre", "elk", "tala"] {
        let output = run(engine, source);
        assert!(
            output.status.success(),
            "{engine}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let svg = String::from_utf8(output.stdout).unwrap();
        let document = roxmltree::Document::parse(&svg).unwrap();
        let groups = document
            .descendants()
            .filter(|node| {
                node.has_tag_name("rect")
                    && node.attribute("width") == Some("230")
                    && node.attribute("stroke").is_some()
            })
            .map(|node| {
                (
                    node.attribute("x").unwrap(),
                    node.attribute("y").unwrap(),
                    node.attribute("height").unwrap(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            groups,
            [("22", "250", "76"), ("172", "562", "75")],
            "{engine}"
        );
    }
}
