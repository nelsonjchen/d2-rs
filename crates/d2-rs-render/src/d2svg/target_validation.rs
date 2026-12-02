// SPDX-License-Identifier: MPL-2.0
//! Port of d2target/render_validation.go at D2 v0.10.1. Validate the
//! entire owned target tree before recursive hashing or geometry evaluation.
use super::{label::Position, svgpath};
use crate::target::{TargetConnection, TargetDiagram, TargetMotionBox, TargetShape, TargetText};
use d2_rs_core::quote_go_bytes as quote;

fn invalid(path: &str, field: &str, value: impl std::fmt::Display, requirement: &str) -> String {
    format!("render target {path}.{field} has invalid value {value}: {requirement}")
}

fn number(value: f64) -> String {
    // fmt's default %v float verb is %g, unlike SVG's fixed decimal spelling.
    super::geo::go_format_v(value)
}

fn font(family: Option<&str>, path: &str) -> Result<(), String> {
    if let Some(family) = family.filter(|f| !f.is_empty()) {
        if !d2_rs_text::d2fonts::is_registered_family(family) {
            return Err(format!(
                "render target {path} {} is not a registered font family",
                quote(family.as_bytes())
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate(root: &TargetDiagram) -> Result<(), String> {
    let mut stack = vec![(root, "root".to_owned(), 0usize)];
    let mut board_count = 1;
    // TargetDiagram owns its children by value: cycles and reused allocations
    // cannot be constructed. JSON null children must still be rejected.
    while let Some((diagram, path, depth)) = stack.pop() {
        tween_timing(diagram, &path)?;
        font(
            diagram.font_family.as_deref(),
            &format!("{path}.fontFamily"),
        )?;
        font(
            diagram.mono_font_family.as_deref(),
            &format!("{path}.monoFontFamily"),
        )?;
        shape_numbers(&diagram.root, &format!("{path}.root"))?;
        for (i, shape) in diagram.shapes_slice().iter().enumerate() {
            validate_shape(shape, &format!("{path}.shapes[{i}]"))?;
        }
        for (i, connection) in diagram.connections_slice().iter().enumerate() {
            validate_connection(connection, &format!("{path}.connections[{i}]"))?;
        }
        if let Some(legend) = &diagram.legend {
            for (i, shape) in legend.shapes.iter().flatten().enumerate() {
                let mut projected = shape.clone();
                projected.pos = Default::default();
                projected.width = 1;
                projected.height = 1;
                projected.label.clear();
                projected.font_size = 0;
                projected.label_width = 0;
                projected.label_height = 0;
                validate_shape(&projected, &format!("{path}.legend.shapes[{i}]"))?;
            }
            for (i, c) in legend.connections.iter().flatten().enumerate() {
                let path = format!("{path}.legend.connections[{i}]");
                // Only these fields survive the source legend projection.
                let projected = TargetConnection {
                    stroke_width: c.stroke_width,
                    stroke_width_offset: c.stroke_width_offset,
                    stroke_dash: c.stroke_dash,
                    border_radius: c.border_radius,
                    opacity: c.opacity,
                    ..Default::default()
                };
                connection_numbers(&projected, &path)?;
                arrow(&c.src_arrow, &format!("{path}.srcArrow"))?;
                arrow(&c.dst_arrow, &format!("{path}.dstArrow"))?;
            }
        }
        for (name, children) in [
            ("tweenFrames", &diagram.tween_frames),
            ("steps", &diagram.steps),
            ("scenarios", &diagram.scenarios),
            ("layers", &diagram.layers),
        ] {
            if let Some(children) = children {
                for (i, child) in children.iter().enumerate().rev() {
                    let path = format!("{path}.{name}[{i}]");
                    let child = child
                        .as_ref()
                        .ok_or_else(|| format!("render target board {path} is nil"))?;
                    if name == "tweenFrames"
                        && [
                            &child.layers,
                            &child.scenarios,
                            &child.steps,
                            &child.tween_frames,
                        ]
                        .into_iter()
                        .any(|boards| !crate::target::empty_boards(boards))
                    {
                        return Err(format!(
                            "render target tween frame {path} must not contain other boards"
                        ));
                    }
                    if depth + 1 > 1024 {
                        return Err(format!(
                            "render target board tree exceeds depth 1024 at {path}"
                        ));
                    }
                    board_count += 1;
                    if board_count > 16_384 {
                        return Err("render target board tree exceeds 16384 total boards".into());
                    }
                    stack.push((child, path, depth + 1));
                }
            }
        }
    }
    Ok(())
}

fn tween_timing(diagram: &TargetDiagram, path: &str) -> Result<(), String> {
    const MAX_TWEEN_FRAMES: usize =
        d2_rs_language::compiler::TweenSampling::Display.capacity() as usize;
    const MAX_TWEEN_DURATION_MS: i64 = 600_000;

    let frames = diagram.tween_frames.as_deref().unwrap_or_default().len();
    if frames > MAX_TWEEN_FRAMES {
        return Err(format!(
            "render target {path} has more than {MAX_TWEEN_FRAMES} tween frames"
        ));
    }
    let duration = diagram.tween_duration_ms;
    if duration > MAX_TWEEN_DURATION_MS
        || duration < frames as i64
        || (frames == 0 && duration != 0)
    {
        return Err(format!(
            "render target {path} has inconsistent tween duration {duration}ms for {frames} frames"
        ));
    }
    if let Some(times) = diagram
        .tween_frame_ends_ms
        .as_deref()
        .filter(|times| !times.is_empty())
    {
        if times.len() != frames {
            return Err(format!(
                "render target {path} requires one end time per tween frame"
            ));
        }
        let mut previous = 0;
        for (i, &time) in times.iter().enumerate() {
            if time <= previous || time > duration {
                return Err(format!(
                    "render target {path} has invalid tween frame time {time}ms at index {i}"
                ));
            }
            previous = time;
        }
    }
    Ok(())
}

fn text_numbers(
    path: &str,
    prefix: &str,
    label: &str,
    underline_progress: Option<crate::target::GoFloat>,
    markdown_strike: Option<&crate::target::TargetMarkdownStrike>,
    [font_size, width, height]: [i64; 3],
) -> Result<(), String> {
    for (field, progress) in [
        ("underlineProgress", underline_progress),
        (
            "markdownStrike.progress",
            markdown_strike.map(|strike| strike.progress),
        ),
    ] {
        if let Some(progress) = progress
            && !(0.0..=1.0).contains(&progress.0)
        {
            return Err(invalid(
                path,
                &format!("{prefix}{field}"),
                number(progress.0),
                "must be finite and within [0,1]",
            ));
        }
    }
    if let Some(strike) = markdown_strike {
        if strike.plain_ranges.len() > label.len() {
            return Err(format!(
                "render target {path}.{prefix}markdownStrike has more ranges than label bytes"
            ));
        }
        let mut last = 0.0;
        for [start, end] in &strike.plain_ranges {
            if !(start.0 >= last && end.0 > start.0 && end.0 <= 1.0) {
                return Err(format!(
                    "render target {path}.{prefix}markdownStrike.plainRanges must be ordered, nonoverlapping fractions within [0,1]"
                ));
            }
            last = end.0;
        }
    }
    for (field, value) in [
        ("fontSize", font_size),
        ("labelWidth", width),
        ("labelHeight", height),
    ] {
        if value < 0 {
            return Err(invalid(
                path,
                &format!("{prefix}{field}"),
                value,
                "must be non-negative",
            ));
        }
    }
    Ok(())
}

fn opacity(path: &str, value: f64) -> Result<(), String> {
    if !value.is_finite() || !(0.0..=1.0).contains(&value) {
        return Err(invalid(
            path,
            "opacity",
            number(value),
            "must be finite and within [0,1]",
        ));
    }
    Ok(())
}

fn stroke_offset(path: &str, width: i64, offset: f64) -> Result<(), String> {
    if offset > -1.0
        && offset < 1.0
        && (width > 0 || offset >= 0.0)
        && (width < i64::MAX || offset <= 0.0)
    {
        return Ok(());
    }
    Err(invalid(
        path,
        "strokeWidthOffset",
        number(offset),
        "must be subpixel and keep stroke width in range",
    ))
}

fn dash(path: &str, value: f64, width: f64) -> Result<(), String> {
    if !value.is_finite() || value < 0.0 {
        return Err(invalid(
            path,
            "strokeDash",
            number(value),
            "must be finite and non-negative",
        ));
    }
    if value > 0.0 && width > 0.0 {
        let (dash, gap) = svgpath::get_stroke_dash_attributes(width, value);
        if !dash.is_finite() || !gap.is_finite() || dash < 0.0 || gap < 0.0 {
            return Err(invalid(
                path,
                "strokeDash",
                number(value),
                "must produce finite non-negative dash lengths with strokeWidth",
            ));
        }
    }
    Ok(())
}

fn validate_motion_clip(clip: Option<&TargetMotionBox>, path: &str) -> Result<(), String> {
    if let Some(clip) = clip
        && (clip.width <= 0 || clip.height <= 0)
    {
        return Err(invalid(
            path,
            "motionClip",
            format_args!(
                "&{{{{{} {}}} {} {}}}",
                clip.x, clip.y, clip.width, clip.height
            ),
            "must have positive dimensions",
        ));
    }
    Ok(())
}

fn shape_numbers(s: &TargetShape, path: &str) -> Result<(), String> {
    if let Some(offset) = &s.motion_offset
        && !(offset.x.0.abs() < 1.0 && offset.y.0.abs() < 1.0)
    {
        return Err(invalid(
            path,
            "motionOffset",
            format_args!("&{{{} {}}}", number(offset.x.0), number(offset.y.0)),
            "must be a finite subpixel translation",
        ));
    }
    if !(0.0..=1.0).contains(&s.motion_scale.0) {
        return Err(invalid(
            path,
            "motionScale",
            number(s.motion_scale.0),
            "must be between zero and one",
        ));
    }
    validate_motion_clip(s.motion_clip.as_deref(), path)?;
    if let Some(progress) = s.outline_progress
        && !(0.0..=1.0).contains(&progress.0)
    {
        return Err(invalid(
            path,
            "outlineProgress",
            number(progress.0),
            "must be finite and within [0,1]",
        ));
    }
    if let Some(reveal) = s.row_reveal
        && (s.shape_type != "sql-table"
            || s.width <= 0
            || s.height <= 0
            || reveal.full_height < s.height
            || s.columns.as_deref().unwrap_or_default().is_empty()
            || s.sql_row_height() > s.height as f64)
    {
        return Err(invalid(
            path,
            "rowReveal",
            format!("{reveal:?}"),
            "must describe rows within a growing SQL table",
        ));
    }
    if !s.primary_key.is_empty() {
        let columns = s.columns.as_deref().unwrap_or_default();
        if s.shape_type != "sql-table"
            || s.primary_key.len() < 2
            || s.primary_key.len() > columns.len()
        {
            return Err(invalid(
                path,
                "primaryKey length",
                s.primary_key.len(),
                "must contain at least two distinct SQL table column indices",
            ));
        }
        let mut seen = vec![false; columns.len()];
        for &index in s.primary_key.iter() {
            let Some(slot) = usize::try_from(index)
                .ok()
                .filter(|slot| *slot < columns.len())
            else {
                return Err(invalid(
                    path,
                    "primaryKey index",
                    index,
                    "must name a distinct SQL table column in range",
                ));
            };
            if seen[slot] {
                return Err(invalid(
                    path,
                    "primaryKey index",
                    index,
                    "must name a distinct SQL table column in range",
                ));
            }
            seen[slot] = true;
        }
        for column in columns {
            if column
                .constraint
                .as_deref()
                .unwrap_or_default()
                .iter()
                .any(|constraint| matches!(constraint.as_str(), "primary-key" | "primary_key"))
            {
                return Err(invalid(
                    path,
                    "primaryKey",
                    &column.name.label,
                    "cannot be used with a primary-key column constraint",
                ));
            }
        }
    }
    if s.primary_key_label_width < 0 {
        return Err(invalid(
            path,
            "primaryKeyLabelWidth",
            s.primary_key_label_width,
            "must be non-negative",
        ));
    }
    if let Some(t) = &s.sketch_fill_transition {
        if !super::sketch::valid_pencil_paint(&t.from) || !super::sketch::valid_pencil_paint(&t.to)
        {
            return Err(format!(
                "render target {path} sketchFillTransition requires solid fills"
            ));
        }
        if !(0.0..=1.0).contains(&t.progress.0) {
            return Err(invalid(
                path,
                "sketchFillTransition.progress",
                number(t.progress.0),
                "must be finite and within [0,1]",
            ));
        }
    }
    for (field, value) in [
        ("width", s.width),
        ("height", s.height),
        ("strokeWidth", s.stroke_width),
        ("borderRadius", s.border_radius),
        ("iconBorderRadius", s.icon_border_radius),
    ] {
        if value < 0 {
            return Err(invalid(path, field, value, "must be non-negative"));
        }
    }
    opacity(path, s.opacity.0)?;
    if let Some(b) = &s.motion_label_box
        && (b.width <= 0 || b.height <= 0)
    {
        return Err(invalid(
            path,
            "motionLabelBox",
            format!("{b:?}"),
            "must have positive dimensions",
        ));
    }
    stroke_offset(path, s.stroke_width, s.stroke_width_offset.0)?;
    dash(path, s.stroke_dash.0, s.rendered_stroke_width())?;
    if let Some(ratio) = s.content_aspect_ratio {
        if !ratio.0.is_finite() || ratio.0 <= 0.0 {
            return Err(invalid(
                path,
                "contentAspectRatio",
                number(ratio.0),
                "must be finite and greater than zero",
            ));
        }
    }
    text_numbers(
        path,
        "",
        &s.label,
        s.underline_progress,
        s.markdown_strike.as_deref(),
        [s.font_size, s.label_width, s.label_height],
    )?;
    let stroke =
        super::target_methods::stroke_width_extent(s.stroke_width, s.stroke_width_offset.0);
    integer_bounds(path, [s.pos.x, s.pos.y], [s.width, s.height], stroke)
}

fn integer_bounds(
    path: &str,
    [x, y]: [i64; 2],
    [width, height]: [i64; 2],
    stroke: i64,
) -> Result<(), String> {
    let half_stroke = stroke / 2 + stroke % 2;
    for (axis, position, dimension) in [("pos.x", x, width), ("pos.y", y, height)] {
        if position.checked_sub(half_stroke).is_none() {
            return Err(invalid(
                path,
                axis,
                position,
                "must fit bounds arithmetic with strokeWidth",
            ));
        }
        let end = position.checked_add(dimension).ok_or_else(|| {
            invalid(
                path,
                axis,
                position,
                "must fit bounds arithmetic with its dimension",
            )
        })?;
        if end.checked_add(half_stroke).is_none() {
            return Err(invalid(
                path,
                axis,
                position,
                "must fit bounds arithmetic with strokeWidth",
            ));
        }
    }
    Ok(())
}

fn validate_shape(s: &TargetShape, path: &str) -> Result<(), String> {
    shape_numbers(s, path)?;
    if s.shape_type == "image" && s.icon.is_none() {
        return Err(format!("render target {path} image is missing an icon"));
    }
    Ok(())
}

fn arrow(value: &str, path: &str) -> Result<(), String> {
    if !matches!(
        value,
        "none"
            | "arrow"
            | "unfilled-triangle"
            | "triangle"
            | "line"
            | "filled-diamond"
            | "diamond"
            | "filled-circle"
            | "circle"
            | "cross"
            | "filled-box"
            | "box"
            | "cf-one"
            | "cf-many"
            | "cf-one-required"
            | "cf-many-required"
    ) {
        return Err(format!(
            "render target {path} uses unsupported arrowhead {}",
            quote(value.as_bytes())
        ));
    }
    Ok(())
}

fn endpoint_text(t: &TargetText, path: &str, prefix: &str) -> Result<(), String> {
    text_numbers(
        path,
        prefix,
        &t.label,
        t.underline_progress,
        t.markdown_strike.as_deref(),
        [t.font_size, t.label_width, t.label_height],
    )
}

fn connection_numbers(c: &TargetConnection, path: &str) -> Result<(), String> {
    validate_motion_clip(c.motion_clip.as_deref(), path)?;
    if c.stroke_width < 0 {
        return Err(invalid(
            path,
            "strokeWidth",
            c.stroke_width,
            "must be non-negative",
        ));
    }
    opacity(path, c.opacity.0)?;
    if let Some(caption) = &c.motion_label {
        if c.label.is_empty() {
            return Err(invalid(
                path,
                "motionLabel",
                format!("{caption:?}"),
                "requires a connection caption",
            ));
        }
        let caption_path = format!("{path}.motionLabel");
        // Caption fills extend beyond the text box.
        integer_bounds(
            &caption_path,
            [caption.x, caption.y],
            [c.label_width, c.label_height],
            8,
        )?;
        opacity(&caption_path, caption.opacity.0)?;
    }
    if !c.motion_tip.is_empty()
        && (c.is_curve || !matches!(c.motion_tip.as_str(), "source" | "destination"))
    {
        return Err(invalid(
            path,
            "motionTip",
            &c.motion_tip,
            "requires the source or destination of a polyline trace",
        ));
    }
    if c.motion_dash_offset.0 != 0.0
        && (!c.motion_dash_offset.0.is_finite() || c.stroke_dash.0 <= 0.0 || c.animated)
    {
        return Err(invalid(
            path,
            "motionDashOffset",
            number(c.motion_dash_offset.0),
            "requires a finite offset on a dashed, non-animated stroke",
        ));
    }
    stroke_offset(path, c.stroke_width, c.stroke_width_offset.0)?;
    dash(path, c.stroke_dash.0, c.rendered_stroke_width())?;
    if !c.border_radius.0.is_finite() || c.border_radius.0 < 0.0 {
        return Err(invalid(
            path,
            "borderRadius",
            number(c.border_radius.0),
            "must be finite and non-negative",
        ));
    }
    validate_icon_motion(c, path)?;
    if !c.icon_border_radius.0.is_finite() || c.icon_border_radius.0 < 0.0 {
        return Err(invalid(
            path,
            "iconBorderRadius",
            number(c.icon_border_radius.0),
            "must be finite and non-negative",
        ));
    }
    if !c.label_percentage.0.is_finite() || !(0.0..=1.0).contains(&c.label_percentage.0) {
        return Err(invalid(
            path,
            "labelPercentage",
            number(c.label_percentage.0),
            "must be finite and within [0,1]",
        ));
    }
    text_numbers(
        path,
        "",
        &c.label,
        c.underline_progress,
        c.markdown_strike.as_deref(),
        [c.font_size, c.label_width, c.label_height],
    )?;
    if let Some(t) = &c.src_label {
        endpoint_text(t, path, "srcLabel.")?;
    }
    if let Some(t) = &c.dst_label {
        endpoint_text(t, path, "dstLabel.")?;
    }
    Ok(())
}

fn validate_icon_motion(c: &TargetConnection, path: &str) -> Result<(), String> {
    if !c.icon_shape.is_empty() {
        if !matches!(
            c.icon_shape.as_str(),
            "circle" | "square" | "triangle" | "diamond"
        ) {
            return Err(invalid(
                path,
                "iconShape",
                &c.icon_shape,
                "must be one of circle, square, triangle, diamond",
            ));
        }
        if c.icon.is_some() {
            return Err(invalid(
                path,
                "iconShape",
                &c.icon_shape,
                "cannot be combined with an image URL",
            ));
        }
    }
    if c.has_static_icon() && c.label.is_empty() {
        let position = c.icon_position.as_deref().unwrap_or_default();
        if !Position::from_string(position).is_edge_position() {
            return Err(invalid(
                path,
                "iconPosition",
                position,
                "must identify a connection icon position",
            ));
        }
    }
    if let Some(animation) = &c.icon_animation {
        if let Some(rate) = animation.rate
            && (!rate.0.is_finite() || rate.0 < 0.0)
        {
            return Err(invalid(
                path,
                "iconAnimation.rate",
                number(rate.0),
                "must be finite and non-negative",
            ));
        }
        if !(0..=i64::MAX / 1_000_000).contains(&animation.duration_ms) {
            return Err(invalid(
                path,
                "iconAnimation.durationMs",
                animation.duration_ms,
                "must be a non-negative representable duration in milliseconds",
            ));
        }
        if animation.rate.is_some() && animation.duration_ms > 0 {
            return Err(format!(
                "render target {path}.iconAnimation: specify either rate or durationMs"
            ));
        }
    }
    Ok(())
}

fn validate_connection(c: &TargetConnection, path: &str) -> Result<(), String> {
    connection_numbers(c, path)?;
    arrow(&c.src_arrow, &format!("{path}.srcArrow"))?;
    arrow(&c.dst_arrow, &format!("{path}.dstArrow"))?;
    let route = c.route.as_deref().unwrap_or(&[]);
    if route.len() < 2 {
        return Err(format!(
            "render target {path}.route must contain at least two points"
        ));
    }
    if c.is_curve && !(route.len() - 1).is_multiple_of(3) {
        return Err(format!(
            "render target {path}.route must contain 1+3n points for a cubic connection"
        ));
    }
    let mut previous = None;
    let mut route_extent = c.rendered_stroke_width();
    if c.icon_animation.is_some() {
        route_extent = route_extent.max(c.icon_size() as f64);
    }
    let half_stroke = (route_extent / 2.0).ceil();
    for (i, point) in route.iter().enumerate() {
        let point = point
            .as_ref()
            .ok_or_else(|| format!("render target {path}.route[{i}] is nil"))?;
        if !point.x.0.is_finite() || !point.y.0.is_finite() {
            return Err(format!(
                "render target {path}.route[{i}] must contain finite coordinates"
            ));
        }
        for (field, value) in [("x", point.x.0), ("y", point.y.0)] {
            if value.floor() - half_stroke <= i64::MIN as f64
                || value.ceil() + half_stroke >= i64::MAX as f64
            {
                return Err(invalid(
                    &format!("{path}.route[{i}]"),
                    field,
                    number(value),
                    "must fit integer bounds arithmetic",
                ));
            }
        }
        if let Some((x, y)) = previous {
            let dx: f64 = point.x.0 - x;
            let dy: f64 = point.y.0 - y;
            // Pinned ARM64 render_validation.go:199 rounds dx*dx, then
            // FMADDD accumulates dy*dy (run68-asm/validation.log).
            let length_squared = dy.mul_add(dy, dx * dx);
            if !length_squared.is_finite() || length_squared == 0.0 {
                return Err(format!(
                    "render target {path}.route[{}:{i}] must have a finite, non-zero segment length",
                    i - 1
                ));
            }
        }
        previous = Some((point.x.0, point.y.0));
    }
    if !c.label.is_empty() {
        if !Position::from_string(&c.label_position).is_edge_position() {
            return Err(format!(
                "render target {path}.labelPosition {} is not a connection label position",
                quote(c.label_position.as_bytes())
            ));
        }
        let p = c.get_label_top_left();
        if !p.x.is_finite() || !p.y.is_finite() {
            return Err(format!(
                "render target {path}.labelPosition does not resolve to a finite point on the route"
            ));
        }
    }
    for (name, text, is_dst) in [
        ("srcLabel", &c.src_label, false),
        ("dstLabel", &c.dst_label, true),
    ] {
        if text.as_ref().is_some_and(|t| !t.label.is_empty()) {
            let p = c.get_arrowhead_label_position(is_dst);
            if !p.x.is_finite() || !p.y.is_finite() {
                return Err(format!(
                    "render target {path}.{name} does not resolve to a finite point on the route"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagram(shape: serde_json::Value) -> TargetDiagram {
        serde_json::from_value(serde_json::json!({"shapes": [shape]})).unwrap()
    }

    #[test]
    fn primary_key_validation_matches_v0_10_1() {
        let short = diagram(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0],
            "columns": [{}, {}],
        }));
        assert_eq!(
            validate(&short).unwrap_err(),
            "render target root.shapes[0].primaryKey length has invalid value 1: must contain at least two distinct SQL table column indices"
        );
        let constrained = diagram(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "columns": [{"name": {"label": "id"}, "constraint": ["primary_key"]}, {}],
        }));
        assert_eq!(
            validate(&constrained).unwrap_err(),
            "render target root.shapes[0].primaryKey has invalid value id: cannot be used with a primary-key column constraint"
        );
        let negative = diagram(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "primaryKeyLabelWidth": -1,
            "columns": [{}, {}],
        }));
        assert_eq!(
            validate(&negative).unwrap_err(),
            "render target root.shapes[0].primaryKeyLabelWidth has invalid value -1: must be non-negative"
        );
        let ok = diagram(serde_json::json!({
            "type": "sql-table",
            "primaryKey": [0, 1],
            "columns": [{}, {}],
            "width": 80,
            "height": 40,
        }));
        assert_eq!(validate(&ok), Ok(()));
    }
}
