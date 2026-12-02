// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2svg/d2svg.go: Render, RenderMultiboard,
// drawShape, drawConnection, arrowhead markers, path data, label masks and
// text.

use d2_rs_core::stable_sort::StableSort;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::Write as _;

use base64::Engine as _;

use super::animate::underline;
use super::color::{self, ConnectionGradient, Matrix, PathEndpoints, define_gradient};
use super::connection::{self, ConnectionPath, CrossingConnection, PathCommand};
use super::element::{ThemableElement, Theme, resolve_theme_color};
use super::geo::{self, Point, Vector};
use super::label::Position;
use super::shape;
use super::svgpath;
use super::svgtext::{escape_text, format_float, scoped_id, svg_id};
use super::target_methods::*;
use super::theme_css;
use crate::target::playback::drawn_outline;
use crate::target::{
    TargetConnection, TargetDiagram, TargetMotionBox, TargetShape, TargetThemeOverrides,
};

pub(crate) const DEFAULT_PADDING: i64 = 100;
pub(crate) const BASE_STYLESHEET: &str = include_str!("assets/style.css");
const DOTS: &str = include_str!("assets/dots.txt");
const LINES: &str = include_str!("assets/lines.txt");

/// d2svg.RenderOpts.
#[derive(Clone, Debug, Default)]
pub struct RenderOpts {
    pub pad: Option<i64>,
    pub sketch: Option<bool>,
    /// Mode dispatch belongs to d2-rs-isometric::svg, above the flat renderer
    /// in the dependency graph. The flat-only entry points do not dispatch.
    pub isometric: Option<bool>,
    pub center: Option<bool>,
    pub theme_id: Option<i64>,
    pub dark_theme_id: Option<i64>,
    pub theme_overrides: Option<TargetThemeOverrides>,
    pub dark_theme_overrides: Option<TargetThemeOverrides>,
    pub scale: Option<f64>,
    pub master_id: String,
    /// Diagram.Bytes to hash instead of the target's own (see
    /// RenderOptions::d2svg_hash_input).
    pub hash_input_override: Option<Vec<u8>>,
    pub no_xml_tag: Option<bool>,
    pub salt: Option<String>,
    pub omit_version: Option<bool>,
    pub custom_fonts: d2_rs_text::d2fonts::CustomFonts,
}

/// Go D2 release recorded in compatible render outputs.
pub const VERSION: &str = "v0.10.1";

/// d2svg.RenderMultiboard.
pub(crate) fn render_multiboard(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
) -> Result<Vec<Vec<u8>>, String> {
    super::target_validation::validate(diagram)?;
    render_multiboard_validated(diagram, opts, false, &mut Ok)
}

