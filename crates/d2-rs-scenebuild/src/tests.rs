// SPDX-License-Identifier: MPL-2.0
//! Contract tests for the native scene builder. Whole-document parity with
//! Go is measured by scripts/scene-scoreboard.py --tier scenebuild; these
//! pin the individual contracts that parity depends on.

use d2_rs_scene::{Matrix, Paint, PaintUnits, Point, Primitive};
use d2_rs_target::Diagram;

use crate::{LinkBudget, Options, build};

fn diagram(value: serde_json::Value) -> Diagram {
    serde_json::from_value(value).expect("diagram JSON")
}

fn probe_options() -> Options {
    Options {
        pad: Some(0),
        appendix: true,
        link_budget: LinkBudget {
            max_regions: 4096,
            max_string_bytes: 1 << 20,
        },
        ..Default::default()
    }
}

fn rectangle(id: &str, x: i64, label: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "type": "rectangle", "pos": {"x": x, "y": 0}, "width": 100, "height": 66,
        "opacity": 1, "strokeWidth": 2, "fill": "B6", "stroke": "B1",
        "label": label, "fontSize": 16, "fontFamily": "DEFAULT", "bold": true, "color": "N1",
        "labelWidth": 40, "labelHeight": 21, "labelPosition": "INSIDE_MIDDLE_CENTER",
        "zIndex": 0, "level": 1
    })
}

#[test]
fn inlined_matrix_point_fuses_the_first_product() {
    // stable/cross_arrowhead: crossTransform.E = -Rotate(pi/4).Point(origin).X
    // + width/2 is exactly 8.5 in Go; fusing the second product instead
    // yields 8.499999999999998.
    let origin = Point::new(8.5, 8.5);
    let rotated = Matrix::rotate(std::f64::consts::PI / 4.0).point(origin);
    assert_eq!(-rotated.x + 8.5, 8.5);
}

#[test]
fn go_folds_untyped_constants_exactly() {
    // -12*math.Pi/180 is rounded once from the exact value.
    assert_ne!(
        -12.0 * std::f64::consts::PI / 180.0,
        -0.209_439_510_239_319_56
    );
}

#[test]
fn build_rejects_nested_boards_and_unknown_themes() {
    let mut nested =
        diagram(serde_json::json!({"name": "", "root": {}, "layers": [{"name": "x", "root": {}}]}));
    assert_eq!(
        build(&nested, &probe_options()).unwrap_err().to_string(),
        "scene: diagram uses unsupported nested boards in a single scene"
    );
    nested.layers = None;
    let options = Options {
        theme_id: Some(12345),
        ..probe_options()
    };
    assert_eq!(
        build(&nested, &options).unwrap_err().to_string(),
        "scene: unknown theme 12345"
    );
}

#[test]
fn shape_label_materializes_glyphs_and_fonts() {
    let d = diagram(serde_json::json!({
        "name": "", "root": {"fill": "N7"}, "shapes": [rectangle("a", 0, "hello")], "connections": []
    }));
    let document = build(&d, &probe_options()).expect("build");
    let root = document.root.as_ref().expect("root");
    let ids: Vec<&str> = root.children().iter().map(|n| n.id.as_str()).collect();
    assert_eq!(ids, ["root:background", "a"]);
    let label = &root.children()[1].children()[1];
    assert_eq!(label.id, "a:label:0");
    let Some(Primitive::TextRun(run)) = &label.primitive else {
        panic!("text run")
    };
    assert_eq!(run.glyphs.as_ref().map(Vec::len), Some(5));
    assert!(document.assets.contains_key("font:SourceSansPro:bold"));
    assert_eq!(document.view_box.width, document.logical_width);
}

#[test]
fn shape_label_viewport_uses_painted_outline_and_rounds_border_labels_outward() {
    // Viewports from v0.10.0 d2scenebuild.Build with zero padding.
    for (kind, position, three_dee, multiple, viewport) in [
        (
            "rectangle",
            "BORDER_BOTTOM_CENTER",
            false,
            false,
            [-1.0, -1.0, 102.0, 78.0],
        ),
        (
            "rectangle",
            "BORDER_TOP_CENTER",
            false,
            false,
            [-1.0, -11.0, 102.0, 78.0],
        ),
        (
            "rectangle",
            "BORDER_RIGHT_MIDDLE",
            true,
            false,
            [-1.0, -17.0, 137.0, 84.0],
        ),
        (
            "rectangle",
            "OUTSIDE_TOP_RIGHT",
            false,
            true,
            [-1.0, -36.0, 113.0, 103.0],
        ),
        (
            "hexagon",
            "OUTSIDE_RIGHT_MIDDLE",
            true,
            false,
            [-1.0, -9.0, 162.0, 76.0],
        ),
        (
            "rectangle",
            "INSIDE_MIDDLE_CENTER",
            false,
            false,
            [-1.0, -1.0, 102.0, 68.0],
        ),
    ] {
        let mut shape = rectangle("a", 0, "hello");
        shape["type"] = kind.into();
        shape["labelPosition"] = position.into();
        shape["labelWidth"] = 41.into();
        shape["3d"] = three_dee.into();
        shape["multiple"] = multiple.into();
        let d = diagram(serde_json::json!({"root": {"fill": "N7"}, "shapes": [shape]}));
        let view = build(&d, &probe_options()).unwrap().view_box;
        assert_eq!(
            [view.x, view.y, view.width, view.height],
            viewport,
            "{kind} {position}"
        );
    }
}

#[test]
fn moving_connection_icons_sample_a_steady_stream() {
    // d2scenebuild.TestConnectionIconStreamSamples: the painted route starts
    // at x=22 and runs to x=78, with one launch every 200 ms.
    let shape = |id, x| {
        serde_json::json!({
            "id": id, "type": "rectangle", "pos": {"x": x, "y": 0},
            "width": 20, "height": 20, "opacity": 1,
            "fill": "#fff", "stroke": "#000", "strokeWidth": 2
        })
    };
    let d = diagram(serde_json::json!({
        "root": {"fill": "#fff"},
        "shapes": [shape("a", 0), shape("b", 80)],
        "connections": [{
            "id": "a-b", "src": "a", "dst": "b", "srcArrow": "none", "dstArrow": "none",
            "route": [{"x": 20, "y": 10}, {"x": 80, "y": 10}],
            "stroke": "#f00", "strokeWidth": 2, "borderRadius": 10, "opacity": 1,
            "iconShape": "circle", "iconAnimation": {"rate": 5}
        }]
    }));
    let document = build(&d, &probe_options()).unwrap();
    let frame = d2_rs_raster::FrameOptions {
        scale: 1.0,
        max_width: 256,
        max_height: 256,
        max_pixels: 65_536,
        max_nodes: 100,
        max_depth: 32,
        max_path_commands: 1000,
        max_animation_tracks: 4,
        max_animation_keyframes: 8,
        max_text_runes_per_run: 100,
        max_font_faces_per_text: 4,
        max_text_coverage_checks: 100,
        max_text_shaping_runs: 100,
        max_assets: 4,
        max_asset_bytes: 10_000,
        max_decoded_asset_bytes: 10_000,
        max_import_depth: 32,
        max_offscreen_bytes: 1_000_000,
        max_even_odd_clip_work: 1_000_000,
        max_scanline_work: 1_000_000,
        ..Default::default()
    };
    for (time, dots, clear) in [
        (0, &[22, 58][..], &[40][..]),
        (50_000_000, &[31, 67][..], &[45][..]),
        (150_000_000, &[49][..], &[30, 70][..]),
        (200_000_000, &[22, 58][..], &[40][..]),
    ] {
        let image = d2_rs_raster::render(
            &document,
            &d2_rs_raster::FrameOptions {
                time,
                ..frame.clone()
            },
        )
        .unwrap();
        let green = |x: i64| {
            let x = (x - document.view_box.x as i64) as usize;
            let y = (13 - document.view_box.y as i64) as usize;
            image.pix[y * image.stride + x * 4 + 1]
        };
        for &x in dots {
            assert!(green(x) <= 10, "expected red dot at {x} at {time} ns");
        }
        for &x in clear {
            assert!(
                green(x) >= 240,
                "expected clear background at {x} at {time} ns"
            );
        }
    }
}

