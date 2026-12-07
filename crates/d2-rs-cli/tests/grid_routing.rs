// SPDX-License-Identifier: MPL-2.0
use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn elk_grid_routes_against_reinjected_container_labels() {
    // d2layouts.LayoutNested reinjects ELK's selected inside labels before
    // d2grid.Layout calls TraceToShape. The measured outer-container label
    // exceeds its original box, but fits the container after child layout.
    let source =
        "grid-columns: 1\nd -> outer-container\nd: {r: {}}\nouter-container: {d: {r: {}}}\n";
    for (source, route) in [
        (source.to_owned(), "M 125.5 168 L 125.5 202"),
        (format!("grid: {{\n{source}}}\n"), "M 197.5 240 L 197.5 274"),
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
            .args(["--layout=elk", "-", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(source.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let svg = String::from_utf8(output.stdout).unwrap();
        // Pinned Go routes to the container border, then subtracts the four
        // pixel arrow adjustment. A stale outside label clips five pixels early
        // at the implicit root and 36 pixels early within the named grid.
        assert!(svg.contains(&format!("<path d=\"{route}\"")), "{route}");
    }
}

#[test]
fn tala_grid_crossings_route_against_injected_nested_grid_labels() {
    // d2layouts.LayoutNested runs InjectNested (d2layouts.go:785-786), which
    // restores the nested grid root's INSIDE_TOP_CENTER label
    // (d2grid/layout.go:68-69), before edgeRouter routes the restored
    // crossing (d2layouts.go:381). TALA's routeAdditionalEdges treats node
    // labels as obstacles, so the stale INSIDE_MIDDLE_CENTER cell placeholder
    // charges every launch from d1 instead of the hops under the top label.
    let source = "g: { grid-columns: 2; grid-gap: 0; mem; disk: {grid-rows: 1}; net; \
logs: {width: 175; height: 108}; code: {width: 100; height: 40} }\n\
g.cpu -> g.net\ng.disk.d1 -> g.logs\n";
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(
        svg.contains(
            "d=\"M 125 210 L 143 210 S 153 210 153 200 L 153 180 S 153 170 163 170 L 179 170\""
        ),
        "{svg}"
    );
}

#[test]
fn elk_sequence_lifelines_ignore_restored_grid_crossings() {
    // LayoutNested removes crossings that touch an extracted grid actor before
    // d2sequence lays out the parent, then restores and reroutes them. Such a
    // crossing must not consume a message row or extend the actor lifelines.
    let source = "t{d{shape:sequence_diagram\n\
h->sequence diagram.x->you can\n\
you can{grid-rows:2\n\
d{d{}}\n\
n->sequence diagram{class:n}}}}\n";
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=elk", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains("<path d=\"M 124 539 L 124 746\""));
    assert!(!svg.contains("<path d=\"M 124 539 L 124 816\""));
}

#[test]
fn tala_grid_cells_route_at_the_layout_cursor() {
    // d2grid.PlaceCells hands TALA's RouteEdges the cells at the layout
    // cursor (d2grid/layout.go:34-56); fitContainer shifts them afterwards.
    // c7 sits at y=91.33333333333333 there. Rebuilding that frame from the
    // shifted box drops an ulp, and the router then leaves c7 a third of a
    // pixel higher (210.333 instead of 210.666).
    let source = "g: { grid-columns: 3; grid-gap: 20; c0: \"fraud 0\"; c2: \"queue 2\"; \
c3: \"promo 3\\nsms\"; c4: \"promo 4\"; c5: \"users 5\"; c6: \"feature 6\"; c8: \"stream 8\" }\n\
g.c7 -- g.c9\n";
    let mut child = Command::new(env!("CARGO_BIN_EXE_d2-rs"))
        .args(["--layout=tala", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let svg = String::from_utf8(output.stdout).unwrap();
    assert!(svg.contains("<path d=\"M 326 210.666 L 326 226.666\""));
}
