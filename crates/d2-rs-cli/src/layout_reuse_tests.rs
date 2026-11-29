// SPDX-License-Identifier: MPL-2.0
//! d2lib LayoutReuse (layout_reuse.go) through the CLI's board layouts.
use super::*;
use d2_rs_layout::layout_reuse::LayoutSignature;

/// ELK reads a self-loop's border radius when it moves the loop's label
/// clear of a rounded bend (selfloop_label.go:53-61), but the layout-input
/// signature leaves style out, so a step that changes only the radius
/// replays its predecessor's geometry.
const SELF_LOOP_RADIUS_STEPS: &[u8] = b"a -> a: a fairly long loop label text
b
steps: {
  s1: {(a -> a)[0].style.border-radius: 0}
  s2: {(a -> a)[0].style.border-radius: 20}
}
";

fn edge_geometry(input: &[u8], target: &str) -> String {
    let (_, result, _, _) = source_layout(
        input,
        &["--engine=elk".into(), format!("--target={target}")],
    )
    .unwrap();
    format!("{:?} {:?}", result.routes, result.edge_labels)
}

#[test]
fn render_only_step_changes_replay_the_predecessor_geometry() {
    let root = edge_geometry(SELF_LOOP_RADIUS_STEPS, "");
    // s1 replays the root, and s2 replays s1.
    assert_eq!(edge_geometry(SELF_LOOP_RADIUS_STEPS, "steps.s1"), root);
    assert_eq!(edge_geometry(SELF_LOOP_RADIUS_STEPS, "steps.s2"), root);
    // supportsLayoutReuse compares the exact `elk` spelling, so `ELK`
    // lays s2 out and its label moves off the rounded bend.
    let _spelling = LayoutReuseSpelling::enter("ELK");
    assert_ne!(edge_geometry(SELF_LOOP_RADIUS_STEPS, "steps.s2"), root);
}

#[test]
fn layout_input_changes_lay_the_board_out() {
    let input = b"a -> b\nsteps: {s1: {a.width: 300}}\n";
    let (_, root, _, _) = source_layout(input, &["--engine=dagre".into()]).unwrap();
    let (_, step, _, _) = source_layout(
        input,
        &["--engine=dagre".into(), "--target=steps.s1".into()],
    )
    .unwrap();
    assert_ne!(format!("{:?}", root.boxes), format!("{:?}", step.boxes));
}

#[test]
fn signatures_follow_supports_layout_reuse() {
    let graph = |input: &[u8]| source_layout(input, &["--engine=dagre".into()]).unwrap().0;
    let plain = graph(b"a -> b: x\n");
    assert!(LayoutSignature::of(&plain, "dagre").is_some());
    assert!(LayoutSignature::of(&plain, "elk").is_some());
    // Custom spellings and TALA never reuse.
    assert!(LayoutSignature::of(&plain, "Dagre").is_none());
    assert!(LayoutSignature::of(&plain, "tala").is_none());
    // Grid, sequence and constant-near boards restructure their topology.
    for input in [
        &b"grid-columns: 2\na\nb\n"[..],
        b"s: {shape: sequence_diagram; a -> b}\n",
        b"a -> b\nx: {near: top-center}\n",
    ] {
        assert!(LayoutSignature::of(&graph(input), "dagre").is_none());
    }
    // Label text is not a layout input; its dimensions are.
    assert_eq!(
        LayoutSignature::of(&graph(b"a: v1\nb\na -> b: e\n"), "dagre"),
        LayoutSignature::of(&graph(b"a: v2\nb\na -> b: e\n"), "dagre")
    );
    assert_ne!(
        LayoutSignature::of(&graph(b"a: v1\n"), "dagre"),
        LayoutSignature::of(&graph(b"a: a much longer label\n"), "dagre")
    );
}