#[test]
fn moving_icon_caption_uses_current_endpoint_strokes() {
    // The elbow from v0.10.1 d2target.TestOutsideCaptionClearsPaintedEndpoints
    // with a triangle icon. Go's caption clears the new endpoint insets when
    // a playback frame changes the shape strokes.
    for (stroke_width, y) in [(1, 295.0), (15, 302.0)] {
        let shape = |id, x| {
            serde_json::json!({
                "id": id, "type": "rectangle", "pos": {"x": x, "y": 0},
                "width": 20, "height": 20, "opacity": 1, "fill": "#fff",
                "stroke": "#000", "strokeWidth": stroke_width
            })
        };
        let d = diagram(serde_json::json!({
            "root": {"fill": "#fff"},
            "shapes": [shape("src", 0), shape("dst", 40)],
            "connections": [{
                "id": "wire", "src": "src", "dst": "dst", "srcArrow": "none", "dstArrow": "arrow",
                "route": [{"x": 129, "y": 278}, {"x": 202, "y": 278}, {"x": 202, "y": 259}],
                "stroke": "#f00", "strokeWidth": 15, "borderRadius": 10, "opacity": 1,
                "iconShape": "triangle", "iconAnimation": {},
                "label": "Data in", "labelPosition": "OUTSIDE_BOTTOM_CENTER",
                "labelWidth": 47, "labelHeight": 21, "fontSize": 16, "fontFamily": "DEFAULT",
                "link": "https://example.com"
            }]
        }));
        let document = build(&d, &probe_options()).unwrap();
        let region = &document.links.as_ref().unwrap()[0].r#box;
        assert_eq!((region.x, region.y), (152.0, y));
        assert_eq!(crate::diagram_bounds(&d)[3], y as i64 + 21);
    }
}

#[test]
fn horizontal_gradient_connection_paints_the_shaft_and_arrowhead_in_route_space() {
    // Pinned v0.10.0 d2scenebuild.TestConnectionPulsePaintsShaftAndArrowheadOnce.
    let d = diagram(serde_json::json!({
        "root": {"fill": "#fff"},
        "shapes": [
            {"id": "a", "type": "rectangle", "pos": {"x": 0, "y": 0}, "width": 20, "height": 20,
             "fill": "#fff", "stroke": "#000", "strokeWidth": 2, "opacity": 1},
            {"id": "b", "type": "rectangle", "pos": {"x": 80, "y": 0}, "width": 20, "height": 20,
             "fill": "#fff", "stroke": "#000", "strokeWidth": 2, "opacity": 1}
        ],
        "connections": [{
            "id": "a-b", "src": "a", "dst": "b", "route": [{"x": 20, "y": 10}, {"x": 80, "y": 10}],
            "srcArrow": "none", "dstArrow": "triangle", "strokeWidth": 4, "borderRadius": 10, "opacity": 1,
            "stroke": "linear-gradient(to right, #466477 70%, orange 70%, orange 85%, #466477 85%)"
        }]
    }));
    let doc = build(&d, &probe_options()).unwrap();
    let frame = d2_rs_raster::render(
        &doc,
        &d2_rs_raster::FrameOptions {
            scale: 1.0,
            max_width: 1000,
            max_height: 1000,
            max_pixels: 1_000_000,
            max_nodes: 100,
            max_depth: 32,
            max_path_commands: 1000,
            max_animation_tracks: 3,
            max_animation_keyframes: 9,
            max_assets: 10,
            max_asset_bytes: 10000,
            max_decoded_asset_bytes: 10000,
            max_import_depth: 32,
            max_offscreen_bytes: 100000,
            max_even_odd_clip_work: 1000000,
            ..Default::default()
        },
    )
    .unwrap();
    for (x, y, rgba) in [
        (38, 10, [70, 100, 119, 255]),
        (66, 6, [255, 165, 0, 255]),
        (75, 10, [70, 100, 119, 255]),
    ] {
        let pixel = (y - doc.view_box.y as i32) as usize * frame.stride
            + (x - doc.view_box.x as i32) as usize * 4;
        assert_eq!(frame.pix[pixel..pixel + 4], rgba, "pixel at ({x}, {y})");
    }
}

#[test]
fn crossing_masks_only_the_lower_shaft_when_the_upper_stroke_is_visible() {
    // v0.10.0 d2target/connection_crossings.go and d2scenebuild/connection.go.
    for (stroke, has_gap) in [
        ("blue", true),
        (
            "linear-gradient(transparent 0%, transparent 25%, blue)",
            false,
        ),
    ] {
        let d = diagram(serde_json::json!({
            "root": {"fill": "#fff"},
            "shapes": [rectangle("bounds", 0, "")],
            "connections": [
                {"id": "upper", "stroke": stroke, "strokeWidth": 4, "opacity": 1, "zIndex": 1,
                 "srcArrow": "none", "dstArrow": "none", "route": [{"x": 50, "y": 0}, {"x": 50, "y": 100}]},
                {"id": "lower", "stroke": "red", "strokeWidth": 4, "opacity": 1, "zIndex": 0,
                 "srcArrow": "none", "dstArrow": "triangle", "route": [{"x": 0, "y": 50}, {"x": 100, "y": 50}]}
            ]
        }));
        let doc = build(&d, &probe_options()).unwrap();
        let nodes = doc.root.as_ref().unwrap().children();
        let lower = nodes.iter().find(|n| n.id == "lower").unwrap().children();
        let upper = nodes.iter().find(|n| n.id == "upper").unwrap().children();
        assert!(upper[0].mask.is_none());
        assert!(lower[1].mask.is_none(), "the arrowhead has its own paint");
        let mask = lower[0].mask.as_ref();
        assert_eq!(mask.is_some(), has_gap);
        if let Some(mask) = mask {
            let mask_children = mask.root.as_ref().unwrap().children();
            assert_eq!(mask_children.len(), 2);
            let Some(Primitive::Ellipse(gap)) = &mask_children[1].primitive else {
                panic!("expected a circular opening")
            };
            assert_eq!(gap.center, Point::new(50.0, 50.0));
            assert_eq!((gap.radius_x, gap.radius_y), (10.0, 10.0));
        }
    }
}

