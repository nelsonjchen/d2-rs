// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/d2animate.go.

use std::fmt::Write as _;
use std::io::Write as _;

use super::render::{BASE_STYLESHEET, RenderOpts, VERSION};
use crate::target::TargetDiagram;

mod compact;
mod frame_xml;
mod static_shapes;
pub(super) mod underline;

fn percentage(milliseconds: i64, total_ms: i64) -> String {
    let value = format!("{:.9}", 100. * milliseconds as f64 / total_ms as f64);
    let trimmed = value.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}%")
}

/// d2animate.Timeline. The caller has validated the target and interval.
pub(crate) fn timeline(
    root: &TargetDiagram,
    interval_ms: i64,
    descendants: bool,
) -> Vec<(&TargetDiagram, i64)> {
    fn walk<'a>(
        frames: &mut Vec<(&'a TargetDiagram, i64)>,
        board: &'a TargetDiagram,
        interval_ms: i64,
        descendants: bool,
    ) {
        if !board.is_folder_only || !descendants {
            frames.extend(
                board
                    .playback_frames(interval_ms)
                    .map(|frame| (frame.diagram, frame.duration_ms)),
            );
        }
        if descendants {
            for child in board.children() {
                walk(frames, child, interval_ms, true);
            }
        }
    }

    let mut frames = Vec::new();
    walk(&mut frames, root, interval_ms, descendants);
    frames
}

/// d2animate.Wrap.
pub(crate) fn wrap(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    interval_ms: i64,
) -> Result<Vec<u8>, String> {
    if interval_ms <= 0 || svgs.len() as u64 > (i64::MAX / interval_ms) as u64 {
        return Err("SVG animation duration must be positive and fit in milliseconds".into());
    }
    wrap_timed(root, svgs, opts, &vec![interval_ms; svgs.len()], true)
}