pub(crate) fn render_multiboard_with(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    force_appendix: bool,
    process: &mut impl FnMut(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<Vec<Vec<u8>>, String> {
    super::target_validation::validate(diagram)?;
    render_multiboard_validated(diagram, opts, force_appendix, process)
}

fn render_multiboard_validated(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    force_appendix: bool,
    process: &mut impl FnMut(Vec<u8>) -> Result<Vec<u8>, String>,
) -> Result<Vec<Vec<u8>>, String> {
    let mut boards = Vec::new();
    for child in diagram
        .layers
        .iter()
        .flatten()
        .chain(diagram.scenarios.iter().flatten())
        .chain(diagram.steps.iter().flatten())
        .flatten()
    {
        boards.extend(render_multiboard_validated(
            child,
            opts,
            force_appendix,
            process,
        )?);
    }
    if !diagram.is_folder_only {
        super::paint_validation::links(diagram)?;
        let mut svg = process(render_validated(diagram, opts)?)?;
        if force_appendix {
            svg = super::appendix::append(diagram, &opts.master_id, &svg, opts.scale, true)?;
        }
        boards.insert(0, svg);
    }
    Ok(boards)
}

fn invalid_padding_error(pad: i64) -> String {
    format!("padding {pad} produces invalid SVG dimensions")
}

/// d2svg.validatePadding (Go int is 64-bit on the pinned platforms).
fn validate_padding(tl: (i64, i64), br: (i64, i64), pad: i64) -> Result<i64, String> {
    let double_pad = pad
        .checked_add(pad)
        .ok_or_else(|| invalid_padding_error(pad))?;
    for (low, high) in [(tl.0, br.0), (tl.1, br.1)] {
        low.checked_sub(pad)
            .ok_or_else(|| invalid_padding_error(pad))?;
        let size = high
            .checked_sub(low)
            .ok_or_else(|| invalid_padding_error(pad))?;
        size.checked_add(double_pad)
            .ok_or_else(|| invalid_padding_error(pad))?;
    }
    Ok(pad)
}

/// d2svg.expandDimensions.
fn expand_dimensions(
    left: i64,
    top: i64,
    width: i64,
    height: i64,
    amount: i64,
) -> Result<(i64, i64, i64, i64), ()> {
    let double = amount.checked_add(amount).ok_or(())?;
    Ok((
        left.checked_sub(amount).ok_or(())?,
        top.checked_sub(amount).ok_or(())?,
        width.checked_add(double).ok_or(())?,
        height.checked_add(double).ok_or(())?,
    ))
}

/// d2svg.dimensions.
fn dimensions(
    diagram: &TargetDiagram,
    pad: i64,
    tl: (i64, i64),
    br: (i64, i64),
) -> Result<(i64, i64, i64, i64), String> {
    let mut dims = (
        tl.0 - pad,
        tl.1 - pad,
        br.0 - tl.0 + pad * 2,
        br.1 - tl.1 + pad * 2,
    );
    super::legend::expand_dimensions_for_legend(diagram, pad, tl, br, &mut dims, false)?;
    Ok(dims)
}

enum Object<'a> {
    Shape(&'a TargetShape),
    Connection(usize, &'a TargetConnection),
}

impl Object<'_> {
    fn z_index(&self) -> i64 {
        match self {
            Self::Shape(shape) => shape.z_index,
            Self::Connection(_, connection) => connection.z_index,
        }
    }
}

/// d2svg.sortObjects (sort.SliceStable).
fn sort_objects(objects: &mut [Object<'_>]) {
    objects.stable_sort_by(|a, b| {
        let (za, zb) = (a.z_index(), b.z_index());
        if za != zb {
            return za.cmp(&zb);
        }
        match (a, b) {
            (Object::Shape(sa), Object::Shape(sb)) => sa.level.cmp(&sb.level),
            (Object::Shape(_), Object::Connection(..)) => std::cmp::Ordering::Less,
            (Object::Connection(..), Object::Shape(_)) => std::cmp::Ordering::Greater,
            (Object::Connection(..), Object::Connection(..)) => std::cmp::Ordering::Equal,
        }
    });
}

/// d2svg.hash: FNV-1a 32 of s + "lalalas", in decimal.
pub(crate) fn hash(s: &str) -> String {
    hash_base(s, 10)
}

/// d2svg.hash with strconv.FormatUint base. Compact marker IDs use base 36.
pub(crate) fn hash_base(s: &str, base: u32) -> String {
    let mut h = 2_166_136_261u32;
    for byte in s.bytes().chain("lalalas".bytes()) {
        h = (h ^ u32::from(byte)).wrapping_mul(16_777_619);
    }
    if base == 10 {
        return h.to_string();
    }
    const DIGITS: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if h == 0 {
        return "0".to_owned();
    }
    let mut buf = [0u8; 8];
    let mut n = h;
    let mut i = buf.len();
    while n > 0 {
        i -= 1;
        buf[i] = DIGITS[(n % base) as usize];
        n /= base;
    }
    String::from_utf8_lossy(&buf[i..]).into_owned()
}

/// d2svg.Render.
pub(crate) fn render(diagram: &TargetDiagram, opts: &RenderOpts) -> Result<Vec<u8>, String> {
    render_with_image_size(diagram, opts, None)
}

pub(super) fn render_with_image_size(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    image_size: Option<&super::shape_image::ImageSize<'_>>,
) -> Result<Vec<u8>, String> {
    super::paint_validation::links(diagram)?;
    super::target_validation::validate(diagram)?;
    render_board(diagram, opts, None, image_size)
}

pub(crate) fn render_validated(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
) -> Result<Vec<u8>, String> {
    render_validated_with_icons(diagram, opts, None)
}

pub(super) fn render_validated_with_icons(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    icon_schedules: Option<&super::animate::icon_timeline::Schedules<'_>>,
) -> Result<Vec<u8>, String> {
    render_board(diagram, opts, icon_schedules, None)
}

fn render_board(
    diagram: &TargetDiagram,
    opts: &RenderOpts,
    icon_schedules: Option<&super::animate::icon_timeline::Schedules<'_>>,
    image_size: Option<&super::shape_image::ImageSize<'_>>,
) -> Result<Vec<u8>, String> {
    super::paint_validation::validate(diagram, opts)?;
    let (tl, br) = diagram.go_bounding_box()?;
    let pad = match opts.pad {
        Some(pad) => validate_padding(tl, br, pad)?,
        None => DEFAULT_PADDING,
    };
    let sketch = opts.sketch == Some(true);
    let theme_id = opts.theme_id.unwrap_or(0);
    let dark_theme_id = opts.dark_theme_id;
    let scale = opts.scale;

    let mut buf = String::new();
    let shapes = diagram.shapes_slice();
    let connections = diagram.connections_slice();
    if shapes.iter().any(|s| s.shadow) {
        define_shadow_filter(&mut buf);
    }
    let root = &diagram.root;
    let mut defined = BTreeSet::new();
    // d2svg.defineGradients, in Render's order. The closure must not live
    // past this block: later writes borrow `buf` again, and the background
    // rewrite defines its own paints after those writes.
    {
        let mut define = |value: &str| {
            if color::is_gradient(value)
                && let Some(gradient) = color::parse_gradient(value)
            {
                define_gradient(&mut buf, &mut defined, &gradient);
            }
        };
        define(&root.fill);
        define(&root.stroke);
        for s in shapes {
            let resolved = with_shape_gradient_angles(s);
            let s = resolved.as_ref();
            define(&s.fill);
            define(&s.stroke);
            define(&s.color);
            if let Some(fill) = s.label_fill.as_deref() {
                define(fill);
            }
        }
        for c in connections {
            let resolved = with_connection_gradient_angles(c);
            let c = resolved.as_ref();
            define(&c.color);
            define(c.fill_str());
        }
    }

    let mut diagram_hash = match &opts.hash_input_override {
        Some(bytes) => crate::target_hash_id_from_input(bytes, opts.salt.as_deref()),
        None => diagram.hash_id(opts.salt.as_deref())?,
    };
    let isolated_diagram_hash = diagram_hash.clone();
    if !opts.master_id.is_empty() {
        diagram_hash.clone_from(&opts.master_id);
    }

    let mut objects: Vec<Object<'_>> = shapes.iter().map(Object::Shape).collect();
    objects.extend(
        connections
            .iter()
            .enumerate()
            .map(|(i, c)| Object::Connection(i, c)),
    );
    sort_objects(&mut objects);
    let id_to_shape: std::collections::HashMap<&str, &TargetShape> =
        shapes.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut appendix_buf = String::new();
    let mut label_masks = Vec::new();
    let mut moving_masks = Vec::new();
    let mut light_theme = Theme::find(theme_id);
    light_theme.apply_overrides(opts.theme_overrides.as_ref());
    let dark_theme = dark_theme_id.map(|id| {
        let mut theme = Theme::find(id);
        theme.apply_overrides(opts.dark_theme_overrides.as_ref());
        theme
    });
    let inline_theme = dark_theme.is_none().then_some(&light_theme);
    let share_themes =
        if !sketch && opts.master_id.is_empty() && super::stylesheet::uses_default_stylesheet() {
            let mut themes = vec![light_theme.clone()];
            if let Some(theme) = &dark_theme {
                themes.push(theme.clone());
            }
            themes
        } else {
            Vec::new()
        };
    let paint_visible = |raw: &str| {
        connection::paint_visible(resolve_theme_color(&light_theme, raw))
            && (!color::is_theme_color(raw)
                || dark_theme
                    .as_ref()
                    .is_none_or(|theme| connection::paint_visible(resolve_theme_color(theme, raw))))
    };
    let crossings = connection::connection_crossings(
        connections.iter().map(|c| CrossingConnection {
            path: connection_path(c, &id_to_shape),
            z_index: c.z_index,
            opacity: c.opacity.0,
            stroke: &c.stroke,
            stroke_dash: c.stroke_dash.0,
            animated: c.animated,
        }),
        sketch,
        paint_visible,
    );
    let lifeline_gaps =
        super::sequence::lifeline_label_gaps(shapes, connections, sketch, paint_visible);
    let mut markdown = super::markdown::MarkdownRenderer::new(
        diagram.font_family.as_deref(),
        diagram.mono_font_family.as_deref(),
        inline_theme,
    );
    markdown.set_custom_fonts(&opts.custom_fonts);
    let mut wire_segments = Vec::new();
    let mut edge_blocked = Vec::new();
    if !share_themes.is_empty() {
        edge_blocked = crossings.iter().map(|gaps| !gaps.is_empty()).collect();
        for connection in connections {
            let mut segments = Vec::new();
            if connection
                .route
                .as_ref()
                .is_some_and(|route| route.len() >= 2)
            {
                let path = connection_path(connection, &id_to_shape);
                super::shared_stroke::collect_wire_segments(&path, &mut segments);
            }
            wire_segments.push(segments);
        }
    }
    let (border_plans, border_owned) = super::shared_stroke::shape_border_plans(
        shapes,
        connections,
        &share_themes,
        &wire_segments,
        &edge_blocked,
        true,
    );
    let (left, top, w, h) = {
        let mut dims = dimensions(diagram, pad, tl, br)?;
        super::legend::expand_dimensions_for_legend(diagram, pad, tl, br, &mut dims, true)?;
        dims
    };
    if w < 0 || h < 0 {
        return Err(invalid_padding_error(pad));
    }
    let crossing_viewport = super::crossing::Viewport {
        left,
        top,
        width: w,
        height: h,
    };
    let crossing_effects = super::crossing::plan_crossings(
        crossing_viewport,
        &isolated_diagram_hash,
        &crossings,
        connections,
        shapes,
        !opts.master_id.is_empty(),
        lifeline_gaps,
    );
    // d2svg.sharedShaftPaths: only with the default stylesheet and no master.
    let shafts = if share_themes.is_empty() {
        std::collections::HashMap::new()
    } else {
        let owned = |i: usize| border_owned.get(i).copied().unwrap_or(false);
        let commands: Vec<Vec<super::shared_shaft::ShaftCmd>> = connections
            .iter()
            .map(|c| {
                if super::shared_shaft::can_share_shaft(c)
                    && c.route.as_ref().is_some_and(|route| route.len() >= 2)
                {
                    super::shared_shaft::path_commands(&connection_path(c, &id_to_shape))
                } else {
                    Vec::new()
                }
            })
            .collect();
        super::shared_shaft::shared_shaft_paths(connections, &commands, |i| {
            !owned(i)
                && crossing_effects.get(i).and_then(Option::as_ref).is_none()
                && !commands[i].is_empty()
                && super::shared_stroke::shareable_class_values(connections[i].classes.iter())
                && super::shared_stroke::opaque_stroke_in(&connections[i].stroke, &share_themes)
        })
    };
    let has_activations = shapes
        .iter()
        .any(|shape| shape.sequence_role == "span" && shape.opacity.0 > 0.0);
    let mut captions = String::new();
    for object in &objects {
        if !captions.is_empty() && object.z_index() > 4 {
            buf.push_str(&captions);
            captions.clear();
        }
        let label_mask = match object {
            Object::Connection(index, c) => {
                let shaft = shafts.get(index);
                let shared = shaft.is_some();
                if let Some(shaft) = shaft.filter(|shaft| !shaft.path.is_empty()) {
                    // Mask the shaft and its markers together, as SVG does when a
                    // single path owns both.
                    write!(buf, r#"<g mask="url(#{isolated_diagram_hash})">"#).unwrap();
                    super::shared_shaft::draw_shared_shaft(&mut buf, c, &shaft.path, inline_theme);
                }
                let label_mask = draw_connection(
                    &mut buf,
                    &isolated_diagram_hash,
                    crossing_effects.get(*index).and_then(Option::as_ref),
                    c,
                    &mut defined,
                    &id_to_shape,
                    sketch,
                    inline_theme,
                    &mut markdown,
                    opts.master_id.is_empty(),
                    !shared,
                    shared || border_owned.get(*index).copied().unwrap_or(false),
                    icon_schedules,
                )?;
                if shaft.is_some_and(|shaft| shaft.last) {
                    buf.push_str("</g>");
                }
                if super::sequence::label_masks_stroke(c, paint_visible) {
                    label_mask
                } else {
                    String::new()
                }
            }
            Object::Shape(s) => {
                let plan = border_plans.get(s.id.as_str());
                let label_mask = draw_shape(
                    &mut buf,
                    &mut appendix_buf,
                    &diagram_hash,
                    &isolated_diagram_hash,
                    s,
                    sketch,
                    inline_theme,
                    &mut markdown,
                    &mut defined,
                    &share_themes,
                    plan.is_some_and(|plan| plan.hide),
                    plan.and_then(|plan| plan.region.as_ref()),
                    plan.and_then(|plan| plan.residual.as_ref()),
                    plan.map(|plan| plan.contours.as_slice()).unwrap_or(&[]),
                    (has_activations && super::sequence::overlay_caption(s, shapes, sketch))
                        .then_some(&mut captions),
                    image_size,
                )?;
                if !label_mask.is_empty()
                    && let Some(offset) = shape_offset(s)
                {
                    moving_masks.push((s.id.as_str(), offset));
                    format!(
                        "<g{}>{label_mask}</g>",
                        motion_translation(offset.x.0, offset.y.0)
                    )
                } else {
                    label_mask
                }
            }
        };
        if !label_mask.is_empty() {
            label_masks.push(label_mask);
        }
    }
    buf.push_str(&captions);
    buf += &appendix_buf;
    super::annotation::draw_annotations(
        &mut buf,
        diagram,
        inline_theme,
        &mut defined,
        &mut markdown,
    )?;
    if super::legend::has_items(diagram) {
        let mut legend_buf = String::new();
        super::legend::render_legend(
            &mut legend_buf,
            diagram,
            &diagram_hash,
            inline_theme,
            &mut defined,
            &share_themes,
            image_size,
        )?;
        buf += &legend_buf;
    }

    // Border labels and legend connections can reference the mask on an
    // otherwise edgeless board.
    if !connections.is_empty()
        || !moving_masks.is_empty()
        || buf.contains(&format!("url(#{isolated_diagram_hash})"))
    {
        write!(
            buf,
            r#"<mask id="{isolated_diagram_hash}" maskUnits="userSpaceOnUse" x="{left}" y="{top}" width="{w}" height="{h}"><rect x="{left}" y="{top}" width="{w}" height="{h}" fill="white"/>"#
        )
        .unwrap();
        for label_mask in label_masks {
            buf.push_str(&label_mask);
        }
        buf.push_str("</mask>");
        for (id, offset) in moving_masks {
            let mask = moving_border_mask_id(&isolated_diagram_hash, id);
            let translation = motion_translation(-offset.x.0, -offset.y.0);
            write!(
                buf,
                r#"<mask id="{mask}" maskUnits="userSpaceOnUse" x="{left}" y="{top}" width="{w}" height="{h}"><rect x="{left}" y="{top}" width="{w}" height="{h}" fill="white"{translation} mask="url(#{isolated_diagram_hash})"/></mask>"#
            ).unwrap();
        }
    }
    super::crossing::write_crossings(&mut buf, &crossing_effects, &crossings, crossing_viewport);

    let mut theme_stylesheet = String::new();
    if opts.master_id.is_empty() {
        theme_stylesheet = theme_css::theme_css(
            &diagram_hash,
            Some(theme_id),
            dark_theme_id,
            opts.theme_overrides.as_ref(),
            opts.dark_theme_overrides.as_ref(),
        )?;
    }

    let stroke_width = root.rendered_stroke_width();
    let stroke_padding = (stroke_width / 2.0).ceil() as i64;
    let invalid = |_| invalid_padding_error(pad);
    let (mut left, mut top, mut w, mut h) =
        expand_dimensions(left, top, w, h, stroke_padding).map_err(invalid)?;
    let mut background = ThemableElement::new("rect", inline_theme);
    background.x = left as f64;
    background.y = top as f64;
    background.width = w as f64;
    background.height = h as f64;
    let bg_fill = color::gradient_for_box(&root.fill, background.width, background.height);
    let bg_stroke = color::gradient_for_box(&root.stroke, background.width, background.height);
    {
        let mut define = |value: &str| {
            if color::is_gradient(value)
                && let Some(gradient) = color::parse_gradient(value)
            {
                define_gradient(&mut buf, &mut defined, &gradient);
            }
        };
        if bg_fill.as_ref() != root.fill {
            define(bg_fill.as_ref());
        }
        if bg_stroke.as_ref() != root.stroke {
            define(bg_stroke.as_ref());
        }
    }
    background.fill = bg_fill.into_owned();
    background.stroke = bg_stroke.into_owned();
    background.fill_pattern = root.fill_pattern_str().to_owned();
    if root.border_radius != 0 || !super::stylesheet::uses_default_stylesheet() {
        background.rx = root.border_radius as f64;
    }
    if root.stroke_dash.0 != 0.0 {
        let (dash, gap) = svgpath::get_stroke_dash_attributes(stroke_width, root.stroke_dash.0);
        background.stroke_dash_array = format!("{}, {}", format_float(dash), format_float(gap));
    }
    background.attributes = format!(r#"stroke-width="{}""#, format_float(stroke_width));
    (left, top, w, h) = expand_dimensions(left, top, w, h, stroke_padding).map_err(invalid)?;

    let mut double_border = String::new();
    if root.double_border {
        (left, top, w, h) =
            expand_dimensions(left, top, w, h, stroke_padding + INNER_BORDER_OFFSET)
                .map_err(invalid)?;
        let mut outer = background.clone();
        background.fill = "transparent".into();
        outer.x = left as f64;
        outer.y = top as f64;
        outer.width = w as f64;
        outer.height = h as f64;
        double_border = outer.render();
        (left, top, w, h) = expand_dimensions(left, top, w, h, stroke_padding).map_err(invalid)?;
    }
    let background_str = background.render();

    let mut upper = String::new();
    let compact = super::stylesheet::uses_default_stylesheet();
    let mut style_start = 0usize;
    let mut pattern_classes: Option<BTreeSet<String>> = None;
    if opts.master_id.is_empty() {
        let (corpora, classes) = super::fonts::collect_font_corpora_and_classes(&buf);
        pattern_classes.clone_from(&classes);
        let mut corpora = corpora;
        if shapes
            .iter()
            .any(|s| !s.tooltip.is_empty() || !s.link.is_empty() || !s.pretty_link_str().is_empty())
        {
            corpora = None;
        }
        theme_stylesheet = match &classes {
            None => theme_css::prune_theme_css(
                &theme_stylesheet,
                &[&buf, &background_str, &double_border],
            ),
            Some(classes) => theme_css::prune_theme_css_with_classes(
                &theme_stylesheet,
                Some(classes.clone()),
                &[&background_str, &double_border],
            ),
        };
        style_start = super::stylesheet::write_diagram_css(
            &mut upper,
            &diagram_hash,
            &buf,
            diagram.font_family.as_deref(),
            diagram.mono_font_family.as_deref(),
            &(diagram.get_corpus()? + &markdown.generated_corpus()),
            corpora.as_ref(),
            classes.as_ref(),
            &theme_stylesheet,
            &opts.custom_fonts,
            compact,
        )?;
        if sketch && !compact {
            super::sketch::define_fill_patterns(&mut upper, &diagram_hash);
        }
    }

    let mut pattern_defs = String::new();
    let used_patterns =
        super::fill_patterns::used_fill_patterns(&buf, &diagram_hash, pattern_classes.as_ref());
    for pattern in super::fill_patterns::FILL_PATTERNS {
        if used_patterns.contains(pattern) || root.fill_pattern_str().eq_ignore_ascii_case(pattern)
        {
            if pattern_defs.is_empty() {
                if !compact {
                    upper += r#"<style type="text/css"><![CDATA["#;
                } else if !opts.master_id.is_empty() {
                    upper.push_str("<style>");
                    style_start = upper.len();
                }
            }
            if pattern != "none" {
                pattern_defs +=
                    &match pattern {
                        "dots" => DOTS.replace("%s", &diagram_hash),
                        "lines" => LINES.replace("%s", &diagram_hash),
                        "grain" => crate::patternassets::grain_svg_template()
                            .replace("%[1]s", &diagram_hash),
                        "paper" => crate::patternassets::paper_svg_template()
                            .replace("%[1]s", &diagram_hash),
                        _ => String::new(),
                    };
            }
            if compact {
                super::stylesheet::write_pattern_rule(&mut upper, pattern, &diagram_hash);
            } else {
                write!(
                    upper,
                    "\n.{pattern}-overlay {{\n\tfill: url(#{pattern}-{diagram_hash});\n\tmix-blend-mode: multiply;\n}}"
                )
                .unwrap();
            }
        }
    }
    if compact && style_start != 0 {
        super::stylesheet::close_style(&mut upper, style_start);
    } else if !pattern_defs.is_empty() {
        upper += "]]></style>";
    }
    if compact && sketch && opts.master_id.is_empty() {
        super::sketch::define_fill_patterns(&mut upper, &diagram_hash);
    }
    if !pattern_defs.is_empty() {
        upper.push_str("<defs>");
        upper += &pattern_defs;
        upper.push_str("</defs>");
    }

    let alignment = if opts.center == Some(true) {
        "xMidYMid"
    } else {
        "xMinYMin"
    };
    let (mut opening, mut xml_tag, mut closing, mut id_attr, mut tag) =
        (String::new(), "", "", "", "g");
    if opts.master_id.is_empty() {
        let dimensions = scale
            .map(|scale| super::svgtext::scaled_dimensions(w, h, scale))
            .transpose()?
            .unwrap_or_default();
        let mut opening_tag = String::from(r#"<svg xmlns="http://www.w3.org/2000/svg""#);
        if !compact || buf.contains("xlink:") || upper.contains("xlink:") {
            opening_tag.push_str(r#" xmlns:xlink="http://www.w3.org/1999/xlink""#);
        }
        if opts.omit_version != Some(true) {
            opening_tag.push_str(&format!(r#" data-d2-version="{VERSION}""#));
        }
        opening_tag.push_str(&format!(
            r#" preserveAspectRatio="{alignment} meet" viewBox="0 0 {w} {h}"{dimensions}>"#
        ));
        opening = opening_tag;
        if opts.no_xml_tag != Some(true) {
            xml_tag = r#"<?xml version="1.0" encoding="utf-8"?>"#;
        }
        closing = "</svg>";
        id_attr = "d2-svg";
        tag = "svg";
    }
    let doc = format!(
        r#"{xml_tag}{opening}<{tag} class="{diagram_hash} {id_attr}" width="{w}" height="{h}" viewBox="{left} {top} {w} {h}">{double_border}{background_str}{upper}{buf}</{tag}>{closing}"#
    );
    // d2svg.go renderValidated: still alternatives for embedded animated SVGs.
    super::svgposter::apply_images(doc.into_bytes(), super::svgposter::RENDER_MAX_OUTPUT)
}

/// d2svg.defineShadowFilter.
fn define_shadow_filter(buf: &mut String) {
    buf.push_str(
        "<defs>\n\t<filter id=\"shadow-filter\" width=\"200%\" height=\"200%\" x=\"-50%\" y=\"-50%\">\n\t\t<feGaussianBlur stdDeviation=\"1.7 \" in=\"SourceGraphic\"></feGaussianBlur>\n\t\t<feFlood flood-color=\"#3d4574\" flood-opacity=\"0.4\" result=\"ShadowFeFlood\" in=\"SourceGraphic\"></feFlood>\n\t\t<feComposite in=\"ShadowFeFlood\" in2=\"SourceAlpha\" operator=\"in\" result=\"ShadowFeComposite\"></feComposite>\n\t\t<feOffset dx=\"3\" dy=\"5\" result=\"ShadowFeOffset\" in=\"ShadowFeComposite\"></feOffset>\n\t\t<feBlend in=\"SourceGraphic\" in2=\"ShadowFeOffset\" mode=\"normal\" result=\"ShadowFeBlend\"></feBlend>\n\t</filter>\n</defs>",
    );
}

/// d2svg.arrowheadMarkerID. Compact IDs trim the `d2-` scope, use base 36,
/// and end in `_` so a shorter paint hash cannot match inside another ID.
fn arrowhead_marker_id(
    diagram_hash: &str,
    is_target: bool,
    c: &TargetConnection,
    paint: &str,
    placement: &str,
    compact: bool,
) -> String {
    let arrowhead = if is_target {
        &c.dst_arrow
    } else {
        &c.src_arrow
    };
    let (scope, base, end) = if compact {
        (
            diagram_hash.strip_prefix("d2-").unwrap_or(diagram_hash),
            36,
            "_",
        )
    } else {
        (diagram_hash, 10, "")
    };
    let mut id = format!(
        "mk-{scope}-{}",
        hash_base(
            &format!(
                "{arrowhead},{is_target},{},{paint}",
                c.rendered_stroke_width()
            ),
            base,
        )
    );
    if !placement.is_empty() {
        id.push('-');
        id.push_str(&hash_base(placement, base));
    }
    id.push_str(end);
    id
}

fn points(values: &[f64]) -> String {
    values
        .chunks(2)
        .map(|pair| format!("{},{}", format_float(pair[0]), format_float(pair[1])))
        .collect::<Vec<_>>()
        .join(" ")
}

/// d2svg.arrowheadMarker.
fn arrowhead_marker(
    is_target: bool,
    id: &str,
    c: &TargetConnection,
    theme: Option<&Theme>,
    paint: &str,
    cross_paint: Option<&str>,
) -> String {
    let arrowhead = if is_target {
        c.dst_arrow.as_str()
    } else {
        c.src_arrow.as_str()
    };
    let stroke_width = c.rendered_stroke_width();
    let (width, height) = arrowhead_dimensions(arrowhead, stroke_width);
    let stroke_attr = format!(r#"stroke-width="{}""#, format_float(stroke_width));
    let path = match arrowhead {
        "arrow" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.fill = paint.to_owned();
            el.class_name = "connection".into();
            el.attributes.clone_from(&stroke_attr);
            el.points = if is_target {
                points(&[
                    0.,
                    0.,
                    width,
                    height / 2.,
                    0.,
                    height,
                    width / 4.,
                    height / 2.,
                ])
            } else {
                points(&[
                    0.,
                    height / 2.,
                    width,
                    0.,
                    width * 3. / 4.,
                    height / 2.,
                    width,
                    height,
                ])
            };
            el.render()
        }
        "unfilled-triangle" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.fill = BG_COLOR.into();
            el.stroke = paint.to_owned();
            el.class_name = "connection".into();
            el.attributes.clone_from(&stroke_attr);
            let inset = stroke_width / 2.;
            el.points = if is_target {
                points(&[
                    inset,
                    inset,
                    width - inset,
                    height / 2.0,
                    inset,
                    height - inset,
                ])
            } else {
                points(&[
                    width - inset,
                    inset,
                    inset,
                    height / 2.0,
                    width - inset,
                    height - inset,
                ])
            };
            el.render()
        }
        "triangle" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.fill = paint.to_owned();
            el.class_name = "connection".into();
            el.attributes.clone_from(&stroke_attr);
            el.points = if is_target {
                points(&[0., 0., width, height / 2.0, 0., height])
            } else {
                points(&[width, 0., 0., height / 2.0, width, height])
            };
            el.render()
        }
        "line" => {
            let mut el = ThemableElement::new("polyline", theme);
            el.fill = "none".into();
            el.class_name = "connection".into();
            el.stroke = paint.to_owned();
            el.attributes.clone_from(&stroke_attr);
            let s = stroke_width / 2.;
            el.points = if is_target {
                points(&[s, s, width - s, height / 2., s, height - s])
            } else {
                points(&[width - s, s, s, height / 2., width - s, height - s])
            };
            el.render()
        }
        "filled-diamond" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.class_name = "connection".into();
            el.fill = paint.to_owned();
            el.attributes.clone_from(&stroke_attr);
            el.points = points(&[
                0.,
                height / 2.0,
                width / 2.0,
                0.,
                width,
                height / 2.0,
                width / 2.0,
                height,
            ]);
            el.render()
        }
        "diamond" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.class_name = "connection".into();
            el.fill = BG_COLOR.into();
            el.stroke = paint.to_owned();
            el.attributes.clone_from(&stroke_attr);
            el.points = if is_target {
                points(&[
                    0.,
                    height / 2.0,
                    width / 2.,
                    height / 8.,
                    width,
                    height / 2.0,
                    width / 2.0,
                    height * 0.9,
                ])
            } else {
                points(&[
                    width / 8.,
                    height / 2.0,
                    width * 0.6,
                    height / 8.,
                    width * 1.1,
                    height / 2.0,
                    width * 0.6,
                    height * 7. / 8.,
                ])
            };
            el.render()
        }
        "filled-circle" | "circle" => {
            let radius = width / 2.;
            let mut el = ThemableElement::new("circle", theme);
            el.cy = radius;
            if arrowhead == "filled-circle" {
                el.r = radius - stroke_width / 2.;
                el.fill = paint.to_owned();
                el.class_name = "connection".into();
            } else {
                el.r = radius - stroke_width;
                el.fill = BG_COLOR.into();
                el.stroke = paint.to_owned();
            }
            el.attributes.clone_from(&stroke_attr);
            el.cx = if is_target {
                radius + stroke_width / 2.
            } else {
                radius - stroke_width / 2.
            };
            el.render()
        }
        "cross" => {
            let inset = stroke_width / 8.;
            let angle = std::f64::consts::PI / 4.;
            let origin = Point::new(width / 2., height / 2.);
            // Go ARM64: cos*x - sin*y and sin*x + cos*y fuse the second product.
            let (sin, cos) = (geo::gomath::sin(angle), geo::gomath::cos(angle));
            let new_origin = Point::new(
                (-sin).mul_add(origin.y, cos * origin.x),
                cos.mul_add(origin.y, sin * origin.x),
            );
            let mut cross = ThemableElement::new("polygon", theme);
            let p = |x: f64, y: f64| format!("{},{}", format_float(x), format_float(y));
            cross.points = format!(
                "{} {} {} {}, {} {} {} {} {} {} {} {}",
                p(0., height / 2. + inset),
                p(width / 2. - inset, height / 2. + inset),
                p(width / 2. - inset, height),
                p(width / 2. + inset, height),
                p(width / 2. + inset, height / 2. + inset),
                p(width, height / 2. + inset),
                p(width, height / 2. - inset),
                p(width / 2. + inset, height / 2. - inset),
                p(width / 2. + inset, 0.),
                p(width / 2. - inset, 0.),
                p(width / 2. - inset, height / 2. - inset),
                p(0., height / 2. - inset),
            );
            cross.transform = format!(
                "translate({}, {}) rotate(45)",
                format_float(-new_origin.x + width / 2.),
                format_float(-new_origin.y + height / 2.)
            );
            if let Some(paint) = cross_paint {
                cross.stroke = paint.to_owned();
            }
            let mut child = ThemableElement::new("path", theme);
            child.d = if is_target {
                format!("M{} {}", p(width / 2., height / 2.), p(width, height / 2.))
            } else {
                format!("M{} {}", p(width / 2., height / 2.), p(0., height / 2.))
            };
            let mut g = ThemableElement::new("g", theme);
            g.fill = BG_COLOR.into();
            g.stroke = paint.to_owned();
            g.class_name = "connection".into();
            g.attributes.clone_from(&stroke_attr);
            g.content = format!("{}{}", cross.render(), child.render());
            g.render()
        }
        "filled-box" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.class_name = "connection".into();
            el.fill = paint.to_owned();
            el.attributes.clone_from(&stroke_attr);
            el.points = points(&[0., 0., 0., height, width, height, width, 0.]);
            el.render()
        }
        "box" => {
            let mut el = ThemableElement::new("polygon", theme);
            el.class_name = "connection".into();
            el.fill = BG_COLOR.into();
            el.stroke = paint.to_owned();
            el.attributes.clone_from(&stroke_attr);
            el.style = format!("{}stroke-linejoin:miter;", el.style);
            let inset = stroke_width / 2.;
            el.points = points(&[
                inset,
                inset,
                inset,
                height - inset,
                width - inset,
                height - inset,
                width - inset,
                inset,
            ]);
            el.render()
        }
        "cf-one" | "cf-many" | "cf-one-required" | "cf-many-required" => {
            // Go ARM64 fuses 3.0 + sw*1.8.
            let offset = geo::go_fmadd(stroke_width, 1.8, 3.0);
            let p = |x: f64, y: f64| format!("{},{}", format_float(x), format_float(y));
            let mut modifier;
            if arrowhead == "cf-one-required" || arrowhead == "cf-many-required" {
                modifier = ThemableElement::new("path", theme);
                modifier.d = format!("M{} {}", p(offset, 0.), p(offset, height));
            } else {
                modifier = ThemableElement::new("circle", theme);
                modifier.cx = offset / 2.0 + 2.0;
                modifier.cy = height / 2.0;
                modifier.r = offset / 2.0;
            }
            modifier.fill = BG_COLOR.into();
            modifier.stroke = paint.to_owned();
            modifier.class_name = "connection".into();
            modifier.attributes.clone_from(&stroke_attr);
            let mut child = ThemableElement::new("path", theme);
            child.d = if arrowhead == "cf-many" || arrowhead == "cf-many-required" {
                format!(
                    "M{} {} M{} {} M{} {}",
                    p(width - 3.0, height / 2.0),
                    p(width + offset, height / 2.0),
                    p(offset + 3.0, height / 2.0),
                    p(width + offset, 0.),
                    p(offset + 3.0, height / 2.0),
                    p(width + offset, height)
                )
            } else {
                format!(
                    "M{} {} M{} {}",
                    p(width - 3.0, height / 2.0),
                    p(width + offset, height / 2.0),
                    p(offset * 2.0, 0.),
                    p(offset * 2.0, height)
                )
            };
            let mut g = ThemableElement::new("g", theme);
            if !is_target {
                g.transform = format!(
                    "scale(-1) translate(-{}, -{})",
                    format_float(width),
                    format_float(height)
                );
            }
            g.fill = BG_COLOR.into();
            g.stroke = paint.to_owned();
            g.class_name = "connection".into();
            g.attributes.clone_from(&stroke_attr);
            g.content = format!("{}{}", modifier.render(), child.render());
            g.render()
        }
        _ => return String::new(),
    };
    let ref_y = height / 2.0;
    let ref_x = marker_ref_x(arrowhead, is_target, stroke_width, width);
    let width = if arrowhead == "diamond" {
        width * 1.1
    } else {
        width
    };
    let attrs = [
        format!(
            r#"<marker id="{id}" markerWidth="{}" markerHeight="{}" refX="{}" refY="{}""#,
            format_float(width),
            format_float(height),
            format_float(ref_x),
            format_float(ref_y)
        ),
        format!(
            r#"viewBox="0 0 {} {}""#,
            format_float(width),
            format_float(height)
        ),
        r#"orient="auto" markerUnits="userSpaceOnUse">"#.to_owned(),
    ]
    .join(" ");
    format!("{attrs}{path}</marker>")
}

fn marker_ref_x(arrowhead: &str, is_target: bool, stroke_width: f64, width: f64) -> f64 {
    match (arrowhead, is_target) {
        ("diamond", true) => geo::go_fmsub(0.6, stroke_width, width),
        ("diamond", false) => geo::go_fmadd(0.6, stroke_width, width / 8.0),
        (_, true) => geo::go_fmsub(1.5, stroke_width, width),
        (_, false) => 1.5 * stroke_width,
    }
}

/// d2svg.arrowheadAdjustment.
pub(super) fn connection_path<'a>(
    c: &'a TargetConnection,
    shapes: &std::collections::HashMap<&str, &TargetShape>,
) -> ConnectionPath<'a, impl Fn(usize) -> Point + use<'a>> {
    let stroke_width = |id| {
        shapes
            .get(id)
            .copied()
            .map_or(0.0, TargetShape::rendered_stroke_width)
    };
    let route = c.route.as_ref().map_or(&[][..], |route| &route[..]);
    ConnectionPath {
        point: move |i: usize| {
            route[i]
                .as_ref()
                .map_or(Point::default(), |p| Point::new(p.x.0, p.y.0))
        },
        len: route.len(),
        is_curve: c.is_curve,
        border_radius: c.border_radius.0,
        stroke_width: c.rendered_stroke_width(),
        src_arrow: &c.src_arrow,
        dst_arrow: &c.dst_arrow,
        src_width: stroke_width(c.src.as_str()),
        dst_width: stroke_width(c.dst.as_str()),
        motion_tip: &c.motion_tip,
    }
}

/// d2svg.pathData.
fn path_data(
    geometry: &ConnectionPath<'_, impl Fn(usize) -> Point>,
    adjustments: (Point, Point),
    mut endpoints: Option<&mut PathEndpoints>,
) -> String {
    let mut path = String::new();
    let f = format_float;
    geometry.visit(adjustments, |command| {
        if !path.is_empty() {
            path.push(' ');
        }
        let (kind, points, count) = match command {
            PathCommand::Move(start) => {
                if let Some(endpoints) = &mut endpoints {
                    endpoints.move_to(start);
                }
                write!(&mut path, "M {} {}", f(start.x), f(start.y)).unwrap();
                return true;
            }
            PathCommand::Line(end) => ('L', [end; 3], 1),
            PathCommand::Cubic(a, b, end) => ('C', [a, b, end], 3),
            PathCommand::SmoothCubic(b, end) => ('S', [b, end, end], 2),
        };
        path.push(kind);
        for &point in &points[..count] {
            write!(&mut path, " {} {}", f(point.x), f(point.y)).unwrap();
            if let Some(endpoints) = &mut endpoints {
                endpoints.add(point);
            }
        }
        true
    });
    path
}

/// d2svg.makeLabelMask.
fn make_label_mask(tl: Point, width: i64, height: i64, opacity: f64) -> String {
    let fill = if opacity != 1.0 {
        format!("rgba(0,0,0,{opacity:.2})")
    } else {
        "black".into()
    };
    format!(
        r#"<rect x="{}" y="{}" width="{}" height="{height}" fill="{fill}"/>"#,
        format_float(tl.x - 2.),
        format_float(tl.y),
        width + 4
    )
}

/// d2svg.makeBorderLabelMask. Sketch mode passes the shape position: shapes
/// are drawn translated there, and the hand-drawn border is wider (3x).
#[allow(clippy::too_many_arguments)]
fn make_border_label_mask(
    position: Position,
    tl: Point,
    label_width: i64,
    label_height: i64,
    b: &geo::Box,
    stroke_width: f64,
    opacity: f64,
    shape_pos: Option<Point>,
) -> String {
    let fill = if opacity != 1.0 {
        format!("rgba(0,0,0,{opacity:.2})")
    } else {
        "black".into()
    };
    let mut sw = stroke_width;
    if shape_pos.is_some() {
        sw *= 3.;
    }
    use Position::*;
    let (x, y, w, h) = match position {
        BorderTopLeft | BorderTopCenter | BorderTopRight => (
            tl.x - 2.,
            b.top_left.y - sw / 2.,
            (label_width + 4) as f64,
            sw,
        ),
        BorderBottomLeft | BorderBottomCenter | BorderBottomRight => (
            tl.x - 2.,
            b.top_left.y + b.height - sw / 2.,
            (label_width + 4) as f64,
            sw,
        ),
        BorderLeftTop | BorderLeftMiddle | BorderLeftBottom => (
            b.top_left.x - sw / 2.,
            tl.y - 2.,
            sw,
            (label_height + 4) as f64,
        ),
        BorderRightTop | BorderRightMiddle | BorderRightBottom => (
            b.top_left.x + b.width - sw / 2.,
            tl.y - 2.,
            sw,
            (label_height + 4) as f64,
        ),
        _ => return String::new(),
    };
    let (x, y) = match shape_pos {
        Some(p) => (x - p.x, y - p.y),
        None => (x, y),
    };
    format!(
        r#"<rect x="{}" y="{}" width="{}" height="{}" fill="{fill}"/>"#,
        format_float(x),
        format_float(y),
        format_float(w),
        format_float(h)
    )
}

/// d2svg.RenderText.
pub(crate) fn render_text(text: &str, x: f64, height: f64) -> String {
    if !text.contains('\n') {
        return escape_text(text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate() {
        let dy = if i == 0 {
            0.0
        } else {
            height / lines.len() as f64
        };
        let mut escaped = escape_text(line);
        if escaped.is_empty() {
            escaped = " ".into();
        }
        write!(
            out,
            r#"<tspan x="{}" dy="{}">{escaped}</tspan>"#,
            format_float(x),
            format_float(dy)
        )
        .unwrap();
    }
    out
}

pub(super) fn base64_class(id: &str) -> String {
    base64::engine::general_purpose::URL_SAFE.encode(escape_text(id))
}

pub(super) fn font_class(family: &str, bold: bool, italic: bool, underline: bool) -> String {
    let mut class = if family == "mono" {
        "text-mono".to_owned()
    } else {
        "text".to_owned()
    };
    if bold {
        class += "-bold";
    } else if italic {
        class += "-italic";
    }
    if underline {
        class += " text-underline";
    }
    class
}

fn open_motion_viewport(w: &mut String, clip: &TargetMotionBox) {
    // Matching viewport and viewBox coordinates preserve the children's positions.
    let TargetMotionBox {
        x,
        y,
        width,
        height,
    } = *clip;
    write!(
        w,
        r#"<svg x="{x}" y="{y}" width="{width}" height="{height}" viewBox="{x} {y} {width} {height}" overflow="hidden">"#
    ).unwrap();
}

/// d2svg.defineShapeGradients. Legend icons are resized copies and are not
/// in the diagram shape list, so Render's gradient pre-pass never defines them.
pub(super) fn define_shape_gradients(
    out: &mut String,
    defined: &mut BTreeSet<String>,
    shape: &TargetShape,
) {
    let resolved = with_shape_gradient_angles(shape);
    let shape = resolved.as_ref();
    for value in [
        shape.fill.as_str(),
        shape.stroke.as_str(),
        shape.color.as_str(),
        shape.label_fill.as_deref().unwrap_or(""),
    ] {
        if color::is_gradient(value)
            && let Some(gradient) = color::parse_gradient(value)
        {
            define_gradient(out, defined, &gradient);
        }
    }
}

fn with_shape_gradient_angles(s: &TargetShape) -> Cow<'_, TargetShape> {
    let (w, h) = (s.width as f64, s.height as f64);
    let (lw, lh) = (s.label_width as f64, s.label_height as f64);
    let fill = color::gradient_for_box(&s.fill, w, h);
    let stroke = color::gradient_for_box(&s.stroke, w, h);
    let color_paint = color::gradient_for_box(&s.color, lw, lh);
    let label_fill = s
        .label_fill
        .as_deref()
        .map(|fill| color::gradient_for_box(fill, lw, lh));
    let changed = matches!(fill, Cow::Owned(_))
        || matches!(stroke, Cow::Owned(_))
        || matches!(color_paint, Cow::Owned(_))
        || matches!(label_fill, Some(Cow::Owned(_)));
    if !changed {
        return Cow::Borrowed(s);
    }
    let mut owned = s.clone();
    if let Cow::Owned(fill) = fill {
        owned.fill = fill;
    }
    if let Cow::Owned(stroke) = stroke {
        owned.stroke = stroke;
    }
    if let Cow::Owned(color_paint) = color_paint {
        owned.color = color_paint;
    }
    if let Some(Cow::Owned(fill)) = label_fill {
        owned.label_fill = Some(fill);
    }
    Cow::Owned(owned)
}

fn with_connection_gradient_angles(c: &TargetConnection) -> Cow<'_, TargetConnection> {
    let (lw, lh) = (c.label_width as f64, c.label_height as f64);
    let (fw, fh) = if c.language.is_empty() {
        (lw + 8.0, lh + 6.0)
    } else {
        (lw, lh)
    };
    let color_paint = color::gradient_for_box(&c.color, lw, lh);
    let fill = color::gradient_for_box(c.fill_str(), fw, fh);
    let stroke = if c.stroke.starts_with("linear-gradient(") && c.stroke.contains("deg") {
        let (w, h) = color::connection_gradient_size(c);
        color::gradient_for_box(&c.stroke, w, h)
    } else {
        Cow::Borrowed(c.stroke.as_str())
    };
    let changed = matches!(stroke, Cow::Owned(_))
        || matches!(color_paint, Cow::Owned(_))
        || matches!(fill, Cow::Owned(_));
    if !changed {
        return Cow::Borrowed(c);
    }
    let mut owned = c.clone();
    if let Cow::Owned(stroke) = stroke {
        owned.stroke = stroke;
    }
    if let Cow::Owned(color_paint) = color_paint {
        owned.color = color_paint;
    }
    if let Cow::Owned(fill) = fill {
        owned.fill = Some(fill);
    }
    Cow::Owned(owned)
}

/// d2svg.drawConnection.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_connection(
    w: &mut String,
    diagram_hash: &str,
    crossing: Option<&super::crossing::CrossingEffect>,
    c: &TargetConnection,
    defined: &mut BTreeSet<String>,
    id_to_shape: &std::collections::HashMap<&str, &TargetShape>,
    sketch: bool,
    theme: Option<&Theme>,
    markdown: &mut super::markdown::MarkdownRenderer<'_>,
    compact_markers: bool,
    board_mask: bool,
    hide_shaft: bool,
    icon_schedules: Option<&super::animate::icon_timeline::Schedules<'_>>,
) -> Result<String, String> {
    let mut resolved = with_connection_gradient_angles(c);
    if c.sequence_number > 0 && c.language.is_empty() {
        resolved.to_mut().label = c.numbered_caption().into_owned();
    }
    let c = resolved.as_ref();
    if let Some(clip) = &c.motion_clip {
        open_motion_viewport(w, clip);
    }
    let opacity_style = if c.opacity.0 != 1.0 {
        format!(" style='opacity:{}'", format_float(c.opacity.0))
    } else {
        String::new()
    };
    let mut classes = vec![base64_class(&c.id)];
    classes.extend(c.classes.iter().cloned());
    write!(
        w,
        r#"<g class="{}"{opacity_style}>"#,
        super::markup::escape_attribute(classes.join(" "))
    )
    .unwrap();
    let geometry = connection_path(c, id_to_shape);
    if geometry.len < 2 {
        return Err(crate::RenderError::SourceRouteIndex {
            index: 1,
            length: geometry.len,
        }
        .to_string());
    }
    let adjustments = geometry.adjustments();
    let (src_adj, dst_adj) = adjustments;
    let has_gradient = color::is_gradient(&c.stroke);
    let route = if sketch || has_gradient {
        c.route_points()
    } else {
        Vec::new()
    };
    let gradient = if has_gradient {
        let base = color::parse_gradient(&c.stroke).ok_or("invalid connection stroke gradient")?;
        let gradient = ConnectionGradient::new(c, &route, base);
        gradient.define(w, defined);
        Some(gradient)
    } else {
        None
    };
    let stroke = gradient
        .as_ref()
        .map(|gradient| gradient.paint(w, defined, Matrix::IDENTITY));
    let stroke = stroke.as_deref().unwrap_or(&c.stroke);
    let mut endpoints = PathEndpoints::default();
    let path = path_data(
        &geometry,
        adjustments,
        (gradient.is_some() && !sketch).then_some(&mut endpoints),
    );
    let mut marker = |is_target: bool, arrowhead: &str| -> Result<String, String> {
        if arrowhead == "none" || (sketch && gradient.is_some()) {
            return Ok(String::new());
        }
        let world_to_endpoint = gradient.as_ref().map(|_| endpoints.placement(is_target));
        let position = world_to_endpoint
            .map(|placement| placement.go_sprint())
            .unwrap_or_default();
        let id = arrowhead_marker_id(
            diagram_hash,
            is_target,
            c,
            stroke,
            &position,
            compact_markers,
        );
        if !defined.contains(&id) {
            let (mut paint, mut cross_paint) = (None, None);
            if let Some((gradient, placement)) = gradient.as_ref().zip(world_to_endpoint) {
                let sw = c.rendered_stroke_width();
                let (width, height) = arrowhead_dimensions(arrowhead, sw);
                let ref_x = marker_ref_x(arrowhead, is_target, sw, width);
                let mut transform = Matrix::translate(ref_x, height / 2.0).mul(placement);
                if !is_target && arrowhead.starts_with("cf-") {
                    transform = Matrix::translate(width, height)
                        .mul(Matrix::scale(-1.0, -1.0))
                        .mul(transform);
                }
                paint = Some(gradient.paint(w, defined, transform));
                if arrowhead == "cross" {
                    let (x, y) = (width / 2.0, height / 2.0);
                    let cross_transform = Matrix::translate(x, y)
                        .mul(Matrix::rotate(-std::f64::consts::FRAC_PI_4))
                        .mul(Matrix::translate(-x, -y))
                        .mul(transform);
                    cross_paint = Some(gradient.paint(w, defined, cross_transform));
                }
            }
            let marker = arrowhead_marker(
                is_target,
                &id,
                c,
                theme,
                paint.as_deref().unwrap_or(stroke),
                cross_paint.as_deref(),
            );
            if marker.is_empty() {
                return Err(format!("received empty arrow head marker for: {}", c.id));
            }
            w.push_str(&marker);
            defined.insert(id.clone());
        }
        let attr = if is_target {
            "marker-end"
        } else {
            "marker-start"
        };
        Ok(format!(r#"{attr}="url(#{id})" "#))
    };
    let marker_start = marker(false, &c.src_arrow)?;
    let marker_end = marker(true, &c.dst_arrow)?;
    if let Some(icon) = &c.icon {
        if let Some(position) = c.get_icon_position() {
            let clip = if c.icon_border_radius.0 != 0.0 {
                format!(
                    r#" clip-path="inset(0 round {}px)""#,
                    format_float(c.icon_border_radius.0)
                )
            } else {
                String::new()
            };
            write!(
                w,
                r#"<image href="{}" x="{}" y="{}" width="{DEFAULT_ICON_SIZE}" height="{DEFAULT_ICON_SIZE}"{clip}/>"#,
                super::markup::escape_attribute(crate::target::url(icon)),
                format_float(position.x),
                format_float(position.y)
            )
            .unwrap();
        }
    } else if let Some(position) = c.get_icon_position() {
        let size = c.icon_size() as f64;
        super::connection_icons::draw_connection_icon(
            w,
            c,
            Point::new(position.x + size / 2.0, position.y + size / 2.0),
            stroke,
            theme,
        );
    }
    let mut label_tl = Point::new(0., 0.);
    let mut label_mask = String::new();
    if !c.label.is_empty() {
        if geometry.len < 2 {
            return Err(crate::RenderError::SourceNilPointer {
                source_site: "d2svg.drawConnection:1136",
            }
            .to_string());
        }
        label_tl = c
            .label_top_left_with_widths(&c.route_points(), |id| {
                id_to_shape
                    .get(id)
                    .map_or(0.0, |shape| shape.rendered_stroke_width())
            })
            .unwrap_or_default();
        label_tl.x = label_tl.x.round();
        label_tl.y = label_tl.y.round();
        let mut mask_tl = label_tl;
        let mut width = c.label_width;
        if c.has_static_icon() {
            let size = c.icon_size();
            width += CONNECTION_ICON_LABEL_GAP + size;
            mask_tl.x -= (CONNECTION_ICON_LABEL_GAP + size) as f64;
        }
        let opacity = if Position::from_string(&c.label_position).is_on_edge() {
            1.0
        } else {
            0.75
        };
        let caption_opacity = c
            .motion_label
            .as_ref()
            .map_or(1.0, |caption| caption.opacity.0);
        label_mask = make_label_mask(mask_tl, width, c.label_height, opacity * caption_opacity);
    } else if c.has_static_icon() {
        if let Some(position) = c.get_icon_position() {
            let size = c.icon_size();
            let edge = Position::from_string(c.icon_position.as_deref().unwrap_or("")).is_on_edge();
            label_mask = make_label_mask(position, size, size, if edge { 1.0 } else { 0.75 });
        }
    }
    let crossing = crossing.filter(|effect| !effect.id.is_empty());
    let replaces_board = crossing.is_some_and(|effect| effect.replaces_empty_mask);
    let wrap_crossing =
        crossing.is_some_and(|effect| sketch || (effect.mask && !effect.replaces_empty_mask));
    if let Some(effect) = crossing.filter(|_| wrap_crossing) {
        let name = if effect.mask { "mask" } else { "clip-path" };
        write!(w, r#"<g {name}="url(#{})">"#, effect.id).unwrap();
    }
    let mut path_attrs = String::new();
    if board_mask && !replaces_board {
        write!(path_attrs, r#"mask="url(#{diagram_hash})" "#).unwrap();
    }
    if let Some(effect) = crossing.filter(|_| !wrap_crossing) {
        let name = if effect.mask { "mask" } else { "clip-path" };
        write!(path_attrs, r#"{name}="url(#{})" "#, effect.id).unwrap();
    }
    let animated_class = if c.animated {
        " animated-connection"
    } else {
        ""
    };
    let both_or_neither = (c.dst_arrow == "none") == (c.src_arrow == "none");
    // Go appends marker attributes, then pathAttrs. stroke-opacity is the last
    // pathAttr, so it follows the markers and the board mask.
    let with_hidden_shaft = |mut attributes: String| {
        if hide_shaft {
            if !attributes.is_empty() && !attributes.ends_with(' ') {
                attributes.push(' ');
            }
            attributes.push_str(r#"stroke-opacity="0""#);
        }
        attributes
    };
    if sketch {
        let attributes = if path_attrs.is_empty() {
            Vec::new()
        } else {
            super::markup::parse_attributes(&path_attrs)?
        };
        w.push_str(&super::sketch::connection_with_paint(
            c,
            &path,
            &attributes,
            stroke,
        )?);
        let arrows = super::sketch::arrowheads(c, &route, src_adj, dst_adj, |point, angle| {
            gradient.as_ref().map(|gradient| {
                gradient.paint(
                    w,
                    defined,
                    Matrix::endpoint(point, angle * std::f64::consts::PI / 180.0),
                )
            })
        });
        w.push_str(&arrows);
    } else if c.animated && both_or_neither {
        let (path1, path2) = svgpath::split_path(&path, 0.5)?;
        let mut el1 = ThemableElement::new("path", theme);
        el1.d = path1;
        el1.fill = "none".into();
        el1.stroke = stroke.to_owned();
        el1.class_name = format!("connection{animated_class}");
        el1.style = c.css_style() + "animation-direction: reverse;";
        el1.attributes = with_hidden_shaft(format!("{marker_start}{path_attrs}"));
        w.push_str(&el1.render());
        let mut el2 = ThemableElement::new("path", theme);
        el2.d = path2;
        el2.fill = "none".into();
        el2.stroke = stroke.to_owned();
        el2.class_name = format!("connection{animated_class}");
        el2.style = c.css_style();
        el2.attributes = with_hidden_shaft(format!("{marker_end}{path_attrs}"));
        w.push_str(&el2.render());
    } else {
        let mut el = ThemableElement::new("path", theme);
        el.d = path;
        el.fill = "none".into();
        el.stroke = stroke.to_owned();
        el.class_name = format!("connection{animated_class}");
        el.style = c.css_style();
        el.attributes = with_hidden_shaft(format!("{marker_start}{marker_end}{path_attrs}"));
        w.push_str(&el.render());
    }
    if wrap_crossing {
        w.push_str("</g>");
    }
    if c.icon_animation.is_some() {
        super::connection_icons::draw_moving_connection_icons(
            w,
            diagram_hash,
            c,
            id_to_shape,
            stroke,
            theme,
            board_mask.then_some(diagram_hash),
            icon_schedules.and_then(|schedules| schedules.get(c.id.as_str())),
            icon_schedules.is_some(),
        );
    }
    let motion_caption = c.motion_label.as_ref().filter(|_| !c.label.is_empty());
    if let Some(caption) = motion_caption {
        write!(w, r#"<g opacity="{}">"#, format_float(caption.opacity.0)).unwrap();
    }
    if !c.label.is_empty() && !c.language.is_empty() {
        let rich_label_link = !c.link.is_empty();
        if rich_label_link {
            write!(
                w,
                r#"<a href="{}" xlink:href="{0}">"#,
                super::markup::escape_attribute(&c.link)
            )
            .unwrap();
        }
        let mut rich = Cow::Borrowed(c);
        let mut rich_tl = label_tl;
        if c.sequence_number > 0 {
            let mut number = ThemableElement::new("text", theme);
            number.x = label_tl.x;
            number.y = label_tl.y + c.font_size as f64;
            number.class_name = font_class(&c.font_family, c.bold, c.italic, false);
            number.style = format!("font-size:{}px", c.font_size);
            number.fill = c.get_font_color();
            number.content = format!("{}.", c.sequence_number);
            w.push_str(&number.render());
            rich_tl.x += c.sequence_number_width as f64;
            rich.to_mut().label_width -= c.sequence_number_width;
        }
        match c.language.as_str() {
            "latex" => super::latex::connection_label(w, &rich, rich_tl, theme)?,
            "markdown" => w.push_str(&markdown.render_connection_label(&rich, rich_tl, defined)?),
            _ => super::code::connection_label(w, &rich, rich_tl, theme, defined, markdown)?,
        }
        if rich_label_link {
            w.push_str("</a>");
        }
    } else if !c.label.is_empty() {
        let class = font_class(&c.font_family, c.bold, c.italic, c.underline);
        if !c.fill_str().is_empty() {
            let mut rect = ThemableElement::new("rect", theme);
            rect.rx = 10.;
            rect.x = label_tl.x - 4.;
            rect.y = label_tl.y - 3.;
            rect.width = c.label_width as f64 + 8.;
            rect.height = c.label_height as f64 + 6.;
            rect.fill = c.fill_str().to_owned();
            w.push_str(&rect.render());
        }
        let mut text = ThemableElement::new("text", theme);
        text.x = label_tl.x + c.label_width as f64 / 2.;
        text.y = label_tl.y + c.font_size as f64;
        text.class_name = class;
        text.style = format!("text-anchor:middle;font-size:{}px", c.font_size);
        let mut progress = c.underline_progress.map(|value| value.0);
        if !c.link.is_empty() {
            text.class_name += " text-underline text-link";
            write!(
                w,
                r#"<a href="{}" xlink:href="{0}">"#,
                super::markup::escape_attribute(&c.link)
            )
            .unwrap();
            progress = None;
        } else {
            text.fill = c.get_font_color();
            if c.label.contains('\n') {
                text.fill = color::paint_in_box(
                    w,
                    defined,
                    &text.fill,
                    label_tl.x,
                    label_tl.y,
                    c.label_width,
                    c.label_height,
                );
            }
        }
        underline::write_label(w, &mut text, &c.label, c.label_height as f64, progress);
        if let Some(strike) = &c.markdown_strike {
            underline::write_strike(
                w,
                &text,
                strike,
                c.label_width as f64,
                c.font_size as f64,
                theme,
                !c.link.is_empty(),
            );
        }
        if !c.link.is_empty() {
            w.push_str("</a>");
        }
    }
    if motion_caption.is_some() {
        w.push_str("</g>");
    }
    for (is_dst, label) in [(false, &c.src_label), (true, &c.dst_label)] {
        if let Some(label) = label.as_ref().filter(|l| !l.label.is_empty()) {
            w.push_str(&render_arrowhead_label(c, &label.label, is_dst, theme));
        }
    }
    w.push_str("</g>");
    if c.motion_clip.is_some() {
        w.push_str("</svg>");
    }
    Ok(if c.opacity.0 == 0.0 {
        String::new()
    } else {
        label_mask
    })
}

/// d2svg.renderArrowheadLabel.
fn render_arrowhead_label(
    c: &TargetConnection,
    text: &str,
    is_dst: bool,
    theme: Option<&Theme>,
) -> String {
    let label = if is_dst {
        c.dst_label.as_ref()
    } else {
        c.src_label.as_ref()
    }
    .expect("arrowhead label");
    let (width, height) = (label.label_width as f64, label.label_height as f64);
    let tl = c.get_arrowhead_label_position(is_dst);
    let mut el = ThemableElement::new("text", theme);
    el.x = tl.x + width / 2.;
    el.y = tl.y + c.font_size as f64;
    el.fill = FG_COLOR.into();
    if !label.color.is_empty() {
        el.fill.clone_from(&label.color);
    }
    el.class_name = "text-italic".into();
    el.style = format!("text-anchor:middle;font-size:{}px", c.font_size);
    el.content = render_text(text, el.x, height);
    el.render()
}

/// d2svg.renderOval.
fn render_oval(
    tl: Point,
    width: f64,
    height: f64,
    fill: &str,
    fill_pattern: &str,
    stroke: &str,
    style: &str,
    theme: Option<&Theme>,
) -> String {
    let mut el = ThemableElement::new("ellipse", theme);
    el.rx = width / 2.;
    el.ry = height / 2.;
    el.cx = tl.x + el.rx;
    el.cy = tl.y + el.ry;
    el.fill = fill.into();
    el.stroke = stroke.into();
    el.fill_pattern = fill_pattern.into();
    el.class_name = "shape".into();
    el.style = style.into();
    el.render()
}

/// d2svg.renderDoubleOval.
fn render_double_oval(
    tl: Point,
    width: f64,
    height: f64,
    fill: &str,
    fill_stroke: &str,
    stroke: &str,
    style: &str,
    theme: Option<&Theme>,
) -> String {
    let offset = INNER_BORDER_OFFSET as f64;
    let inner = tl.add_vector(&Vector::new(&[offset, offset]));
    render_oval(tl, width, height, fill, fill_stroke, stroke, style, theme)
        + &render_oval(
            inner,
            width - 10.,
            height - 10.,
            fill,
            "",
            stroke,
            style,
            theme,
        )
}

/// d2themes.ShapeTheme.
fn shape_theme(s: &TargetShape) -> (String, String) {
    if s.shape_type == "sql-table" || s.shape_type == "class" {
        (s.stroke.clone(), s.fill.clone())
    } else {
        (s.fill.clone(), s.stroke.clone())
    }
}

/// d2svg.render3DRect.
fn render_3d_rect(diagram_hash: &str, s: &TargetShape, theme: Option<&Theme>) -> String {
    let (px, py) = (s.pos.x, s.pos.y);
    let off = THREE_DEE_OFFSET;
    let move_to = |x: i64, y: i64| format!("M{},{}", x + px, y + py);
    let line_to = |x: i64, y: i64| format!("L{},{}", x + px, y + py);
    let mut border_segments = vec![move_to(0, 0)];
    for (x, y) in [
        (off, -off),
        (s.width + off, -off),
        (s.width + off, s.height - off),
        (s.width, s.height),
        (0, s.height),
        (0, 0),
        (s.width, 0),
        (s.width, s.height),
    ] {
        border_segments.push(line_to(x, y));
    }
    border_segments.push(move_to(s.width, 0));
    border_segments.push(line_to(s.width + off, -off));
    let mut border = ThemableElement::new("path", theme);
    border.d = border_segments.join(" ");
    border.fill = "none".into();
    border.stroke = shape_theme(s).1;
    let border_style = s.css_style();
    border.style.clone_from(&border_style);
    let rendered_border = border.render();
    let mask_id = scoped_id(&format!("border-mask-{diagram_hash}-"), &s.id, "");
    let border_mask = [
        format!(
            r#"<defs><mask id="{mask_id}" maskUnits="userSpaceOnUse" x="{px}" y="{}" width="{}" height="{}">"#,
            py - off,
            s.width + off,
            s.height + off
        ),
        format!(r#"<rect x="{px}" y="{}" width="{}" height="{}" fill="white"></rect>"#, py - off, s.width + off, s.height + off),
        format!(r#"<path d="{}" style="{border_style};stroke:#000;fill:none;opacity:1;"/></mask></defs>"#, border_segments.concat()),
    ]
    .join("\n");
    let mut main = ThemableElement::new("rect", theme);
    main.x = px as f64;
    main.y = py as f64;
    main.width = s.width as f64;
    main.height = s.height as f64;
    main.set_mask_url(&mask_id);
    main.fill = shape_theme(s).0;
    main.fill_pattern = s.fill_pattern_str().to_owned();
    main.stroke = "none".into();
    main.style = s.css_style();
    let main_rendered = main.render();
    let side_points: Vec<String> = [
        (0, 0),
        (off, -off),
        (s.width + off, -off),
        (s.width + off, s.height - off),
        (s.width, s.height),
        (s.width, 0),
    ]
    .iter()
    .map(|(x, y)| format!("{},{}", x + px, y + py))
    .collect();
    let darker = color::darken(&s.fill).unwrap_or_else(|_| s.fill.clone());
    let mut side = ThemableElement::new("polygon", theme);
    side.fill = darker;
    side.points = side_points.join(" ");
    side.set_mask_url(&mask_id);
    side.style = s.css_style();
    border_mask + &main_rendered + &side.render() + &rendered_border
}

/// d2svg.render3DHexagon.
fn render_3d_hexagon(diagram_hash: &str, s: &TargetShape, theme: Option<&Theme>) -> String {
    let (px, py) = (s.pos.x, s.pos.y);
    let off = THREE_DEE_OFFSET;
    let move_to = |x: i64, y: i64| format!("M{},{}", x + px, y + py);
    let line_to = |x: i64, y: i64| format!("L{},{}", x + px, y + py);
    let scale = |n: i64, f: f64| (n as f64 * f) as i64;
    let half_y = 43.6 / 87.3;
    let y_off = off / 2;
    let (w, h) = (s.width, s.height);
    let mut border_segments = vec![move_to(scale(w, 0.25), 0)];
    for (x, y) in [
        (scale(w, 0.25) + off, -y_off),
        (scale(w, 0.75) + off, -y_off),
        (w + off, scale(h, half_y) - y_off),
        (scale(w, 0.75) + off, h - y_off),
        (scale(w, 0.75), h),
        (scale(w, 0.25), h),
        (0, scale(h, half_y)),
        (scale(w, 0.25), 0),
        (scale(w, 0.75), 0),
        (w, scale(h, half_y)),
        (scale(w, 0.75), h),
    ] {
        border_segments.push(line_to(x, y));
    }
    for (x, y) in [
        (scale(w, 0.75), 0),
        (w, scale(h, half_y)),
        (scale(w, 0.75), h),
    ] {
        border_segments.push(move_to(x, y));
        border_segments.push(line_to(x + off, y - y_off));
    }
    let mut border = ThemableElement::new("path", theme);
    border.d = border_segments.join(" ");
    border.fill = "none".into();
    border.stroke = shape_theme(s).1;
    let border_style = s.css_style();
    border.style.clone_from(&border_style);
    let rendered_border = border.render();
    let main_points: Vec<String> = [
        (scale(w, 0.25), 0),
        (scale(w, 0.75), 0),
        (w, scale(h, half_y)),
        (scale(w, 0.75), h),
        (scale(w, 0.25), h),
        (0, scale(h, half_y)),
    ]
    .iter()
    .map(|(x, y)| format!("{},{}", x + px, y + py))
    .collect();
    let mask_id = scoped_id(&format!("border-mask-{diagram_hash}-"), &s.id, "");
    let border_mask = [
        format!(r#"<defs><mask id="{mask_id}" maskUnits="userSpaceOnUse" x="{px}" y="{}" width="{}" height="{}">"#, py - off, w + off, h + off),
        format!(r#"<rect x="{px}" y="{}" width="{}" height="{}" fill="white"></rect>"#, py - off, w + off, h + off),
        format!(r#"<path d="{}" style="{border_style};stroke:#000;fill:none;opacity:1;"/></mask></defs>"#, border_segments.concat()),
    ]
    .join("\n");
    let mut main = ThemableElement::new("polygon", theme);
    main.x = px as f64;
    main.y = py as f64;
    main.points = main_points.join(" ");
    main.set_mask_url(&mask_id);
    main.fill_pattern = s.fill_pattern_str().to_owned();
    main.fill = shape_theme(s).0;
    main.stroke = "none".into();
    main.style = s.css_style();
    let main_rendered = main.render();
    let side_points: Vec<String> = [
        (scale(w, 0.25) + off, -y_off),
        (scale(w, 0.75) + off, -y_off),
        (w + off, scale(h, half_y) - y_off),
        (scale(w, 0.75) + off, h - y_off),
        (scale(w, 0.75), h),
        (w, scale(h, half_y)),
        (scale(w, 0.75), 0),
        (scale(w, 0.25), 0),
    ]
    .iter()
    .map(|(x, y)| format!("{},{}", x + px, y + py))
    .collect();
    let darker = color::darken(&s.fill).unwrap_or_else(|_| s.fill.clone());
    let mut side = ThemableElement::new("polygon", theme);
    side.fill = darker;
    side.points = side_points.join(" ");
    side.set_mask_url(&mask_id);
    side.style = s.css_style();
    border_mask + &main_rendered + &side.render() + &rendered_border
}

fn motion_translation(x: f64, y: f64) -> String {
    format!(
        r#" transform="translate({} {})""#,
        format_float(x),
        format_float(y)
    )
}

fn shape_offset(shape: &TargetShape) -> Option<&crate::target::HashPoint> {
    shape
        .motion_offset
        .as_ref()
        .filter(|p| p.x.0 != 0.0 || p.y.0 != 0.0)
}

fn moving_border_mask_id(hash: &str, shape_id: &str) -> String {
    format!("{hash}-moving-border-{}", svg_id(shape_id))
}

/// d2svg.drawShape.
pub(crate) fn draw_shape(
    w: &mut String,
    appendix: &mut String,
    diagram_hash: &str,
    resource_hash: &str,
    s: &TargetShape,
    sketch: bool,
    theme: Option<&Theme>,
    markdown: &mut super::markdown::MarkdownRenderer<'_>,
    defined: &mut BTreeSet<String>,
    share_themes: &[Theme],
    hide_stroke: bool,
    region: Option<&super::shared_stroke::RectRegion>,
    residual: Option<&super::shared_stroke::ResidualBorder>,
    contours: &[Option<super::shared_stroke::ResidualBorder>],
    captions: Option<&mut String>,
    image_size: Option<&super::shape_image::ImageSize<'_>>,
) -> Result<String, String> {
    let mut resolved = with_shape_gradient_angles(s);
    if s.sequence_role == "group"
        && !s.blend
        && s.fill == "N5"
        && s.label_fill.as_deref().is_some_and(|fill| !fill.is_empty())
    {
        let shape = resolved.to_mut();
        shape.fill = "N5N7".to_owned();
        if shape.label_fill.as_deref() == Some("N5") {
            shape.label_fill = Some("N5N7".to_owned());
        }
    }
    let s = resolved.as_ref();
    if let Some(clip) = &s.motion_clip {
        open_motion_viewport(w, clip);
    }
    let mut label_mask = String::new();
    let mut closing_tag = "</g>".to_owned();
    if !s.link.is_empty() {
        write!(
            w,
            r#"<a href="{}" xlink:href="{0}""#,
            super::markup::escape_attribute(&s.link)
        )
        .unwrap();
        if captions.is_some() {
            write!(
                w,
                r#" aria-label="{}""#,
                super::markup::escape_attribute(&s.label)
            )
            .unwrap();
        }
        w.push('>');
        closing_tag += "</a>";
    }
    if s.motion_clip.is_some() {
        closing_tag += "</svg>";
    }
    // This clipPath must be defined outside the shape's `g` element.
    if s.border_radius != 0 && matches!(s.shape_type.as_str(), "class" | "sql-table") {
        w.push_str(&super::classtable::clip_path_for_border_radius(
            resource_hash,
            s,
        ));
    }
    let mut icon_border_radius = s.icon_border_radius;
    let mut icon_clip_path_id = String::new();
    if s.icon_border_radius != 0 && s.shape_type == "image" {
        icon_border_radius = icon_border_radius.min(s.width.min(s.height) / 2);
        icon_clip_path_id = format!("{resource_hash}-{}-icon", svg_id(&s.id));
        w.push_str(&apply_icon_border_radius(
            &icon_clip_path_id,
            s,
            icon_border_radius,
        ));
    }
    let opacity_style = if s.opacity.0 != 1.0 {
        format!(" style='opacity:{}'", format_float(s.opacity.0))
    } else {
        String::new()
    };
    let mut classes = vec![base64_class(&s.id)];
    if s.animated {
        classes.push("animated-shape".into());
    }
    classes.extend(s.classes.iter().cloned());
    let mut translation = String::new();
    if let Some(offset) = shape_offset(s) {
        translation = motion_translation(offset.x.0, offset.y.0);
        if s.animated || !s.classes.is_empty() {
            // Compose the position outside the group's authored CSS transform.
            write!(w, "<g{translation}>").unwrap();
            closing_tag.insert_str(0, "</g>");
            translation.clear();
        }
    }
    let classes = super::markup::escape_attribute(classes.join(" "));
    write!(w, r#"<g class="{classes}"{translation}{opacity_style}>"#).unwrap();
    let tl = s.top_left();
    let (width, height) = (s.width as f64, s.height as f64);
    let (fill, stroke) = shape_theme(s);
    let style = s.css_style();
    let sh = s.geometry();
    let shadow_attr = if s.shadow
        && !matches!(
            s.shape_type.as_str(),
            "text" | "code" | "class" | "sql-table"
        ) {
        r#" filter="url(#shadow-filter)""#
    } else {
        ""
    };
    let blend = if s.blend { " blend" } else { "" };
    write!(w, r#"<g class="shape{blend}"{shadow_attr}>"#).unwrap();
    let multiple_tl = tl.add_vector(&Vector::new(&[
        MULTIPLE_OFFSET as f64,
        -(MULTIPLE_OFFSET as f64),
    ]));
    let border_label =
        !s.label.is_empty() && Position::from_string(s.label_position_str()).is_border();
    let mask_hash = if border_label && shape_offset(s).is_some() {
        Cow::Owned(moving_border_mask_id(resource_hash, &s.id))
    } else {
        Cow::Borrowed(resource_hash)
    };
    let fill_pattern = s.fill_pattern_str();
    match s.shape_type.as_str() {
        "class" | "sql-table" => {
            if sketch {
                w.push_str(&if s.shape_type == "class" {
                    super::sketch::class(s)?
                } else {
                    super::sketch::table(s)?
                });
            } else if s.shape_type == "class" {
                super::classtable::draw_class(
                    w,
                    resource_hash,
                    s,
                    theme,
                    defined,
                    share_themes,
                    residual,
                )?;
            } else {
                super::classtable::draw_table(
                    w,
                    resource_hash,
                    s,
                    theme,
                    defined,
                    share_themes,
                    residual,
                )?;
            }
            add_appendix_items(appendix, diagram_hash, s, sh.as_ref(), markdown)?;
            w.push_str("</g>");
            w.push_str(&closing_tag);
            return Ok(label_mask);
        }
        "image" => {
            let mut el = ThemableElement::new("image", theme);
            el.x = s.pos.x as f64;
            el.y = s.pos.y as f64;
            el.width = s.width as f64;
            el.height = s.height as f64;
            el.href = s.icon.as_ref().map(crate::target::url).unwrap_or_default();
            el.fill.clone_from(&fill);
            el.stroke.clone_from(&stroke);
            el.style.clone_from(&style);
            if s.image_fit.as_deref().is_some_and(|fit| !fit.is_empty())
                || s.image_position
                    .as_deref()
                    .is_some_and(|position| !position.is_empty())
            {
                super::shape_image::append_fitted_image(w, el, s, &icon_clip_path_id, image_size)?;
            } else {
                if icon_border_radius != 0 {
                    el.clip_path.clone_from(&icon_clip_path_id);
                }
                w.push_str(&el.render());
            }
        }
        "oval" => {
            if s.double_border {
                if s.multiple {
                    w.push_str(&render_double_oval(
                        multiple_tl,
                        width,
                        height,
                        &fill,
                        "",
                        &stroke,
                        &style,
                        theme,
                    ));
                }
                if sketch {
                    w.push_str(&super::sketch::double_oval(s, &mask_hash)?);
                } else {
                    w.push_str(&render_double_oval(
                        tl,
                        width,
                        height,
                        &fill,
                        fill_pattern,
                        &stroke,
                        &style,
                        theme,
                    ));
                }
            } else {
                if s.multiple {
                    w.push_str(&render_oval(
                        multiple_tl,
                        width,
                        height,
                        &fill,
                        "",
                        &stroke,
                        &style,
                        theme,
                    ));
                }
                if sketch {
                    w.push_str(&super::sketch::oval(s, &mask_hash)?);
                } else if let Some(residual) = residual {
                    let mut el = ThemableElement::new("ellipse", theme);
                    el.rx = width / 2.;
                    el.ry = height / 2.;
                    el.cx = tl.x + el.rx;
                    el.cy = tl.y + el.ry;
                    el.fill.clone_from(&fill);
                    el.stroke.clone_from(&stroke);
                    el.fill_pattern = fill_pattern.to_owned();
                    el.class_name = "shape".into();
                    el.style.clone_from(&style);
                    w.push_str(&super::shared_stroke::paint_bordered_shape(
                        &el,
                        residual,
                        s,
                        resource_hash,
                        theme,
                    ));
                } else {
                    w.push_str(&render_oval(
                        tl,
                        width,
                        height,
                        &fill,
                        fill_pattern,
                        &stroke,
                        &style,
                        theme,
                    ));
                }
            }
        }
        "rectangle" | "sequence_diagram" | "sequence-diagram" | "edge-group" | "actor-group"
        | "actor" | "hierarchy" | "" => {
            let border_radius = if s.border_radius != 0 {
                s.border_radius as f64
            } else {
                f64::MAX
            };
            if let Some(progress) = s.drawing_outline().filter(|_| !sketch) {
                let mut body = ThemableElement::new("rect", theme);
                body.x = tl.x;
                body.y = tl.y;
                body.width = width;
                body.height = height;
                body.fill = fill;
                body.stroke = "none".into();
                w.push_str(&body.render());

                let mut d = String::new();
                for (x, y) in drawn_outline(tl.x, tl.y, width, height, progress) {
                    let command = if d.is_empty() { "M" } else { " L" };
                    write!(d, "{command} {} {}", format_float(x), format_float(y)).unwrap();
                }
                if !d.is_empty() {
                    let mut contour = ThemableElement::new("path", theme);
                    contour.d = d;
                    contour.fill = "none".into();
                    contour.stroke.clone_from(&stroke);
                    contour.style.clone_from(&style);
                    w.push_str(&contour.render());
                }
            } else if s.three_dee {
                w.push_str(&render_3d_rect(resource_hash, s, theme));
            } else {
                let rect = |x: f64, y: f64, w2: f64, h2: f64, fill: &str, pattern: &str| {
                    let mut el = ThemableElement::new("rect", theme);
                    el.x = x;
                    el.y = y;
                    el.width = w2;
                    el.height = h2;
                    el.fill = fill.into();
                    el.fill_pattern = pattern.into();
                    el.stroke.clone_from(&stroke);
                    el.style.clone_from(&style);
                    el.rx = border_radius;
                    el
                };
                let (x, y) = (s.pos.x as f64, s.pos.y as f64);
                let ib = INNER_BORDER_OFFSET as f64;
                if !s.double_border {
                    if s.multiple {
                        w.push_str(&rect(x + 10., y - 10., width, height, &fill, "").render());
                    }
                    if sketch {
                        w.push_str(&super::sketch::rect(s, &mask_hash)?);
                    } else {
                        let mut el = rect(x, y, width, height, &fill, fill_pattern);
                        if let Some(residual) = residual {
                            w.push_str(&super::shared_stroke::paint_bordered_shape(
                                &el,
                                residual,
                                s,
                                resource_hash,
                                theme,
                            ));
                        } else {
                            if hide_stroke {
                                el.fill_pattern.clear();
                                el.add_attributes([super::markup::attr("stroke-opacity", "0")]);
                            }
                            if border_label {
                                el.set_mask_url(&mask_hash);
                            }
                            w.push_str(&el.render());
                        }
                    }
                } else {
                    if s.multiple {
                        w.push_str(
                            &rect(x + 10., y - 10., width, height, &fill, fill_pattern).render(),
                        );
                        w.push_str(
                            &rect(
                                x + 10. + ib,
                                y - 10. + ib,
                                width - 2. * ib,
                                height - 2. * ib,
                                &fill,
                                "",
                            )
                            .render(),
                        );
                    }
                    if sketch {
                        w.push_str(&super::sketch::double_rect(s, &mask_hash)?);
                    } else {
                        w.push_str(&rect(x, y, width, height, &fill, fill_pattern).render());
                        w.push_str(
                            &rect(
                                x + ib,
                                y + ib,
                                width - 2. * ib,
                                height - 2. * ib,
                                "transparent",
                                "",
                            )
                            .render(),
                        );
                    }
                }
            }
        }
        "hexagon" if s.three_dee => w.push_str(&render_3d_hexagon(resource_hash, s, theme)),
        "text" | "code" => {}
        _ => {
            if s.multiple {
                let multiple =
                    shape::new_shape(sh.get_type(), geo::Box::new(multiple_tl, width, height));
                let mut el = ThemableElement::new("path", theme);
                el.fill.clone_from(&fill);
                el.stroke.clone_from(&stroke);
                el.style.clone_from(&style);
                for d in multiple.get_svg_path_data() {
                    el.d = d;
                    w.push_str(&el.render());
                }
            }
            if sketch {
                w.push_str(&super::sketch::paths(
                    s,
                    &mask_hash,
                    &sh.get_svg_path_data(),
                )?);
            } else {
                let mut el = ThemableElement::new("path", theme);
                el.fill.clone_from(&fill);
                el.fill_pattern = fill_pattern.to_owned();
                el.stroke.clone_from(&stroke);
                el.style.clone_from(&style);
                // drawShape's hexagon branch never masks border labels.
                if border_label && s.shape_type != "hexagon" {
                    el.set_mask_url(&mask_hash);
                }
                let paths = sh.get_svg_path_data();
                for (index, d) in paths.iter().enumerate() {
                    el.d.clone_from(d);
                    let border = if index == 0 {
                        residual
                    } else {
                        contours.get(index).and_then(|item| item.as_ref())
                    };
                    if let Some(border) = border {
                        // Custom contours pass a nil rect, so this is the path
                        // fallback. Scope is unused unless cuts are present.
                        w.push_str(&super::shared_stroke::paint_bordered_shape(
                            &el, border, s, "", theme,
                        ));
                    } else {
                        w.push_str(&el.render());
                    }
                }
            }
        }
    }
    w.push_str("</g>");
    if let Some(icon) = s
        .icon
        .as_ref()
        .filter(|_| s.shape_type != "image" && s.opacity.0 != 0.0)
    {
        let bounds = shape_icon_bounds(sh.as_ref(), Position::from_string(&s.icon_position));
        let tl = bounds.top_left;
        let size = bounds.width as i64;
        let clip = if s.icon_border_radius != 0 {
            format!(r#" clip-path="inset(0 round {}px)""#, s.icon_border_radius)
        } else {
            String::new()
        };
        write!(
            w,
            r#"<image href="{}" x="{}" y="{}" width="{size}" height="{size}"{clip}/>"#,
            super::markup::escape_attribute(crate::target::url(icon)),
            format_float(tl.x),
            format_float(tl.y)
        )
        .unwrap();
    }
    if !s.label.is_empty() && s.opacity.0 != 0.0 {
        let overlay = captions.is_some();
        let w = if let Some(caption) = captions {
            if let Some(clip) = &s.motion_clip {
                open_motion_viewport(caption, clip);
            }
            if !s.link.is_empty() {
                write!(
                    caption,
                    r#"<a href="{}" xlink:href="{0}" tabindex="-1" aria-hidden="true">"#,
                    super::markup::escape_attribute(&s.link)
                )
                .unwrap();
            }
            write!(caption, r#"<g class="{classes}"{opacity_style}>"#).unwrap();
            caption
        } else {
            &mut *w
        };
        let mut position = Position::from_string(s.label_position_str());
        // The foreignObject-era Markdown renderer defaulted an unset position
        // to the middle of the shape; the native renderer keeps that.
        if s.language == "markdown" && position == Position::Unset {
            position = Position::InsideMiddleCenter;
        }
        let b = if position.is_outside() || position.is_border() {
            s.outer_label_box(sh.get_box())
        } else {
            sh.get_inner_box()
        };
        let label_tl = s.label_top_left(position, &b);
        if position.is_border() {
            let shape_pos = sketch.then_some(tl);
            label_mask = make_border_label_mask(
                position,
                label_tl,
                s.label_width,
                s.label_height,
                &b,
                s.rendered_stroke_width(),
                1.0,
                shape_pos,
            );
        }
        if let Some(label_fill) = s.label_fill.as_deref().filter(|fill| {
            !fill.is_empty() && (s.language.is_empty() || s.sequence_role == "group")
        }) {
            let pad = super::sequence::caption_padding(s);
            let mut rect = ThemableElement::new("rect", theme);
            rect.x = label_tl.x - pad;
            rect.y = label_tl.y - pad;
            rect.width = s.label_width as f64 + 2.0 * pad;
            rect.height = s.label_height as f64 + 2.0 * pad;
            rect.fill = label_fill.to_owned();
            w.push_str(&rect.render());
        }
        if s.language == "latex" {
            super::latex::shape_label(w, s, sh.as_ref(), theme)?;
        } else if s.language == "markdown" {
            w.push_str(&markdown.render_shape_label(s, label_tl, sketch, defined)?);
        } else if !s.language.is_empty() {
            let bounds = if s.sequence_role == "note" && position != Position::Unset {
                geo::Box::new(label_tl, s.label_width as f64, s.label_height as f64)
            } else {
                b
            };
            super::code::shape_code(w, s, &bounds, theme, defined, markdown)?;
        } else {
            let mut text = ThemableElement::new("text", theme);
            text.x = label_tl.x + s.label_width as f64 / 2.;
            text.y = label_tl.y + s.font_size as f64;
            text.fill = s.get_font_color();
            if s.label.contains('\n') {
                text.fill = super::color::paint_in_box(
                    w,
                    defined,
                    &text.fill,
                    label_tl.x,
                    label_tl.y,
                    s.label_width,
                    s.label_height,
                );
            }
            text.class_name = font_class(&s.font_family, s.bold, s.italic, s.underline);
            text.style = format!("text-anchor:middle;font-size:{}px", s.font_size);
            underline::write_label(
                w,
                &mut text,
                &s.label,
                s.label_height as f64,
                s.underline_progress.map(|value| value.0),
            );
            if let Some(strike) = &s.markdown_strike {
                underline::write_strike(
                    w,
                    &text,
                    strike,
                    s.label_width as f64,
                    s.font_size as f64,
                    theme,
                    false,
                );
            }
        }
        if overlay {
            w.push_str(&closing_tag);
        }
    }
    if !s.tooltip.is_empty() && s.tooltip_position_str().is_empty() {
        write!(w, "<title>{}</title>", escape_text(&s.tooltip)).unwrap();
    }
    add_appendix_items(appendix, diagram_hash, s, sh.as_ref(), markdown)?;
    w.push_str(&closing_tag);
    if let Some(region) = region {
        w.push_str(&super::shared_stroke::render_region(
            region,
            &stroke,
            &style,
            s.classes.iter().map(String::as_str),
            theme,
        ));
    }
    Ok(label_mask)
}

const APPENDIX_ICON_RADIUS: i64 = 16;
const TOOLTIP_ICON: &str = include_str!("assets/tooltip.svg");
const LINK_ICON: &str = include_str!("assets/link.svg");

/// d2svg.applyIconBorderRadius.
fn apply_icon_border_radius(id: &str, s: &TargetShape, radius: i64) -> String {
    let f = format_float;
    let r = radius as f64;
    let (x, y, w, h) = (
        s.pos.x as f64,
        s.pos.y as f64,
        s.width as f64,
        s.height as f64,
    );
    let (top_x, top_y) = (x + w, y);
    let mut out = format!(r#"<clipPath id="{id}">"#);
    write!(
        out,
        r#"<path d="M {} {} L {} {} S {} {} {} {} "#,
        f(x),
        f(y + r),
        f(x),
        f(y + r),
        f(x),
        f(y),
        f(x + r),
        f(y)
    )
    .unwrap();
    write!(
        out,
        "L {} {} L {} {} ",
        f(x + w - r),
        f(y),
        f(top_x - r),
        f(top_y)
    )
    .unwrap();
    write!(
        out,
        "S {} {} {} {} ",
        f(top_x),
        f(top_y),
        f(top_x),
        f(top_y + r)
    )
    .unwrap();
    write!(out, "L {} {} ", f(top_x), f(top_y + h - r)).unwrap();
    write!(
        out,
        "S {}  {} {} {} ",
        f(top_x),
        f(top_y + h),
        f(top_x - r),
        f(top_y + h)
    )
    .unwrap();
    write!(out, "L {} {} ", f(x + r), f(y + h)).unwrap();
    write!(out, "S {} {} {} {}", f(x), f(y + h), f(x), f(y + h - r)).unwrap();
    write!(out, "L {} {}", f(x), f(y + r)).unwrap();
    write!(out, r#"Z {} {}" "#, f(x), f(y)).unwrap();
    out + r#"fill="none" /> </clipPath>"#
}

/// d2svg.addAppendixItems.
fn add_appendix_items(
    w: &mut String,
    diagram_hash: &str,
    s: &TargetShape,
    sh: &dyn shape::Shape,
    markdown: &mut super::markdown::MarkdownRenderer<'_>,
) -> Result<(), String> {
    if s.tooltip.is_empty() && s.link.is_empty() {
        return Ok(());
    }
    if let Some(clip) = &s.motion_clip {
        open_motion_viewport(w, clip);
    }
    let translation = shape_offset(s);
    if let Some(offset) = translation {
        write!(w, "<g{}>", motion_translation(offset.x.0, offset.y.0)).unwrap();
    }
    if s.opacity.0 != 1.0 {
        write!(w, r#"<g opacity="{}">"#, format_float(s.opacity.0)).unwrap();
    }
    let both = !s.tooltip.is_empty() && !s.link.is_empty();
    let mut corner = Point::new((s.pos.x + s.width) as f64, s.pos.y as f64);
    let mut center = Point::new(
        s.pos.x as f64 + s.width as f64 / 2.,
        s.pos.y as f64 + s.height as f64 / 2.,
    );
    let offset = Vector::new(&[-2.0 * APPENDIX_ICON_RADIUS as f64, 0.0]);
    let mut left_on_shape = false;
    match sh.get_type() {
        shape::STEP_TYPE | shape::HEXAGON_TYPE | shape::QUEUE_TYPE | shape::PAGE_TYPE => {
            center.y = s.pos.y as f64
        }
        shape::PACKAGE_TYPE => center.x = (s.pos.x + s.width) as f64,
        shape::CIRCLE_TYPE
        | shape::OVAL_TYPE
        | shape::DIAMOND_TYPE
        | shape::PERSON_TYPE
        | shape::CLOUD_TYPE
        | shape::CYLINDER_TYPE
            if both =>
        {
            left_on_shape = true;
            corner = corner.add_vector(&offset);
        }
        _ => {}
    }
    let v1 = center.vector_to(&corner);
    let mut p1 = shape::trace_to_shape_border(sh, corner, corner.add_vector(&v1));
    let mut p2 = None;
    if both {
        if left_on_shape {
            p2 = Some(p1);
            p1 = p1.add_vector(&offset.reverse());
        } else {
            p2 = Some(p1.add_vector(&offset));
        }
    }
    if !s.tooltip.is_empty() && !s.tooltip_position_str().is_empty() {
        w.push_str(&super::tooltip::render_positioned(s, markdown)?);
    } else if !s.tooltip.is_empty() {
        let (x, y) = (p1.x.ceil() as i64, p1.y.ceil() as i64);
        let icon = TOOLTIP_ICON
            .replace("%[1]s", diagram_hash)
            .replace("%[2]s", &svg_id(&s.id));
        write!(
            w,
            r#"<g transform="translate({} {})" class="appendix-icon"><title>{}</title>{icon}</g>"#,
            x - APPENDIX_ICON_RADIUS,
            y - APPENDIX_ICON_RADIUS,
            escape_text(&s.tooltip)
        )
        .unwrap();
    }
    if !s.link.is_empty() {
        let p = p2.unwrap_or(p1);
        let (x, y) = (p.x.ceil() as i64, p.y.ceil() as i64);
        let icon = LINK_ICON
            .replace("%[1]s", diagram_hash)
            .replace("%[2]s", &svg_id(&s.id));
        write!(
            w,
            r#"<g transform="translate({} {})" class="appendix-icon">{icon}</g>"#,
            x - APPENDIX_ICON_RADIUS,
            y - APPENDIX_ICON_RADIUS
        )
        .unwrap();
    }
    if s.opacity.0 != 1.0 {
        w.push_str("</g>");
    }
    if translation.is_some() {
        w.push_str("</g>");
    }
    if s.motion_clip.is_some() {
        w.push_str("</svg>");
    }
    Ok(())
}