#[test]
fn metadata_requires_a_link_budget() {
    let mut shape = rectangle("a", 0, "x");
    shape["link"] = "https://example.com".into();
    let d = diagram(serde_json::json!({"name": "", "root": {}, "shapes": [shape]}));
    let options = Options {
        link_budget: LinkBudget::default(),
        ..probe_options()
    };
    assert_eq!(
        build(&d, &options).unwrap_err().to_string(),
        "scene: options field \"linkBudget\" has invalid value {0 0}: must provide positive MaxRegions and MaxStringBytes for link/tooltip metadata"
    );
    let options = Options {
        scale: Some(0.5),
        ..probe_options()
    };
    let document = build(&d, &options).expect("build");
    let links = document.links.expect("links");
    assert_eq!(links[0].url, "https://example.com");
    // D2 v0.10.0 uses the raw link when PrettyLink is empty
    // (d2target/d2target.go:968 and d2scenebuild/metadata.go:77).
    let ids: Vec<&str> = document
        .root
        .as_ref()
        .unwrap()
        .children()
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert!(ids.contains(&"appendix:shape:0:link") && ids.contains(&"appendix"));
    assert_eq!(
        document.logical_width,
        (document.view_box.width * 0.5).ceil()
    );
    assert_eq!(
        document.logical_height,
        (document.view_box.height * 0.5).ceil()
    );
    // A tooltip adds an appendix row, which numbers both badges.
    let mut shape = rectangle("a", 0, "x");
    shape["link"] = "https://example.com".into();
    shape["tooltip"] = "tip".into();
    let d = diagram(serde_json::json!({"name": "", "root": {}, "shapes": [shape]}));
    let document = build(&d, &probe_options()).expect("build");
    let ids: Vec<&str> = document
        .root
        .as_ref()
        .unwrap()
        .children()
        .iter()
        .map(|n| n.id.as_str())
        .collect();
    assert!(
        ids.contains(&"appendix:shape:0:tooltip")
            && ids.contains(&"appendix:shape:0:link")
            && ids.contains(&"appendix")
    );
}

#[test]
fn board_link_targets_are_classified() {
    let mut a = rectangle("a", 0, "x");
    a["link"] = "root.layers.x".into();
    let d = diagram(serde_json::json!({"name": "", "root": {}, "shapes": [a]}));
    let links = build(&d, &probe_options()).unwrap().links.unwrap();
    assert_eq!(
        (links[0].url.as_str(), links[0].target.as_str()),
        ("", "root.layers.x")
    );
}

#[test]
fn dangerous_links_follow_master_normalization() {
    use crate::markdown::{is_dangerous_link, safe_markdown_link};
    assert!(is_dangerous_link("java\tscript:alert(1)"));
    assert!(is_dangerous_link("&#106;avascript:alert(1)"));
    assert!(is_dangerous_link("%6Aavascript:alert(1)"));
    assert!(!is_dangerous_link("https://d2lang.com"));
    assert_eq!(safe_markdown_link("  root.html "), "root.html");
}

#[test]
fn builtin_paper_pattern_matches_its_topology() {
    let source = crate::pattern_sources::shared_paper_pattern_source().expect("paper source");
    assert_eq!(
        source.paths.len(),
        crate::pattern_sources::PAPER_PATTERN_PATH_COUNT
    );
    let commands: usize = source.paths.iter().map(|p| p.commands.len()).sum();
    assert_eq!(
        commands,
        crate::pattern_sources::PAPER_PATTERN_COMMAND_COUNT
    );
    assert_eq!(
        crate::pattern_sources::shared_sketch_streak_commands()
            .expect("streak")
            .len(),
        687
    );
    let grain = crate::pattern_sources::shared_grain_pattern_source().expect("grain source");
    assert_eq!(grain.png.len(), 19079);
    assert_eq!(grain.pixel_width, 466);
    assert_eq!(grain.pixel_height, 349);
    assert_eq!(grain.decoded_bytes, 466 * 349 * 4);
}

#[test]
fn svg_path_parser_resolves_relative_and_smooth_commands() {
    use crate::svgimport_path::{PathLimits, parse_path};
    use d2_rs_scene::PathCommandKind;
    let limits = || PathLimits {
        max_bytes: 1024,
        max_commands: 64,
    };
    let commands = parse_path("t", "m1 2 l3 4 h1 v-1 s1 1 2 2 z", limits()).expect("path");
    let kinds: Vec<PathCommandKind> = commands.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        [
            PathCommandKind::MOVE,
            PathCommandKind::LINE,
            PathCommandKind::LINE,
            PathCommandKind::LINE,
            PathCommandKind::CUBIC,
            PathCommandKind::CLOSE
        ]
    );
    assert_eq!(commands[1].p1, Point::new(4.0, 6.0));
    // A smooth cubic after a line uses the current point as its control.
    assert_eq!(commands[4].p1, Point::new(5.0, 5.0));
    assert_eq!(
        parse_path("t", "M,1 2", limits()).unwrap_err(),
        "d2svgimport: t path byte 1: comma is not allowed before a command's first argument"
    );
    assert_eq!(
        parse_path("", "M0 0 L1", limits()).unwrap_err(),
        "d2svgimport: SVG asset path byte 7: expected a finite number"
    );
}

#[test]
fn gradients_become_typed_paints() {
    let mut a = rectangle("a", 0, "");
    a["fill"] = "linear-gradient(to right, red 0%, #0000ff 100%)".into();
    let d = diagram(serde_json::json!({"name": "", "root": {}, "shapes": [a]}));
    let document = build(&d, &probe_options()).unwrap();
    let outline = &document.root.as_ref().unwrap().children()[1].children()[0];
    let Some(Primitive::Rect(rect)) = &outline.primitive else {
        panic!("rect")
    };
    let Some(d2_rs_scene::Paint::LinearGradient(gradient)) = &rect.fill else {
        panic!("gradient")
    };
    assert_eq!(
        (gradient.start, gradient.end),
        (Point::new(0.0, 0.5), Point::new(1.0, 0.5))
    );
    assert_eq!(
        gradient.stops[1].color,
        d2_rs_scene::Nrgba::new(0, 0, 255, 255)
    );
}

#[test]
fn latex_admission_matches_go() {
    let mut a = rectangle("a", 0, "\\frac{1}{2}");
    a["language"] = "latex".into();
    let d = diagram(serde_json::json!({"name": "", "root": {}, "shapes": [a]}));
    assert_eq!(
        build(&d, &probe_options()).unwrap_err().to_string(),
        "scene: shape \"a\" uses unsupported label language latex without configured SVG import limits"
    );
    let deep = "{".repeat(129);
    assert_eq!(
        crate::latex::validate_latex_input("shape \"a\"", &deep)
            .unwrap_err()
            .to_string(),
        "scene: shape \"a\" latex group nesting depth 129 exceeds limit 128"
    );
}