/// d2animate.WrapTimed.
pub(crate) fn wrap_timed(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    durations_ms: &[i64],
    share_artwork: bool,
) -> Result<Vec<u8>, String> {
    super::target_validation::validate(root)?;
    if svgs.len() != durations_ms.len() {
        return Err("animation requires one duration per SVG frame".into());
    }
    let mut total_ms = 0i64;
    let mut uniform = true;
    for &duration in durations_ms {
        if duration <= 0 || duration > i64::MAX - total_ms {
            return Err("animation duration must be positive and fit in milliseconds".into());
        }
        total_ms += duration;
        uniform &= duration == durations_ms[0];
    }

    let ((tlx, tly), (brx, bry)) = root.nested_go_bounding_box()?;
    let pad = opts.pad.unwrap_or(super::render::DEFAULT_PADDING);
    let dimensions_error = || "animation viewport dimensions exceed the supported range".to_owned();
    let x1 = tlx.checked_sub(pad).ok_or_else(dimensions_error)?;
    let y1 = tly.checked_sub(pad).ok_or_else(dimensions_error)?;
    let x2 = brx.checked_add(pad).ok_or_else(dimensions_error)?;
    let y2 = bry.checked_add(pad).ok_or_else(dimensions_error)?;
    let (mut left, mut top) = (x1.min(x2), y1.min(y2));
    let (mut right, mut bottom) = (x1.max(x2), y1.max(y2));
    for svg in svgs {
        if let Some(end) = svg.iter().position(|&byte| byte == b'>')
            && let Some(frame) = super::svgframe::read(&String::from_utf8_lossy(&svg[..=end]))
        {
            if frame.left >= frame.right || frame.top >= frame.bottom {
                continue;
            }
            if left >= right || top >= bottom {
                (left, top, right, bottom) = (frame.left, frame.top, frame.right, frame.bottom);
            } else {
                left = left.min(frame.left);
                top = top.min(frame.top);
                right = right.max(frame.right);
                bottom = bottom.max(frame.bottom);
            }
        }
    }
    let width = right.checked_sub(left).ok_or_else(dimensions_error)?;
    let height = bottom.checked_sub(top).ok_or_else(dimensions_error)?;
    let mut buf = String::new();
    if opts.no_xml_tag != Some(true) {
        buf.push_str(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    }
    buf.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink""#,
    );
    if opts.omit_version != Some(true) {
        write!(buf, r#" d2Version="{VERSION}""#).unwrap();
    }
    let alignment = if opts.center == Some(true) {
        "xMidYMid"
    } else {
        "xMinYMin"
    };
    write!(
        buf,
        r#" preserveAspectRatio="{alignment} meet" viewBox="0 0 {width} {height}""#
    )
    .unwrap();
    if let Some(scale) = opts.scale {
        let scaled_width = (scale * width as f64).ceil();
        let scaled_height = (scale * height as f64).ceil();
        let limit = i64::MAX as f64;
        if !(scale > 0.
            && (0. ..limit).contains(&scaled_width)
            && (0. ..limit).contains(&scaled_height))
        {
            let scale = super::geo::go_format_v(scale);
            return Err(format!("SVG scale {scale} produces invalid dimensions"));
        }
        write!(
            buf,
            r#" width="{}" height="{}""#,
            scaled_width as i64, scaled_height as i64
        )
        .unwrap();
    }
    write!(buf, r#"><svg class="d2-svg" width="{width}" height="{height}" viewBox="{left} {top} {width} {height}">"#).unwrap();

    let diagram_hash = root.hash_id(opts.salt.as_deref())?;
    let original: Vec<_> = svgs.iter().map(Vec::as_slice).collect();
    let text = (share_artwork && svgs.len() > 1)
        .then(|| {
            original
                .iter()
                .map(|frame| std::str::from_utf8(frame).ok())
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
    let stationary = text
        .as_deref()
        .and_then(|frames| static_shapes::share(root, frames, &diagram_hash));
    let stationary_frames = stationary
        .as_ref()
        .map(|(_, frames)| frames.iter().map(String::as_str).collect::<Vec<_>>());
    let shared = stationary_frames
        .as_deref()
        .or(text.as_deref())
        .and_then(|frames| compact::share(frames, &diagram_hash));
    let defs = stationary.as_ref().map_or("", |(defs, _)| defs);
    let graphics = shared.as_ref().map_or("", |(defs, _)| defs);
    let reduced = shared.as_ref().or(stationary.as_ref()).map(|(_, frames)| {
        frames
            .iter()
            .map(|frame| frame.as_bytes())
            .collect::<Vec<_>>()
    });
    let artwork = reduced.as_deref().unwrap_or(&original);
    let artwork_size: usize = artwork.iter().map(|frame| frame.len()).sum();

    // A stationary run already uses references, so its font scan uses the
    // full target corpus. Otherwise scan the original artwork for font subsets.
    let (style_frames, style_graphics) = if stationary.is_some() {
        (artwork, graphics)
    } else {
        (original.as_slice(), "")
    };
    let source_size = style_frames.iter().map(|frame| frame.len()).sum::<usize>();
    let mut svgs_str =
        String::with_capacity(defs.len() + style_graphics.len() + source_size + style_frames.len());
    svgs_str.push_str(defs);
    svgs_str.push_str(style_graphics);
    for svg in style_frames {
        svgs_str += &String::from_utf8_lossy(svg);
        svgs_str.push(' ');
    }
    let theme_stylesheet = super::theme_css::theme_css(
        &diagram_hash,
        opts.theme_id,
        opts.dark_theme_id,
        opts.theme_overrides.as_ref(),
        opts.dark_theme_overrides.as_ref(),
    )?;
    let (corpora, classes) = super::fonts::collect_font_corpora_and_classes(&svgs_str);
    super::fonts::embed_fonts(
        &mut buf,
        &diagram_hash,
        &svgs_str,
        root.font_family.as_deref(),
        root.mono_font_family.as_deref(),
        &root.get_nested_corpus()?,
        corpora.as_ref(),
        &opts.custom_fonts,
    )?;
    let theme_stylesheet = match classes {
        None => super::theme_css::prune_theme_css(&theme_stylesheet, &[&svgs_str]),
        Some(classes) => {
            super::theme_css::prune_theme_css_with_classes(&theme_stylesheet, Some(classes), &[])
        }
    };
    write!(
        buf,
        r#"<style type="text/css"><![CDATA[{BASE_STYLESHEET}{theme_stylesheet}]]></style>"#
    )
    .unwrap();
    if opts.sketch == Some(true) {
        super::sketch::define_fill_patterns(&mut buf, &diagram_hash);
    }
    buf += r#"<style type="text/css"><![CDATA["#;
    let (mut hidden, mut visible) = if !uniform || svgs.len() > 100 {
        (
            String::from("{clip-path:inset(50%)"),
            String::from("{clip-path:none"),
        )
    } else {
        (String::from("{opacity:0"), String::from("{opacity:1"))
    };
    // Transparent frames still receive pointer and keyboard events.
    if svgs_str.contains("<a ") || svgs_str.contains("<title>") {
        write!(
            buf,
            ".{diagram_hash} a{{visibility:var(--d2-link-visibility,inherit)}}"
        )
        .unwrap();
        hidden.push_str(";pointer-events:none;--d2-link-visibility:hidden");
        visible.push_str(";pointer-events:inherit;--d2-link-visibility:initial");
    }
    hidden.push('}');
    visible.push('}');
    let mut start_ms = 0;
    for (i, duration) in durations_ms.iter().enumerate() {
        write!(buf, "@keyframes d2Transition-{diagram_hash}-{i}{{").unwrap();
        if start_ms > 0 {
            write!(buf, "0%{hidden}").unwrap();
        }
        write!(buf, "{}{visible}", percentage(start_ms, total_ms)).unwrap();
        let end_ms = start_ms + duration;
        if end_ms < total_ms {
            write!(buf, "{},100%{hidden}", percentage(end_ms, total_ms)).unwrap();
        } else {
            write!(buf, "100%{visible}").unwrap();
        }
        buf.push('}');
        start_ms = end_ms;
    }
    drop(svgs_str);
    buf += "]]></style>";

    let style_prefix = format!(r#"<g style="animation: d2Transition-{diagram_hash}-"#);
    let style_suffix = format!(r#" {total_ms}ms steps(1,end) infinite""#);
    let attribute_size = style_prefix.len() + style_suffix.len() + svgs.len().to_string().len();
    let mut output = buf.into_bytes();
    output.reserve(
        defs.len()
            + graphics.len()
            + artwork_size
            + svgs.len() * attribute_size
            + "</svg></svg>".len(),
    );
    output.extend_from_slice(defs.as_bytes());
    output.extend_from_slice(graphics.as_bytes());
    for (i, svg) in artwork.iter().enumerate() {
        if let Some(opening) = svg.windows(2).position(|bytes| bytes == b"<g") {
            output.extend_from_slice(&svg[..opening]);
            write!(output, "{style_prefix}{i}{style_suffix}").unwrap();
            output.extend_from_slice(&svg[opening + 2..]);
        } else {
            output.extend_from_slice(svg);
        }
    }
    output.extend_from_slice(b"</svg></svg>");
    Ok(output)
}

#[cfg(test)]
mod tests {
    #[test]
    fn sampled_caption_controls_svg_viewport_and_mask() {
        // The authored caption can extend past the free tip of the sample.
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "isFolderOnly": false,
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "a", "type": "rectangle", "width": 20, "height": 20,
                        "strokeWidth": 2, "stroke": "black", "opacity": 1
                    }],
                    "connections": [{
                        "id": "edge", "src": "a", "srcArrow": "none", "dstArrow": "none",
                        "route": [{"x": 20, "y": 10}, {"x": 30, "y": 10}],
                        "strokeWidth": 2, "stroke": "black", "opacity": 1,
                        "label": "Request", "fontSize": 16, "labelWidth": 46, "labelHeight": 20,
                        "labelPosition": "INSIDE_MIDDLE_CENTER",
                        "motionLabel": {"x": 100, "y": 11, "opacity": 0.35}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions {
            pad: 0.0,
            ..Default::default()
        };
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"width="147" height="32" viewBox="-1 -1 147 32""#));
        assert!(
            svg.contains(r#"<rect x="98" y="11" width="50" height="20" fill="rgba(0,0,0,0.35)"/>"#)
        );
        assert!(svg.contains(r#"<g opacity="0.35"><text x="123" y="27""#));
    }

    #[test]
    fn sampled_grid_clips_shapes_connections_and_appendix_icons() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "a", "type": "rectangle", "width": 80, "height": 20,
                        "strokeWidth": 2, "stroke": "black", "opacity": 0.5,
                        "tooltip": "Cell details",
                        "motionClip": {"x": 4, "y": -2, "width": 16, "height": 24}
                    }],
                    "connections": [{
                        "id": "edge", "src": "a", "srcArrow": "none", "dstArrow": "none",
                        "route": [{"x": 10, "y": 10}, {"x": 40, "y": 10}],
                        "strokeWidth": 2, "stroke": "black", "opacity": 1,
                        "motionClip": {"x": 4, "y": 0, "width": 16, "height": 20}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        let shape_viewport =
            r#"<svg x="4" y="-2" width="16" height="24" viewBox="4 -2 16 24" overflow="hidden">"#;
        assert!(svg.contains(&format!(
            r#"{shape_viewport}<g class="YQ==" style='opacity:0.5'>"#
        )));
        assert!(svg.contains(&format!(r#"{shape_viewport}<g opacity="0.5">"#)));
        assert!(svg.contains(
            r#"<svg x="4" y="0" width="16" height="20" viewBox="4 0 16 20" overflow="hidden"><g class="ZWRnZQ==">"#
        ));
    }

    #[test]
    fn sampled_container_outline_traces_from_the_top_center() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "container", "type": "rectangle",
                        "pos": {"x": 10, "y": 20}, "width": 100, "height": 60,
                        "outlineProgress": 0.5, "strokeWidth": 2,
                        "stroke": "black", "fill": "white", "opacity": 1
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"d="M 10 50 L 10 20 L 60 20 L 110 20 L 110 50""#));
    }

    #[test]
    fn sampled_latex_uses_the_motion_anchor_and_scale() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "formula", "type": "text", "language": "latex",
                        "width": 40, "height": 20, "label": "x^2",
                        "labelWidth": 20, "labelHeight": 12, "opacity": 1,
                        "motionScale": 0.5, "motionLabelTopLeft": {"x": 3, "y": 8}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"transform="translate(3 8) scale(0.5)""#));
    }

    #[test]
    fn sampled_step_preserves_the_authored_endpoint_in_svg_playback() {
        // v0.10.0 d2animate.TestTimelineSampleBoundaries splits the last 34ms
        // between the interpolated board and the exact authored endpoint.
        let target = br#"{"steps":[{"tweenDurationMS":101,"tweenFrames":[{},{},{}]}]}"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 101).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert_eq!(svg.matches("202ms steps(1,end) infinite").count(), 5);
        for boundary in ["50%", "66.336633663%", "83.168316832%", "91.584158416%"] {
            assert!(svg.contains(&format!("{boundary}{{clip-path:none}}")));
        }
    }

    #[test]
    fn sampled_strokes_keep_fractional_geometry_and_distinct_markers() {
        // D2 v0.10.0's SVG timeline preserves the fractional part of each
        // sample in the recursive hash, shaft insets, and arrowhead geometry.
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 80,
                "tweenFrames": [{
                    "root": {"strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black"},
                    "shapes": [{
                        "id": "a", "type": "rectangle", "opacity": 1, "width": 20, "height": 20,
                        "strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black"
                    }],
                    "connections": [{
                        "id": "one", "src": "a", "srcArrow": "none", "dstArrow": "triangle",
                        "strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black", "opacity": 1,
                        "route": [{"x": 20, "y": 10}, {"x": 100, "y": 10}]
                    }, {
                        "id": "two", "src": "a", "srcArrow": "none", "dstArrow": "triangle",
                        "strokeWidth": 2, "strokeWidthOffset": 0.5, "stroke": "black", "opacity": 1,
                        "route": [{"x": 20, "y": 20}, {"x": 100, "y": 20}]
                    }]
                }],
                "shapes": [{
                    "id": "a", "type": "rectangle", "opacity": 1, "width": 20, "height": 20,
                    "strokeWidth": 2, "stroke": "black"
                }]
            }]
        }"#;
        let options = crate::RenderOptions {
            pad: 0.,
            ..Default::default()
        };
        let render = |bytes: &[u8]| super::super::render_cli_animated(bytes, &options, false, 100);
        let svg = String::from_utf8(render(target).unwrap()).unwrap();
        let doc = roxmltree::Document::parse(&svg).unwrap();
        assert!(svg.contains("d2Transition-d2-1632514970-0"));
        assert!(svg.contains(r#"viewBox="-6 -6 112 32""#));
        assert!(svg.contains(r#"stroke-width="2.25""#));
        assert!(svg.contains(r#"style="stroke-width:2;""#));

        let cases = [
            ("M 22.25 10 L 96.625 10", "2.25", "10.75", "13"),
            ("M 22.375 20 L 96.25 20", "2.5", "11.5", "14"),
        ];
        for (route, stroke, width, height) in cases {
            let shaft = doc
                .descendants()
                .find(|node| node.attribute("d") == Some(route))
                .unwrap();
            assert_eq!(
                shaft.attribute("style").unwrap(),
                format!("stroke-width:{stroke};"),
            );
            let marker_id = shaft
                .attribute("marker-end")
                .unwrap()
                .strip_prefix("url(#")
                .unwrap()
                .strip_suffix(')')
                .unwrap();
            let marker = doc
                .descendants()
                .find(|node| node.attribute("id") == Some(marker_id))
                .unwrap();
            assert_eq!(marker.attribute("markerWidth"), Some(width));
            assert_eq!(marker.attribute("markerHeight"), Some(height));
        }

        let mut invalid: serde_json::Value = serde_json::from_slice(target).unwrap();
        invalid["steps"][0]["tweenFrames"][0]["root"]["strokeWidthOffset"] = 1.into();
        let invalid = serde_json::to_vec(&invalid).unwrap();
        let error = render(&invalid).unwrap_err();
        assert!(
            error.contains("strokeWidthOffset has invalid value 1: must be subpixel"),
            "{error}",
        );
    }

    #[test]
    fn sampled_underlines_follow_plain_lines_and_markdown_runs() {
        let plain = serde_json::json!({
            "id": "plain", "type": "rectangle", "opacity": 1,
            "width": 120, "height": 70, "fontSize": 16, "bold": true,
            "label": "First line\nSecond line", "labelWidth": 80, "labelHeight": 37,
        });
        let markdown = serde_json::json!({
            "id": "markdown", "type": "text", "opacity": 1, "pos": {"y": 100},
            "width": 75, "height": 24, "fontSize": 16, "labelWidth": 75, "labelHeight": 24,
            "label": "**Alpha** beta", "language": "markdown",
        });
        let mut sampled_plain = plain.clone();
        let mut sampled_markdown = markdown.clone();
        sampled_plain["underlineProgress"] = 0.25.into();
        sampled_markdown["underlineProgress"] = 0.25.into();
        let mut target = serde_json::json!({
            "config": {"animateInterval": 80, "animateDuration": 40},
            "shapes": [plain.clone(), markdown.clone()],
            "steps": [{
                "shapes": [plain, markdown], "tweenDurationMS": 40,
                "tweenFrames": [{"shapes": [sampled_plain, sampled_markdown]}],
            }]
        });
        let target_bytes = target.to_string();
        let diagram = super::TargetDiagram::decode_json(target_bytes.as_bytes())
            .unwrap()
            .unwrap();
        let hash_input = String::from_utf8(diagram.hash_input().unwrap()).unwrap();
        assert!(hash_input.contains(r#"{"animateInterval":80,"animateDuration":40,"sketch":"#));
        assert_eq!(hash_input.matches(r#""underlineProgress":0.25"#).count(), 2);

        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(&target.to_string().into_bytes(), &options, false, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        // See v0.10.0 object_writer.go animatedUnderline and
        // markdown_svg.go RunUnderlineProgress. Only the run intersecting
        // the pen is clipped. The painted duplicate is hidden from selection
        // and the accessibility tree.
        let ink = r#"style="text-anchor:middle;font-size:16px;clip-path:inset(-100% 75% -100% -100%) fill-box;user-select:none" aria-hidden="true">"#;
        for label in ["First line", "Second line"] {
            assert!(svg.contains(&format!("{ink}{label}</text>")));
        }
        assert!(
            svg.contains(r#"fill-box;user-select:none" text-decoration="underline">Alpha</text>"#)
        );
        assert!(!svg.contains(r#"text-decoration="underline"> beta</text>"#));
        assert_eq!(svg.matches(r#"aria-hidden="true""#).count(), 3);

        target["steps"][0]["tweenFrames"][0]["shapes"][0]["underlineProgress"] = 1.01.into();
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("underlineProgress has invalid value 1.01"),
            "{error}"
        );
    }

    #[test]
    fn sampled_strike_preserves_shared_ink_and_retracts_plain_ranges() {
        let plain = serde_json::json!({
            "id": "plain", "type": "rectangle", "opacity": 1, "width": 120, "height": 70,
            "fontSize": 20, "labelWidth": 80, "labelHeight": 25, "label": "old route",
        });
        let markdown = serde_json::json!({
            "id": "markdown", "type": "text", "opacity": 1, "pos": {"y": 100},
            "width": 75, "height": 24, "fontSize": 16, "labelWidth": 75, "labelHeight": 24,
            "label": "~~hot path~~", "language": "markdown",
        });
        let mut sampled_plain = plain.clone();
        sampled_plain["markdownStrike"] = serde_json::json!({
            "from": "o~~ld rou~~te", "progress": 0.5, "plainRanges": [[0.25, 0.75]],
        });
        let mut sampled_markdown = markdown.clone();
        sampled_markdown["markdownStrike"] =
            serde_json::json!({"from": "~~hot~~ path", "progress": 0.5});
        let mut previous_markdown = markdown.clone();
        previous_markdown["label"] = "~~hot~~ path".into();
        let mut target = serde_json::json!({
            "shapes": [plain.clone(), previous_markdown],
            "steps": [{
                "shapes": [plain, markdown],
                "tweenDurationMS": 60,
                "tweenFrames": [{"shapes": [sampled_plain, sampled_markdown]}],
            }]
        });
        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(&target.to_string().into_bytes(), &options, false, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        let frames: Vec<_> = svg
            .split(r#"style="animation: d2Transition-"#)
            .skip(1)
            .collect();
        assert_eq!(frames.len(), 3);
        // v0.10.0 MarkdownStrikeTransition.PlainRules retracts half the range.
        assert_eq!(frames[1].matches(r#"width="20" height="1.25""#).count(), 1);
        // v0.10.0 LayoutMarkdownStrikeFrame paints all of "hot" and half
        // of the added span. The authored endpoint has one continuous rule.
        for attrs in [
            r#"x="0.000" y="12.000" width="22.781" height="1.000""#,
            r#"x="22.781" y="12.000" width="17.125" height="1.000""#,
        ] {
            assert_eq!(frames[1].matches(attrs).count(), 1, "{attrs}");
        }
        assert!(frames[2].contains(r#"x="0.000" y="12.000" width="57.031" height="1.000""#));
        target["steps"][0]["tweenFrames"][0]["shapes"][0]["markdownStrike"]["plainRanges"] =
            serde_json::json!([[0.25, 0.75], [0.5, 0.9]]);
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("markdownStrike.plainRanges must be ordered"),
            "{error}"
        );
    }

    #[test]
    fn sampled_sketch_fill_erases_over_clear_paper() {
        let shape = serde_json::json!({
            "id": "a", "type": "rectangle", "opacity": 1, "width": 80, "height": 40,
            "strokeWidth": 2, "stroke": "black", "fill": "#fecd86",
        });
        let mut sample = shape.clone();
        sample["sketchFillTransition"] =
            serde_json::json!({"from": "#fecd86", "to": "transparent", "progress": 0.25});
        let mut endpoint = shape.clone();
        endpoint["fill"] = "transparent".into();
        let mut target = serde_json::json!({
            "shapes": [shape],
            "steps": [{
                "shapes": [endpoint], "tweenDurationMS": 40,
                "tweenFrames": [{"shapes": [sample]}],
            }]
        });
        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(target.to_string().as_bytes(), &options, true, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        let frames: Vec<_> = svg
            .split(r#"style="animation: d2Transition-"#)
            .skip(1)
            .collect();
        assert_eq!(frames.len(), 3);
        // v0.10.0 SamplePencilFill draws the inverse 75% pass at this point
        // in an erase. The release's first stroke uses the settled band width.
        assert!(frames[1].contains(r#"d="M10.398134 -8L13.601866 -8L-6.398134 12"#));
        assert!(frames[1].contains(r#"<rect width="80" height="40" fill="transparent" />"#));
        assert!(frames[1].contains(r##"<use fill="#fecd86" href="#pencil-"##));
        assert!(frames[1].contains(r#"fill="url(#pencil-"#));
        assert!(!frames[0].contains("pencil-"));
        assert!(!frames[2].contains("pencil-"));

        let transition =
            &mut target["steps"][0]["tweenFrames"][0]["shapes"][0]["sketchFillTransition"];
        transition["to"] = "url(#other-paint)".into();
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("sketchFillTransition requires solid fills"),
            "{error}"
        );
    }
}
