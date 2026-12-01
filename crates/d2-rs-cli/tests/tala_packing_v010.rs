// SPDX-License-Identifier: MPL-2.0
//! TALA packing, tree, hierarchy and decoration rules from
//! d2layouts/d2talalayout at v0.10.0: the lexicographic packing score
//! (packing/score.go), tables that constrain only their own tree component
//! (trees/layout.go), the 3D hexagon's integer back-face offset
//! (layoutgraph/node.go), the directed split-and-rejoin exception
//! (hierarchy/discovery.go) and the solitary exterior icon reserve
//! (Node.OutsideIconReserve), centered parallel branches
//! (centered_branches.go) and tree decoration overhangs (trees/geometry.go).
//! Every expected value is taken from the
//! official v0.10.0 release CLI on arm64.
use std::io::Write;
use std::process::{Command, Stdio};

fn render_tala(source: &str, seed: &str) -> roxmltree::Document<'static> {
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
    let svg: &'static str = String::from_utf8(output.stdout).unwrap().leak();
    roxmltree::Document::parse(svg).unwrap()
}

/// The first rect of every shape group, as `x y width height`.
fn shape_boxes(document: &roxmltree::Document<'_>) -> Vec<String> {
    document
        .descendants()
        .filter(|node| node.has_tag_name("g") && node.attribute("class") == Some("shape"))
        .filter_map(|group| group.descendants().find(|node| node.has_tag_name("rect")))
        .map(|rect| {
            ["x", "y", "width", "height"]
                .map(|name| rect.attribute(name).unwrap())
                .join(" ")
        })
        .collect()
}

/// trees/layout.go: a table marks only the nodes it reaches as terminal, so
/// the disconnected chain is extracted and put back, which moves it to the
/// end of the root's children. BinPack then tries `free` before the chain,
/// and its packing scores worse than the original, which is kept.
#[test]
fn table_constrains_only_its_own_tree_component() {
    let document = render_tala(
        "users: {shape: sql_table; id: int}\n\
         markdown -> code -> ex\n\
         ex: {width: 340; height: 52}\n\
         free: {shape: text; width: 13; height: 24}\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "21 249 86 72",
            "0 0 121 66",
            "21 156 79 66",
            "177 163 340 52"
        ]
    );
}

/// packing/score.go: on an edgeless canvas a fixed exterior caption that
/// covers another tile outranks a smaller footprint.
#[test]
fn packing_ranks_covered_tiles_before_footprint() {
    let document = render_tala(
        "a: \"a very very long automatic caption\" {icon: https://icons.terrastruct.com/essentials%2F004-picture.svg; icon.near: top-left; width: 60; height: 60}\n\
         b: \"fixed outside caption that is wide\" {label.near: outside-top-center; width: 40; height: 40}\n\
         c: \"another wide fixed caption here\" {label.near: outside-bottom-center; width: 40; height: 40}\n\
         d: \"left side caption\" {label.near: outside-left-center; width: 30; height: 30}\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        ["0 40 60 60", "102 0 40 40", "98 60 40 40", "123 131 30 30"]
    );
}

/// layoutgraph/node.go: threeDOffset is the untyped integer constant 15, so
/// a 3D hexagon extends 7 (not 7.5) above its body.
#[test]
fn three_dimensional_hexagon_uses_integer_half_offset() {
    let document = render_tala(
        "x: {style.3d: true}\n\
         y: {shape: hexagon; style.3d: true}\n\
         free: {width: 250; height: 57}\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        ["0 77 68 81", "88 69 66 84", "0 0 250 57"]
    );
}

/// hierarchy/discovery.go: with an authored direction, a branched split and
/// rejoin keeps a hierarchy instead of the ordinary placement.
#[test]
fn directed_split_join_keeps_its_hierarchy() {
    let document = render_tala("direction: right\na -> b\na -> c\nb -> d\nc -> d\n", "1");
    // v0.10.1 face growth widens the terminal columns; the split-join
    // hierarchy is still kept. Boxes from the v0.10.1 release CLI.
    assert_eq!(
        shape_boxes(&document),
        [
            "0 17 53 118",
            "113 0 53 66",
            "113 86 53 66",
            "225 17 54 118"
        ]
    );
}

/// Node.OutsideIconReserve: the only child of a frame reserves its painted
/// exterior icon, including in views that retain a container's children.
#[test]
fn solitary_exterior_icon_reserves_its_painted_size() {
    let document = render_tala(
        "aaaa: {\n  label.near: top-right\n  icon.near: top-left\n  class: icon\n  bbbb: {\n    label.near: outside-top-left\n    icon.near: outside-top-right\n    class: icon\n  }\n}\n\
         cccc: {\n  label.near: top-right\n  icon.near: bottom-left\n  class: icon\n  dddd: {\n    label.near: outside-top-right\n    icon.near: outside-bottom-left\n    class: icon\n  }\n}\n\
         eeeeeeeeeeeeeeeeeee: {\n  label.near: center-right\n  icon.near: center-left\n  class: icon\n  fffffffffff: {\n    label.near: outside-right-center\n    icon.near: outside-left-center\n    class: icon\n  }\n}\n\
         classes: {\n  icon.icon: https://icons.terrastruct.com/essentials/time.svg\n}\n\
         x: {width: 295; height: 57}\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "281 260 270 301",
            "0 260 261 332",
            "0 0 611 240",
            "281 581 295 57",
            "365 395 107 92",
            "79 365 108 92",
            "135 74 132 92"
        ]
    );
}

/// centered_branches.go: a small workflow whose shorter lane sits off center
/// is recomposed as centered parallel branches between its fork and join.
#[test]
fn centered_branches_recompose_an_unbalanced_workflow() {
    let document = render_tala(
        "n0: Node 0\nn0 -> n1\nn0 -> n2\nn1 -> n3\nn2 -> n6\nn3 -> n4\nn4 -> n5\nn5 -> n6\n",
        "1",
    );
    assert_eq!(
        shape_boxes(&document),
        [
            "52 0 93 66",
            "0 108 62 66",
            "134 270 62 66",
            "0 216 62 66",
            "67 540 62 66",
            "0 324 63 66",
            "0 432 62 66"
        ]
    );
}

/// trees/geometry.go: a tree leaf's exterior caption keeps its sibling clear.
#[test]
fn tree_siblings_clear_exterior_captions() {
    let document = render_tala(
        "n5: { label: \"a much longer label here\"; label.near: outside-right-bottom; width: 80 }\n\
         n5 <- n6: a much longer label here\n\
         n6 -> n2\n",
        "2",
    );
    assert_eq!(
        shape_boxes(&document),
        ["129 190 80 61", "288 0 62 66", "438 187 62 66"]
    );
}