#[test]
fn sketch_ordinary_shapes_keep_typed_paths_and_split_streaks() {
    use d2_rs_scene::{FillRule, Paint, PathCommandKind};
    // d2scenebuild/sketch_shapes.go:115–200,862–918: two rough sets,
    // followed by a streak overlay with 85 subpaths in 84 local primitives.
    let d = diagram(serde_json::json!({
        "root": {}, "shapes": [rectangle("a", 0, "")]
    }));
    let options = Options {
        sketch: true,
        sketch_budget: crate::SketchBudget {
            max_operation_sets: 2,
            max_operations: 1000,
            max_path_commands: 1000,
        },
        ..probe_options()
    };
    let document = build(&d, &options).unwrap();
    let shape = &document.root.as_ref().unwrap().children()[1];
    assert_eq!(shape.children().len(), 3);
    assert_eq!(shape.children()[0].id, "a:sketch:set:0");
    assert_eq!(shape.children()[1].id, "a:sketch:set:1");
    let Some(Primitive::Rect(overlay)) = &shape.children()[2].primitive else {
        panic!("streak rectangle")
    };
    let Some(Paint::PatternPaint(pattern)) = &overlay.fill else {
        panic!("streak paint")
    };
    let streaks = pattern.root.as_ref().unwrap().children();
    assert_eq!(streaks.len(), 84);
    let commands: Vec<_> = streaks
        .iter()
        .flat_map(|n| {
            let Some(Primitive::Path(p)) = &n.primitive else {
                panic!("streak path")
            };
            assert_eq!(p.fill_rule, FillRule::EVEN_ODD);
            assert_eq!(p.commands.last().unwrap().kind, PathCommandKind::CLOSE);
            p.commands.iter()
        })
        .collect();
    assert_eq!(
        commands
            .iter()
            .filter(|c| c.kind == PathCommandKind::MOVE)
            .count(),
        85
    );
    let Some(Primitive::Path(compound)) = &streaks[16].primitive else {
        panic!("compound path")
    };
    assert_eq!(
        compound
            .commands
            .iter()
            .filter(|c| c.kind == PathCommandKind::MOVE)
            .count(),
        2
    );
    assert_eq!(commands.len(), 687);

    // sketch_shapes.go:464–560: 3D faces stay precise; multiple uses a
    // precise duplicate; double borders use two rough outlines and one streak.
    let mut options = options.clone();
    options.sketch_budget.max_operation_sets = 4;
    for (effect, ids) in [
        (
            serde_json::json!({"3d": true}),
            vec!["a:3d-main", "a:3d-sides", "a:3d-border"],
        ),
        (
            serde_json::json!({"multiple": true}),
            vec![
                "a:multiple",
                "a:main:sketch:set:0",
                "a:main:sketch:set:1",
                "a:main:sketch:streak:0",
            ],
        ),
        (
            serde_json::json!({"double-border": true}),
            vec![
                "a:double-border:outer:sketch:set:0",
                "a:double-border:outer:sketch:set:1",
                "a:double-border:inner:sketch:set:0",
                "a:double-border:inner:sketch:set:1",
                "a:double-border:streak:0",
            ],
        ),
    ] {
        let mut value = rectangle("a", 0, "");
        value
            .as_object_mut()
            .unwrap()
            .extend(effect.as_object().unwrap().clone());
        let d = diagram(serde_json::json!({"root": {}, "shapes": [value]}));
        let document = build(&d, &options).unwrap();
        let shape = &document.root.as_ref().unwrap().children()[1];
        assert_eq!(
            shape
                .children()
                .iter()
                .map(|n| n.id.as_str())
                .collect::<Vec<_>>(),
            ids
        );
    }

    // sketch_shapes.go:592–733: structured headers and separators use rough
    // geometry; class streaks cover the header, table streaks the whole box.
    options.sketch_budget.max_operation_sets = 5;
    for (kind, ids) in [
        (
            "class",
            vec![
                "a:outline:sketch:set:0",
                "a:outline:sketch:set:1",
                "a:class-header:sketch:set:0",
                "a:class-header:sketch:set:1",
                "a:class-header:streak:0",
                "a:class-separator:sketch:set:0",
            ],
        ),
        (
            "sql-table",
            vec![
                "a:outline:sketch:set:0",
                "a:outline:sketch:set:1",
                "a:table-header:sketch:set:0",
                "a:table-header:sketch:set:1",
                "a:table:streak:0",
            ],
        ),
    ] {
        let mut value = rectangle("a", 0, "");
        value["type"] = kind.into();
        let d = diagram(serde_json::json!({"root": {}, "shapes": [value]}));
        let document = build(&d, &options).unwrap();
        let children = document.root.as_ref().unwrap().children()[1].children();
        assert_eq!(
            children.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(),
            ids
        );
        if kind == "class" {
            let Some(Primitive::Path(separator)) = &children.last().unwrap().primitive else {
                panic!("rough separator")
            };
            assert!(separator.fill.is_some());
            assert!(separator.stroke.is_none());
        }
    }

    // sketch_connection.go: preserve the route ID and mask, roughen every
    // arrowhead at both endpoints, and retain precise animated split tracks.
    options.sketch_budget = crate::SketchBudget {
        max_operation_sets: 1000,
        max_operations: 10000,
        max_path_commands: 10000,
    };
    let arrowheads = [
        "arrow",
        "triangle",
        "unfilled-triangle",
        "line",
        "filled-diamond",
        "diamond",
        "filled-circle",
        "circle",
        "cross",
        "filled-box",
        "box",
        "cf-one",
        "cf-many",
        "cf-one-required",
        "cf-many-required",
    ];
    for arrowhead in arrowheads {
        for animated in [false, true] {
            let d = diagram(serde_json::json!({
                "root": {}, "shapes": [rectangle("a", 0, ""), rectangle("b", 200, "")],
                "connections": [{"id":"edge", "src":"a", "dst":"b",
                    "srcArrow":arrowhead,"dstArrow":arrowhead,"stroke":"N1",
                    "strokeWidth":2,"opacity":1,"animated":animated,
                    "label":"edge","fontSize":16,"fontFamily":"DEFAULT","color":"N1",
                    "labelWidth":32,"labelHeight":18,"labelPosition":"INSIDE_MIDDLE_CENTER",
                    "route":[{"x":100,"y":33},{"x":200,"y":33}]}]
            }));
            let document = build(&d, &options).unwrap();
            let group = document
                .root
                .as_ref()
                .unwrap()
                .children()
                .iter()
                .find(|n| n.id == "edge")
                .unwrap();
            let geometry = &group.children()[0];
            assert!(geometry.mask.is_some());
            let ids: Vec<_> = geometry.children().iter().map(|n| n.id.as_str()).collect();
            if animated {
                assert_eq!(
                    ids,
                    [
                        "edge:path:reverse",
                        "edge:src-arrowhead",
                        "edge:path:forward",
                        "edge:dst-arrowhead"
                    ]
                );
                let precise = build(
                    &d,
                    &Options {
                        sketch: false,
                        ..options.clone()
                    },
                )
                .unwrap();
                let precise_group = precise
                    .root
                    .as_ref()
                    .unwrap()
                    .children()
                    .iter()
                    .find(|n| n.id == "edge")
                    .unwrap();
                for index in [0, 2] {
                    let actual = &geometry.children()[index];
                    let expected = &precise_group.children()[0].children()[index];
                    assert_eq!(actual.primitive, expected.primitive);
                    assert_eq!(actual.animations, expected.animations);
                }
            } else {
                assert_eq!(
                    ids,
                    ["edge:path", "edge:src-arrowhead", "edge:dst-arrowhead"]
                );
                let Some(Primitive::Path(path)) = &geometry.children()[0].primitive else {
                    panic!("rough route")
                };
                assert_eq!(path.commands.len(), 4);
            }
            for arrow in geometry
                .children()
                .iter()
                .filter(|n| n.id.ends_with("arrowhead"))
            {
                assert!(matches!(arrow.primitive, Some(Primitive::Path(_))));
            }
        }
    }
}

#[test]
fn sketch_admission_accounts_for_rough_sets_and_shared_streak_commands() {
    let mut shapes = vec![rectangle("a", 0, ""), rectangle("b", 200, "")];
    for s in &mut shapes {
        s["fill"] = "#ffffff".into();
    }
    let d = diagram(serde_json::json!({"root": {}, "shapes": shapes}));
    let mut options = Options {
        sketch: true,
        sketch_budget: crate::SketchBudget {
            max_operation_sets: 4,
            max_operations: 1000,
            max_path_commands: 727,
        },
        ..probe_options()
    };
    // Each rough rectangle retains 20 commands (4 fill + 16 outline).
    // The 687-command same-category streak pattern is charged once.
    let document = build(&d, &options).unwrap();
    let shapes = &document.root.as_ref().unwrap().children()[1..];
    let roots: Vec<_> = shapes
        .iter()
        .map(|shape| {
            let Some(Primitive::Rect(overlay)) = &shape.children().last().unwrap().primitive else {
                panic!("streak rectangle")
            };
            let Some(d2_rs_scene::Paint::PatternPaint(pattern)) = &overlay.fill else {
                panic!("streak paint")
            };
            pattern.root.as_ref().unwrap()
        })
        .collect();
    assert!(std::sync::Arc::ptr_eq(roots[0], roots[1]));
    // Pinned d2raster.Render on these two rectangles reports this work with
    // MaxEvenOddClipWork=1. Deep-copying the streak root charges it twice.
    let mut frame = d2_rs_raster::FrameOptions {
        scale: 1.0,
        max_width: 32_768,
        max_height: 32_768,
        max_pixels: 64 * 1024 * 1024,
        max_nodes: 1_000_000,
        max_depth: 1_024,
        max_path_commands: 10_000_000,
        max_text_runes_per_run: 100_000,
        max_font_faces_per_text: 64,
        max_text_coverage_checks: 10_000_000,
        max_text_shaping_runs: 100_000,
        max_animation_tracks: 1_000_000,
        max_animation_keyframes: 10_000_000,
        max_assets: 4_096,
        max_asset_bytes: 512 * 1024 * 1024,
        max_decoded_asset_bytes: 512 * 1024 * 1024,
        max_import_depth: 1_024,
        max_offscreen_bytes: 512 * 1024 * 1024,
        max_even_odd_clip_work: 1,
        max_scanline_work: 4_000_000_000,
        ..Default::default()
    };
    assert_eq!(
        d2_rs_raster::preflight(&document, &frame)
            .unwrap_err()
            .to_string(),
        "d2raster: even-odd clip work 3354352 exceeds limit 1"
    );
    frame.max_even_odd_clip_work = 3_354_352;
    d2_rs_raster::preflight(&document, &frame).unwrap();
    options.sketch_budget.max_path_commands -= 1;
    assert_eq!(
        build(&d, &options).unwrap_err().to_string(),
        "scene: shape \"b\" sketch path command count exceeds limit 726"
    );
    options.sketch_budget.max_path_commands = 1000;
    options.sketch_budget.max_operation_sets = 3;
    assert_eq!(
        build(&d, &options).unwrap_err().to_string(),
        "scene: shape \"b\" sketch geometry: d2sketch: rough operation set count 2 exceeds limit 1"
    );
    options.sketch_budget.max_operation_sets = 4;
    build(&d, &options).unwrap();
}

#[test]
fn catalog_embedded_raster_whitespace_and_independent_decoded_budget() {
    // Upstream 8558856dc TestIconResourceLimitsAndVisibility.
    use base64::Engine as _;
    let bitmap = d2_rs_raster::NrgbaImage {
        rect: d2_rs_raster::Rect::new(0, 0, 16, 16),
        stride: 64,
        pix: [0, 255, 0, 255].repeat(256),
    };
    let png = d2_rs_raster::encode_png_default(&bitmap).unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(png);
    let source = format!(
        r#"<svg width="8" height="8"><image width="8" height="8" href="data:image/png;base64,{}
{}"/></svg>"#,
        &encoded[..4],
        &encoded[4..]
    );
    let limits = [
        source.len(),
        32,
        2048,
        4096,
        source.len(),
        16384,
        512,
        8,
        512,
    ];
    let import = |decoded| {
        d2_rs_math::svg_import::import_labeled_with_decoded_limit(
            "icon",
            source.as_bytes(),
            limits,
            None,
            decoded,
            None,
        )
    };
    assert!(matches!(
        import(1024).unwrap(),
        d2_rs_math::svg_import::Outcome::Imported(_)
    ));
    assert!(
        import(1023)
            .err()
            .unwrap()
            .contains("embedded raster decoded bytes exceed limit 1023")
    );
    assert!(source.len() < 1024);
    assert!(import(0).is_err(), "zero retains the source-byte fallback");
}

#[test]
fn data_uri_decoding_matches_go_padding_and_escape_rules() {
    use base64::Engine as _;

    let resolver = crate::RasterImageResolver::new_data_only(crate::ImageAssetLimits {
        max_fetched_bytes: 4096,
        max_encoded_bytes: 4096,
        max_decompressed_bytes: 4096,
        max_svg_bytes: 4096,
        max_decoded_width: 16,
        max_decoded_height: 16,
        max_decoded_pixels: 256,
        max_assets: 16,
        max_cumulative_encoded_bytes: 4096,
        max_cumulative_decoded_bytes: 4096,
    })
    .unwrap();
    let mut svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="2"/>"#.to_vec();
    svg.resize(svg.len().next_multiple_of(3) + 1, b' ');

    for padding in [2, 1] {
        let mut encoded = base64::engine::general_purpose::STANDARD.encode(&svg);
        let last_symbol = encoded.len() - padding - 1;
        let alphabet = base64::alphabet::STANDARD.as_str();
        let index = alphabet
            .find(char::from(encoded.as_bytes()[last_symbol]))
            .unwrap();
        encoded.replace_range(last_symbol..=last_symbol, &alphabet[index + 1..index + 2]);
        for payload in [encoded.as_str(), encoded.trim_end_matches('=')] {
            let asset = resolver
                .resolve_with_context(&format!("data:image/svg+xml;base64,{payload}"), None)
                .unwrap();
            assert_eq!(asset.resource.data.as_ref(), svg);
        }
        svg.push(b' ');
    }

    let prefix = "QUJD".repeat(256);
    for (payload, offset) in [
        ("AAAAQ".to_owned(), 0),
        ("TQ=".to_owned(), 2),
        ("AA=A".to_owned(), 2),
        ("TQ==AA==".to_owned(), 4),
        (format!("{prefix}AA=A"), 2),
        (format!("%0D%0A{prefix}AA=A"), 6),
    ] {
        let issue = resolver
            .resolve_with_context(&format!("data:image/png;base64,{payload}"), None)
            .unwrap_err();
        assert_eq!(
            issue.message,
            format!(
                "imageasset: load \"data:image/png\": decode data URI base64: illegal base64 data at input byte {offset}"
            )
        );
    }
    for (payload, message) in [
        ("%0", "incomplete percent escape"),
        ("%G1", "invalid percent escape"),
        ("%+1", "invalid percent escape"),
    ] {
        let issue = resolver
            .resolve_with_context(&format!("data:image/png,{payload}"), None)
            .unwrap_err();
        assert_eq!(
            issue.message,
            format!("imageasset: load \"data:image/png\": decode data URI escapes: {message}")
        );
    }
    assert_eq!(resolver.usage().assets, 4);
}

#[test]
fn catalog_radial_gradient_pixels() {
    // Upstream 8558856dc TestIconGradientCoordinatesAndPixels radial case.
    let source = r##"<svg viewBox="0 0 40 40"><radialGradient id="r"><stop stop-color="red"/><stop offset="100%" stop-color="blue"/></radialGradient><rect x="4" y="4" width="32" height="32" fill="url(#r)"/></svg>"##;
    let frame = render_catalog_svg(source);
    let pixel =
        |x: usize, y: usize| &frame.pix[y * frame.stride + x * 4..y * frame.stride + x * 4 + 4];
    let center = pixel(20, 20);
    let rim = pixel(35, 20);
    assert!(center[0] > 235 && center[3] == 255, "{center:?}");
    assert!(rim[2] > 240 && rim[3] == 255, "{rim:?}");
}

fn render_catalog_svg(source: &str) -> d2_rs_raster::NrgbaImage {
    let d2_rs_math::svg_import::Outcome::Imported(imported) =
        d2_rs_math::svg_import::import_labeled(
            "icon",
            source.as_bytes(),
            [262144, 32, 2048, 4096, 262144, 16384, 512, 8, 512],
            None,
            None,
        )
        .unwrap()
    else {
        panic!("pending")
    };
    let d2_rs_scene::Asset::VectorAsset {
        view_box,
        root: Some(root),
    } = crate::svgimport::vector_asset("icon", imported)
    else {
        panic!("vector")
    };
    let document = d2_rs_scene::Document::new(view_box, *root);
    d2_rs_raster::render(
        &document,
        &d2_rs_raster::FrameOptions {
            scale: 1.,
            max_width: 100,
            max_height: 100,
            max_pixels: 10000,
            max_nodes: 100,
            max_depth: 32,
            max_path_commands: 1000,
            max_animation_tracks: 100,
            max_animation_keyframes: 100,
            max_assets: 10,
            max_asset_bytes: 10000,
            max_decoded_asset_bytes: 10000,
            max_import_depth: 32,
            max_offscreen_bytes: 100000,
            max_even_odd_clip_work: 1000000,
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn catalog_chained_clip_transforms_intersect() {
    // Upstream 8558856dc TestIconNestedClipTransformsIntersect.
    let frame = render_catalog_svg(
        r##"<svg viewBox="0 0 24 24"><clipPath id="upper"><rect width="20" height="7"/></clipPath><clipPath id="both" transform="translate(3 4)" clip-path="url(#upper)"><rect width="9" height="18"/></clipPath><rect transform="translate(2 1)" width="20" height="20" clip-path="url(#both)" fill="red"/></svg>"##,
    );
    let alpha = |x: usize, y: usize| frame.pix[y * frame.stride + x * 4 + 3];
    assert_eq!(
        (
            alpha(6, 6),
            alpha(13, 11),
            alpha(4, 7),
            alpha(8, 12),
            alpha(14, 6)
        ),
        (255, 255, 0, 0, 0)
    );
}

fn separator_ids(shape: serde_json::Value, sketch: bool) -> Vec<String> {
    let d = diagram(serde_json::json!({"root": {}, "shapes": [shape]}));
    let mut options = probe_options();
    options.sketch = sketch;
    options.sketch_budget = crate::SketchBudget {
        max_operation_sets: 100,
        max_operations: 1000,
        max_path_commands: 1000,
    };
    let document = build(&d, &options).unwrap();
    document.root.unwrap().children()[1]
        .children()
        .iter()
        .map(|node| node.id.clone())
        .filter(|id| id.contains("separator"))
        .collect()
}

fn structured(kind: &str, stroke_width: i64, fill: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "t",
        "type": kind,
        "pos": {"x": 10, "y": 20},
        "width": 200,
        "height": 72,
        "opacity": 1,
        "strokeWidth": stroke_width,
        "fill": fill,
        "stroke": "#fff",
        "fontSize": 16
    })
}

#[test]
fn border_covers_the_bottom_divider() {
    // d2themes.BorderCoversDivider via special_shapes.go. A default SQL
    // stroke is 2px, the same width as the row divider, so the last line is
    // the border. A class divider is 1px and is omitted only at that width.
    let mut table = structured("sql-table", 2, "#000");
    table["columns"] = serde_json::json!([
        {"name": {"label": "id"}, "type": {"label": "int"}}
    ]);
    assert!(separator_ids(table.clone(), false).is_empty());
    table["strokeWidth"] = 1.into();
    assert_eq!(
        separator_ids(table.clone(), false),
        ["t:table-row:0:separator"]
    );
    table["strokeWidth"] = 2.into();
    table["opacity"] = serde_json::json!(0.5);
    assert_eq!(
        separator_ids(table.clone(), false),
        ["t:table-row:0:separator"]
    );
    table["opacity"] = 1.into();
    assert!(
        !separator_ids(table.clone(), true).is_empty(),
        "sketch keeps the divider"
    );
    table["fill"] = "B1".into();
    assert!(separator_ids(table, false).is_empty());

    let mut class = structured("class", 1, "#111");
    class["fields"] = serde_json::json!([{"name": "x", "type": "int"}]);
    assert!(separator_ids(class.clone(), false).is_empty());
    class["strokeWidth"] = 2.into();
    assert_eq!(separator_ids(class.clone(), false), ["t:class-separator"]);
    class["fields"] = serde_json::json!([]);
    class["strokeWidth"] = 1.into();
    assert_eq!(separator_ids(class, false), ["t:class-separator"]);

    let mut gradient = structured(
        "sql-table",
        1,
        "linear-gradient(to right, red 0%, #0000ff 100%)",
    );
    gradient["columns"] = serde_json::json!([
        {"name": {"label": "id"}, "type": {"label": "int"}}
    ]);
    let d = diagram(serde_json::json!({"root": {}, "shapes": [gradient]}));
    let document = build(&d, &probe_options()).unwrap();
    let root = document.root.unwrap();
    let separator = root.children()[1]
        .children()
        .iter()
        .find(|node| node.id.contains("separator"))
        .unwrap();
    let Some(Primitive::Path(path)) = &separator.primitive else {
        panic!("separator path");
    };
    let Some(Paint::LinearGradient(paint)) = &path.stroke.as_ref().unwrap().paint else {
        panic!("gradient separator");
    };
    assert_eq!(paint.units, PaintUnits::USER_SPACE_ON_USE);
    assert_eq!(
        (
            paint.transform.a,
            paint.transform.d,
            paint.transform.e,
            paint.transform.f
        ),
        (200.0, 72.0, 10.0, 20.0)
    );
}

#[test]
fn sequence_v2_outlines_are_rounded_rects() {
    // d2scenebuild/shape_effects.go buildOrdinaryShapeOutline. v0.10.1 draws
    // sequence-diagram, edge-group, actor-group and actor as rectangles, so
    // border radius reaches the raster primitive. A checkpoint stays a square
    // path and must not grow rx.
    for kind in ["sequence-diagram", "edge-group", "actor-group", "actor"] {
        let mut shape = rectangle("a", 0, "");
        shape["type"] = kind.into();
        shape["width"] = 120.into();
        shape["height"] = 40.into();
        shape["borderRadius"] = 8.into();
        let d = diagram(serde_json::json!({"root": {}, "shapes": [shape]}));
        let document = build(&d, &probe_options()).unwrap();
        let outline = &document.root.as_ref().unwrap().children()[1].children()[0];
        let Some(Primitive::Rect(rect)) = &outline.primitive else {
            panic!("{kind} outline is not a rect");
        };
        assert_eq!((rect.radius_x, rect.radius_y), (8.0, 8.0), "{kind}");
    }
    let mut checkpoint = rectangle("a", 0, "");
    checkpoint["type"] = "sequence-diagram-checkpoint".into();
    checkpoint["borderRadius"] = 8.into();
    let d = diagram(serde_json::json!({"root": {}, "shapes": [checkpoint]}));
    assert_eq!(
        build(&d, &probe_options()).unwrap_err().to_string(),
        "scene: shape \"a\" uses unsupported typed geometry for sequence-diagram-checkpoint"
    );
}

fn appendix_row(document: &d2_rs_scene::Document) -> &d2_rs_scene::Node {
    document
        .root
        .as_ref()
        .expect("root")
        .children()
        .iter()
        .find(|n| n.id == "appendix")
        .and_then(|n| n.children().iter().find(|c| c.id == "appendix:row:1"))
        .expect("appendix row")
}

#[test]
fn appendix_rows_follow_a_board_pinned_off_world_origin() {
    // appendix.go expandViewBox: left > 0 or left < -width sets rowX to the
    // board's top-left so footnotes are not left at world X=0.
    let mut pinned = rectangle("a", 9000, "x");
    pinned["tooltip"] = "a long footnote that must stay with the board".into();
    let document = build(
        &diagram(serde_json::json!({"name": "", "root": {}, "shapes": [pinned]})),
        &probe_options(),
    )
    .expect("build");
    let row = appendix_row(&document);
    assert!(
        row.transform.e > 8000.0,
        "rows stayed at world X=0 ({})",
        row.transform.e
    );
    assert_eq!(row.transform.f, 0.0);
    assert!(document.view_box.x > 8000.0);
    assert!(
        document.view_box.width > 300.0,
        "view box did not widen for the shifted row ({})",
        document.view_box.width
    );

    let mut crossing = rectangle("a", -20, "x");
    crossing["tooltip"] = "footnote".into();
    let document = build(
        &diagram(serde_json::json!({"name": "", "root": {}, "shapes": [crossing]})),
        &probe_options(),
    )
    .expect("build");
    assert_eq!(appendix_row(&document).transform, Matrix::identity());

    let mut left = rectangle("a", -800, "x");
    left["width"] = 40.into();
    left["tooltip"] = "footnote".into();
    let document = build(
        &diagram(serde_json::json!({"name": "", "root": {}, "shapes": [left]})),
        &probe_options(),
    )
    .expect("build");
    assert!(
        appendix_row(&document).transform.e < -700.0,
        "left-pinned rows stayed at world X=0"
    );
}

#[test]
fn multiline_label_gradient_shares_one_paint_box() {
    use d2_rs_scene::{Font, LinearGradient};
    let font = Font::default();
    let fill = Paint::LinearGradient(LinearGradient {
        start: Point::new(0.0, 0.0),
        end: Point::new(1.0, 0.0),
        ..Default::default()
    });
    let shared = Matrix::translate(10.0, 20.0).mul(Matrix::scale(80.0, 40.0));
    let nodes = crate::labels::centered_text_runs(
        "id",
        "a\nb",
        crate::golib::geo::Point::new(10.0, 20.0),
        80,
        40,
        16,
        &font,
        Some(fill.clone()),
        false,
        None,
    );
    assert_eq!(nodes.len(), 2);
    for node in &nodes {
        let Some(Primitive::TextRun(run)) = &node.primitive else {
            panic!("not a text run");
        };
        let Paint::LinearGradient(gradient) = run.fill.as_ref().expect("fill") else {
            panic!("gradient was dropped");
        };
        assert_eq!(gradient.units, d2_rs_scene::PaintUnits::USER_SPACE_ON_USE);
        assert_eq!(gradient.transform, shared);
    }
    let single = crate::labels::centered_text_runs(
        "id",
        "a",
        crate::golib::geo::Point::new(10.0, 20.0),
        80,
        40,
        16,
        &font,
        Some(fill),
        false,
        None,
    );
    let Some(Primitive::TextRun(run)) = &single[0].primitive else {
        panic!("not a text run");
    };
    let Paint::LinearGradient(gradient) = run.fill.as_ref().expect("fill") else {
        panic!("gradient was dropped");
    };
    assert_eq!(gradient.units, d2_rs_scene::PaintUnits::OBJECT_BOUNDING_BOX);
    assert_eq!(gradient.transform, Matrix::default());
}

#[test]
fn shape_and_markdown_gradients_share_the_label_box() {
    let gradient = "linear-gradient(to right, red, blue)";
    let mut plain = rectangle("plain", 0, "one\ntwo");
    plain["color"] = gradient.into();
    plain["labelWidth"] = 80.into();
    plain["labelHeight"] = 40.into();
    let mut single = rectangle("single", 120, "one");
    single["color"] = gradient.into();
    single["labelWidth"] = 40.into();
    single["labelHeight"] = 21.into();
    let mut md = rectangle("md", 240, "**one** and two");
    md["language"] = "markdown".into();
    md["color"] = gradient.into();
    md["labelWidth"] = 90.into();
    md["labelHeight"] = 24.into();
    let d = diagram(serde_json::json!({
        "name": "", "root": {}, "shapes": [plain, single, md], "connections": []
    }));
    let document = build(&d, &probe_options()).expect("build");
    let root = document.root.as_ref().expect("root");
    let shapes = d.shapes.as_ref().expect("shapes");
    let plain_shape = shapes
        .iter()
        .find(|s| s.id == "plain")
        .expect("plain shape");
    let (_, top_left) = crate::labels::shape_label_placement(plain_shape);
    let shared = Matrix::translate(top_left.x, top_left.y).mul(Matrix::scale(80.0, 40.0));
    let plain_node = root
        .children()
        .iter()
        .find(|n| n.id == "plain")
        .expect("plain");
    let runs: Vec<_> = plain_node
        .children()
        .iter()
        .filter(|n| n.id.starts_with("plain:label:"))
        .collect();
    assert_eq!(runs.len(), 2);
    for node in runs {
        let Some(Primitive::TextRun(run)) = &node.primitive else {
            panic!("not a text run");
        };
        let Paint::LinearGradient(gradient) = run.fill.as_ref().expect("fill") else {
            panic!("gradient was dropped");
        };
        assert_eq!(gradient.units, PaintUnits::USER_SPACE_ON_USE);
        assert_eq!(gradient.transform, shared);
    }

    let single_node = root
        .children()
        .iter()
        .find(|n| n.id == "single")
        .expect("single");
    let single_run = single_node
        .children()
        .iter()
        .find(|n| n.id == "single:label:0")
        .expect("single label");
    let Some(Primitive::TextRun(run)) = &single_run.primitive else {
        panic!("not a text run");
    };
    let Paint::LinearGradient(gradient) = run.fill.as_ref().expect("fill") else {
        panic!("gradient was dropped");
    };
    assert_eq!(gradient.units, PaintUnits::OBJECT_BOUNDING_BOX);

    let md_node = root.children().iter().find(|n| n.id == "md").expect("md");
    let local = Matrix::translate(0.0, 0.0).mul(Matrix::scale(90.0, 24.0));
    let mut runs = 0;
    fn walk(node: &d2_rs_scene::Node, local: &Matrix, runs: &mut i32) {
        if let Some(Primitive::TextRun(run)) = &node.primitive {
            let Paint::LinearGradient(gradient) = run.fill.as_ref().expect("markdown fill") else {
                panic!("markdown gradient was dropped");
            };
            assert_eq!(gradient.units, PaintUnits::USER_SPACE_ON_USE);
            assert_eq!(gradient.transform, *local);
            *runs += 1;
        }
        for child in node.children() {
            walk(child, local, runs);
        }
    }
    walk(md_node, &local, &mut runs);
    assert!(runs >= 2, "markdown label produced {runs} text runs");
}

#[test]
fn sampled_motion_offset_wraps_the_shape_and_expands_its_ink_bounds() {
    // Go d2target.TestMotionOffsetBoundsAndValidation and
    // d2scenebuild.placeMotionNode keep the fractional stroke in the scene.
    let d = diagram(serde_json::json!({
        "root": {"fill": "N7"},
        "shapes": [{
            "id": "a", "type": "rectangle",
            "pos": {"x": 10, "y": 20}, "width": 20, "height": 20,
            "motionOffset": {"x": -0.25, "y": 0.5},
            "opacity": 1, "strokeWidth": 2, "fill": "B6", "stroke": "B1"
        }]
    }));
    assert_eq!(crate::diagram_bounds(&d), [8, 19, 31, 42]);
    let document = build(&d, &probe_options()).expect("sample");
    let root = document.root.expect("root");
    let wrapper = root
        .children()
        .iter()
        .find(|node| node.children().iter().any(|child| child.id == "a"))
        .expect("shape translation");
    assert_eq!(wrapper.transform, Matrix::translate(-0.25, 0.5));
}

#[test]
fn translation_track_wraps_the_shape_and_leaves_a_static_build_alone() {
    use std::collections::HashMap;

    let d = diagram(serde_json::json!({
        "name": "",
        "root": {"fill": "N7"},
        "shapes": [{
            "id": "a", "type": "rectangle",
            "pos": {"x": 0, "y": 0}, "width": 20, "height": 20,
            "opacity": 1, "strokeWidth": 2, "fill": "B6", "stroke": "B1",
            "zIndex": 0, "level": 1
        }],
        "connections": []
    }));
    let static_document = build(&d, &probe_options()).expect("static");
    assert!(
        static_document
            .root
            .expect("root")
            .children()
            .iter()
            .all(|node| { node.animations.is_none() })
    );

    let mut tracks = HashMap::new();
    tracks.insert(
        "a".into(),
        d2_rs_render::ShapeTranslation {
            duration_ns: 100_000_000,
            keyframes: vec![
                d2_rs_render::TranslationKeyframe {
                    offset: 0.0,
                    x: 0.0,
                    y: 0.0,
                    easing: d2_rs_render::TranslationEasing::Linear,
                },
                d2_rs_render::TranslationKeyframe {
                    offset: 1.0,
                    x: 8.0,
                    y: 0.0,
                    easing: d2_rs_render::TranslationEasing::Linear,
                },
            ],
        },
    );
    let document =
        crate::build_translated(&d, &probe_options(), None, Some(&tracks)).expect("translated");
    let root = document.root.expect("root");
    let wrapper = root
        .children()
        .iter()
        .find(|node| {
            node.animations.as_ref().is_some_and(|tracks| {
                tracks
                    .iter()
                    .any(|track| track.property == d2_rs_scene::AnimationProperty::TRANSFORM)
            })
        })
        .expect("translation wrapper");
    let track = &wrapper.animations.as_ref().unwrap()[0];
    assert_eq!(track.duration, 100_000_000);
    assert!(!track.repeat);
    let frames = track.keyframes.as_ref().expect("keyframes");
    assert_eq!(frames[1].value.transform.e, 8.0);
    assert_eq!(
        wrapper
            .children()
            .iter()
            .map(|node| node.id.as_str())
            .collect::<Vec<_>>(),
        ["a"]
    );
}

fn find_node<'a>(node: &'a d2_rs_scene::Node, id: &str) -> Option<&'a d2_rs_scene::Node> {
    if node.id == id {
        return Some(node);
    }
    node.children()
        .iter()
        .find_map(|child| find_node(child, id))
}

#[test]
fn sequence_frame_title_tab_pads_its_caption() {
    // d2target/sequence_captions.go LabelFillBox, d2scenebuild/build.go
    // buildShapeWithCaption: a v2 message frame's top-left title tab extends
    // label.PADDING-1 around its text; any other label fill is the text box.
    let tab = |role: &str| {
        let mut frame = rectangle("f", 0, "loop");
        frame["labelPosition"] = "INSIDE_TOP_LEFT".into();
        frame["labelFill"] = "B4".into();
        if !role.is_empty() {
            frame["sequenceRole"] = role.into();
        }
        let d = diagram(serde_json::json!({"root": {}, "shapes": [frame]}));
        let document = build(&d, &probe_options()).expect("build");
        let shape = find_node(document.root.as_ref().unwrap(), "f").expect("frame");
        let fill = shape
            .children()
            .iter()
            .position(|n| n.id == "f:label-fill")
            .expect("label fill");
        assert_eq!(shape.children()[fill + 1].id, "f:label:0", "{role}");
        let Some(Primitive::Rect(rect)) = &shape.children()[fill].primitive else {
            panic!("label fill is not a rect");
        };
        (
            rect.r#box.x,
            rect.r#box.y,
            rect.r#box.width,
            rect.r#box.height,
        )
    };
    let (x, y, width, height) = tab("");
    assert_eq!((width, height), (40.0, 21.0));
    assert_eq!(tab("group"), (x - 4.0, y - 4.0, 48.0, 29.0));
}

#[test]
fn numbered_sequence_message_paints_its_ordinal() {
    // d2scenebuild/labels.go buildConnectionLabels: a plain caption is
    // d2target.NumberedCaption; a numbered message without a label still has
    // a caption (Connection.HasLabel).
    let message = |label: &str| {
        serde_json::json!({
            "id": "m", "stroke": "B1", "strokeWidth": 2, "opacity": 1, "zIndex": 5,
            "srcArrow": "none", "dstArrow": "triangle",
            "route": [{"x": 0, "y": 50}, {"x": 100, "y": 50}],
            "label": label, "fontSize": 18, "fontFamily": "DEFAULT", "color": "N2",
            "labelWidth": 30, "labelHeight": 23, "labelPosition": "OUTSIDE_TOP_CENTER",
            "labelPercentage": 0, "sequenceRole": "message", "sequenceNumber": 3
        })
    };
    for (label, caption) in [("hi", "3. hi"), ("", "3")] {
        let d = diagram(serde_json::json!({
            "root": {}, "shapes": [rectangle("bounds", 0, "")], "connections": [message(label)]
        }));
        let document = build(&d, &probe_options()).expect("build");
        let run = find_node(document.root.as_ref().unwrap(), "m:label:0").expect("caption");
        let Some(Primitive::TextRun(run)) = &run.primitive else {
            panic!("caption is not a text run");
        };
        assert_eq!(run.text, caption);
    }
}
