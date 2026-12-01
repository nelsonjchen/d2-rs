// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2svg/class.go and table.go, plus the
// d2target class/sql_table helpers (VisibilityToken, ConstraintAbbr).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use super::element::{ThemableElement, Theme};
use super::geo::{self, Point};
use super::label::{self, Position};
use super::svgtext::{escape_text, format_float, svg_id};
use super::target_methods::get_icon_size;
use crate::target::{TargetShape, TargetSqlColumn};

const PREFIX_PADDING: f64 = 10.0;
const PREFIX_WIDTH: f64 = 20.0;
const NAME_PADDING: f64 = 10.0;
const TYPE_PADDING: f64 = 20.0;
const HEADER_PADDING: f64 = 10.0;

/// d2themes.ClampBorderRadius.
fn clamp_border_radius(radius: i64, b: &geo::Box) -> f64 {
    (radius as f64).min(b.width.min(b.height) / 2.0)
}

/// d2svg.shareableSVGClasses.
/// class.go / table.go header: Shape.IsSequenceHeader (actor or repeat) takes
/// textClass of the shape's text style; class headers force the mono family.
fn sequence_header_class(s: &TargetShape, force_mono: bool) -> Option<String> {
    if s.sequence_role != "actor" && s.sequence_role != "repeat" {
        return None;
    }
    let family = if force_mono {
        "mono"
    } else {
        s.font_family.as_str()
    };
    Some(super::render::font_class(
        family,
        s.bold,
        s.italic,
        s.underline,
    ))
}

fn shareable_svg_classes(s: &TargetShape) -> bool {
    for value in s.classes.iter() {
        for class in value.split_whitespace() {
            if matches!(
                class,
                "shape"
                    | "connection"
                    | "animated-shape"
                    | "animated-connection"
                    | "appendix-icon"
                    | "d2-moving-icons"
                    | "d2-still-icon"
            ) || is_share_theme_class(class)
                || class.starts_with("sketch-overlay-")
            {
                return false;
            }
        }
    }
    true
}

/// d2svg.isThemeClass.
fn is_share_theme_class(class: &str) -> bool {
    class.ends_with("-overlay")
        || matches!(class, "blend" | "md" | "light-code" | "dark-code")
        || [
            "fill-",
            "stroke-",
            "background-color-",
            "color-",
            "sketch-overlay-",
        ]
        .iter()
        .find_map(|prefix| class.strip_prefix(prefix))
        .is_some_and(super::color::is_theme_color)
}

/// color.IsOpaqueLiteral.
fn is_opaque_literal(raw: &str) -> bool {
    d2_rs_math::svg_color::parse(raw).is_some_and(|parsed| parsed[3] == 1.0)
}

/// d2themes.OpaqueStrokeIn.
fn opaque_stroke_in(stroke: &str, themes: &[Theme]) -> bool {
    if !super::color::is_theme_color(stroke) {
        return is_opaque_literal(stroke);
    }
    !themes.is_empty()
        && themes
            .iter()
            .all(|theme| is_opaque_literal(super::element::resolve_theme_color(theme, stroke)))
}

/// d2themes.BorderCoversDivider. The Rust shape has no MotionOffset, so that
/// nil check is always true.
fn border_covers_divider(s: &TargetShape, y: f64, width: f64, themes: &[Theme]) -> bool {
    let pattern = s.fill_pattern_str();
    if themes.is_empty()
        || y != s.pos.y as f64 + s.height as f64
        || width != s.rendered_stroke_width()
        || s.stroke_dash.0 != 0.0
        || s.opacity.0 != 1.0
        || s.row_reveal.is_some()
        || s.animated
        || s.motion_clip.is_some()
        || s.motion_scale.0 != 0.0
        || (!pattern.is_empty() && pattern != "none")
    {
        return false;
    }
    if s.border_radius as f64 > (s.width.min(s.height) as f64) / 2.0 {
        return false;
    }
    if s.shape_type == "class"
        && (s.fields.as_deref().unwrap_or(&[]).is_empty()
            || !s.methods.as_deref().unwrap_or(&[]).is_empty())
    {
        return false;
    }
    opaque_stroke_in(&s.fill, themes)
}

/// fmt `%v` of a float64 (strconv 'g' shortest), for the sizes d2svg prints.
fn go_v(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e21 {
        format!("{}", value as i64)
    } else {
        format!("{value}")
    }
}

/// ClassField/ClassMethod.VisibilityToken.
pub(crate) fn visibility_token(visibility: &str) -> &'static str {
    match visibility {
        "protected" => "#",
        "private" => "-",
        _ => "+",
    }
}

/// SQLColumn.ConstraintAbbr. Underscore spellings fold to the hyphenated names
/// before the abbreviation, matching CanonicalSQLConstraint.
pub(crate) fn constraint_abbr(column: &TargetSqlColumn) -> String {
    column
        .constraint
        .iter()
        .flatten()
        .map(|c| match c.as_str() {
            "primary_key" | "primary-key" => "PK",
            "foreign_key" | "foreign-key" => "FK",
            "unique" => "UNQ",
            other => other,
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// table.go clipPathForBorderRadius.
pub(crate) fn clip_path_for_border_radius(diagram_hash: &str, s: &TargetShape) -> String {
    let f = format_float;
    let b = geo::Box::new(s.top_left(), s.width as f64, s.height as f64);
    let r = clamp_border_radius(s.border_radius, &b);
    let (top_x, top_y) = (b.top_left.x + b.width, b.top_left.y);
    let (x, y) = (b.top_left.x, b.top_left.y);
    let mut out = format!(r#"<clipPath id="{diagram_hash}-{}">"#, svg_id(&s.id));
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
        f(x + b.width - r),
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
    write!(out, "L {} {} ", f(top_x), f(top_y + b.height - r)).unwrap();
    if s.columns.as_ref().is_some_and(|c| !c.is_empty()) {
        write!(
            out,
            "L {} {} L {} {}",
            f(top_x),
            f(top_y + b.height),
            f(x),
            f(y + b.height)
        )
        .unwrap();
    } else {
        write!(
            out,
            "S {}  {} {} {} ",
            f(top_x),
            f(top_y + b.height),
            f(top_x - r),
            f(top_y + b.height)
        )
        .unwrap();
        write!(out, "L {} {} ", f(x + r), f(y + b.height)).unwrap();
        write!(
            out,
            "S {} {} {} {}",
            f(x),
            f(y + b.height),
            f(x),
            f(y + b.height - r)
        )
        .unwrap();
        write!(out, "L {} {}", f(x), f(y + r)).unwrap();
    }
    out.push_str(r#"Z" fill="none"/></clipPath>"#);
    out
}

fn header_rect(diagram_hash: &str, s: &TargetShape, b: &geo::Box, theme: Option<&Theme>) -> String {
    let mut rect = ThemableElement::new("rect", theme);
    rect.x = b.top_left.x;
    rect.y = b.top_left.y;
    rect.width = b.width;
    rect.height = b.height;
    rect.fill.clone_from(&s.fill);
    rect.fill_pattern = s.fill_pattern_str().to_owned();
    rect.class_name = "class_header".into();
    if s.border_radius != 0 {
        // borderRadiusClipPathID: the reference uses the clipPath's encoded id.
        rect.clip_path = format!("{diagram_hash}-{}", svg_id(&s.id));
    }
    rect.render()
}

fn icon(w: &mut String, s: &TargetShape, b: &geo::Box) -> Result<(), String> {
    if let Some(url) = &s.icon {
        let position = Position::from_string(&s.icon_position);
        let size = get_icon_size(b, position);
        let tl = position.get_point_on_box(b, label::PADDING, size as f64, size as f64);
        write!(
            w,
            r#"<image href="{}" x="{}" y="{}" width="{size}" height="{size}"/>"#,
            super::markup::escape_attribute(crate::target::url(url)),
            format_float(tl.x),
            format_float(tl.y)
        )
        .unwrap();
    }
    Ok(())
}

/// html.EscapeString.
pub(crate) fn html_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            c => out.push(c),
        }
    }
    out
}

/// class.go drawClass.
pub(crate) fn draw_class(
    w: &mut String,
    diagram_hash: &str,
    s: &TargetShape,
    theme: Option<&Theme>,
    defined: &mut BTreeSet<String>,
    share_themes: &[Theme],
    residual: Option<&super::shared_stroke::ResidualBorder>,
) -> Result<(), String> {
    let (fill, stroke) = (s.stroke.clone(), s.fill.clone());
    let mut el = ThemableElement::new("rect", theme);
    el.x = s.pos.x as f64;
    el.y = s.pos.y as f64;
    el.width = s.width as f64;
    el.height = s.height as f64;
    el.fill = fill;
    el.stroke = stroke;
    el.fill_pattern = s.fill_pattern_str().to_owned();
    el.style = s.css_style();
    if s.border_radius != 0 {
        el.rx = s.border_radius as f64;
        el.ry = s.border_radius as f64;
    }
    if let Some(residual) = residual {
        w.push_str(&super::shared_stroke::paint_bordered_shape(
            &el,
            residual,
            s,
            diagram_hash,
            theme,
        ));
    } else {
        w.push_str(&el.render());
    }
    let b = geo::Box::new(s.top_left(), s.width as f64, s.height as f64);
    let fields = s.fields.as_deref().unwrap_or(&[]);
    let methods = s.methods.as_deref().unwrap_or(&[]);
    let row_height = b.height / (2 + fields.len() + methods.len()) as f64;
    let header = geo::Box::new(
        b.top_left,
        b.width,
        (2.0 * row_height).max(s.label_height as f64 + 2.0 * label::PADDING),
    );
    w.push_str(&header_rect(diagram_hash, s, &header, theme));
    let font_size = s.font_size as f64;
    if !s.label.is_empty() {
        let (text_width, text_height) = (s.label_width as f64, s.label_height as f64);
        let tl =
            Position::InsideMiddleCenter.get_point_on_box(&header, 0.0, text_width, text_height);
        let mut text = ThemableElement::new("text", theme);
        text.x = tl.x + text_width / 2.;
        text.y = tl.y + font_size;
        text.fill = s.get_font_color();
        text.class_name = sequence_header_class(s, true).unwrap_or_else(|| "text-mono".into());
        text.style = format!("text-anchor:middle;font-size:{}px;", go_v(4. + font_size));
        text.content = super::render::render_text(&s.label, text.x, text_height);
        w.push_str(&text.render());
    }
    let mut row = geo::Box::new(b.top_left, b.width, row_height);
    row.top_left.y += header.height;
    for field in fields {
        w.push_str(&class_row(
            s,
            &row,
            visibility_token(&field.visibility),
            &field.name,
            &field.type_text,
            font_size,
            field.underline,
            theme,
        ));
        row.top_left.y += row_height;
    }
    if !shareable_svg_classes(s) || !border_covers_divider(s, row.top_left.y, 1.0, share_themes) {
        let mut line = ThemableElement::new("line", theme);
        let inset = if methods.is_empty() {
            clamp_border_radius(s.border_radius, &b)
        } else {
            0.0
        };
        (line.x1, line.y1) = (row.top_left.x + inset, row.top_left.y);
        (line.x2, line.y2) = (row.top_left.x + row.width - inset, row.top_left.y);
        line.stroke = super::color::paint_in_box(
            w,
            defined,
            &s.fill,
            b.top_left.x,
            b.top_left.y,
            s.width,
            s.height,
        );
        line.style = "stroke-width:1".into();
        w.push_str(&line.render());
    }
    for method in methods {
        w.push_str(&class_row(
            s,
            &row,
            visibility_token(&method.visibility),
            &method.name,
            &method.return_type,
            font_size,
            method.underline,
            theme,
        ));
        row.top_left.y += row_height;
    }
    icon(w, s, &b)
}

/// class.go classRow.
#[allow(clippy::too_many_arguments)]
fn class_row(
    s: &TargetShape,
    b: &geo::Box,
    prefix: &str,
    name: &str,
    type_text: &str,
    font_size: f64,
    underline: bool,
    theme: Option<&Theme>,
) -> String {
    let prefix_tl =
        Position::InsideMiddleLeft.get_point_on_box(b, PREFIX_PADDING, b.width, font_size);
    let type_tr = Position::InsideMiddleRight.get_point_on_box(b, TYPE_PADDING, 0.0, font_size);
    let mut text = ThemableElement::new("text", theme);
    text.x = prefix_tl.x;
    text.y = prefix_tl.y + font_size * 3. / 4.;
    text.fill.clone_from(&s.primary_accent_color);
    text.class_name = "text-mono".into();
    text.style = format!("text-anchor:start;font-size:{}px", go_v(font_size));
    text.content = prefix.to_owned();
    let mut out = text.render();
    text.x = prefix_tl.x + PREFIX_WIDTH;
    text.fill.clone_from(&s.fill);
    text.class_name = "text-mono".into();
    if underline {
        text.class_name += " text-underline";
    }
    text.content = escape_text(name);
    out += &text.render();
    text.x = type_tr.x;
    text.y = type_tr.y + font_size * 3. / 4.;
    text.fill.clone_from(&s.secondary_accent_color);
    text.class_name = "text-mono".into();
    text.style = format!("text-anchor:end;font-size:{}px", go_v(font_size));
    text.content = escape_text(type_text);
    out += &text.render();
    out
}

/// table.go drawTable.
pub(crate) fn draw_table(
    w: &mut String,
    diagram_hash: &str,
    s: &TargetShape,
    theme: Option<&Theme>,
    defined: &mut BTreeSet<String>,
    share_themes: &[Theme],
    residual: Option<&super::shared_stroke::ResidualBorder>,
) -> Result<(), String> {
    let mut rect = ThemableElement::new("rect", theme);
    rect.x = s.pos.x as f64;
    rect.y = s.pos.y as f64;
    rect.width = s.width as f64;
    rect.height = s.height as f64;
    rect.fill.clone_from(&s.stroke);
    rect.stroke.clone_from(&s.fill);
    rect.fill_pattern = s.fill_pattern_str().to_owned();
    rect.class_name = "shape".into();
    rect.style = s.css_style();
    if s.border_radius != 0 {
        rect.rx = s.border_radius as f64;
        rect.ry = s.border_radius as f64;
    }
    if let Some(residual) = residual {
        w.push_str(&super::shared_stroke::paint_bordered_shape(
            &rect,
            residual,
            s,
            diagram_hash,
            theme,
        ));
    } else {
        w.push_str(&rect.render());
    }
    let b = geo::Box::new(s.top_left(), s.width as f64, s.height as f64);
    let radius = clamp_border_radius(s.border_radius, &b);
    let columns = s.columns.as_deref().unwrap_or(&[]);
    let row_height = s.sql_row_height();
    let revealing = s.row_reveal.is_some();
    let bottom = b.top_left.y + b.height;
    let header = geo::Box::new(b.top_left, b.width, row_height);
    w.push_str(&header_rect(diagram_hash, s, &header, theme));
    let font_size = s.font_size as f64;
    if !s.label.is_empty() {
        let text_height = s.label_height as f64;
        let tl = Position::InsideMiddleLeft.get_point_on_box(
            &header,
            HEADER_PADDING,
            s.width as f64,
            text_height,
        );
        let mut text = ThemableElement::new("text", theme);
        text.x = tl.x;
        text.y = tl.y + text_height * 3. / 4.;
        text.fill = s.get_font_color();
        text.class_name = sequence_header_class(s, false).unwrap_or_else(|| "text".into());
        text.style = format!("text-anchor:start;font-size:{}px", go_v(4. + font_size));
        text.content = escape_text(&s.label);
        w.push_str(&text.render());
    }
    let longest_name = columns
        .iter()
        .map(|c| c.name.label_width)
        .max()
        .unwrap_or(0)
        .max(0) as f64;
    let mut row = geo::Box::new(Point::new(b.top_left.x, b.top_left.y), b.width, row_height);
    row.top_left.y += header.height;
    let key_layout = s.primary_key_layout();
    for (index, column) in columns.iter().enumerate() {
        if revealing && bottom <= row.top_left.y {
            break;
        }
        let visible = if revealing {
            (bottom - row.top_left.y).min(row_height)
        } else {
            row_height
        };
        if visible < row_height {
            let x = format_float(row.top_left.x);
            let y = format_float(row.top_left.y);
            let width = format_float(row.width);
            let height = format_float(visible);
            let source_y = format_float(row.top_left.y + (row_height - visible));
            write!(
                w,
                r#"<svg x="{x}" y="{y}" width="{width}" height="{height}" viewBox="{x} {source_y} {width} {height}" overflow="hidden">"#,
            )
            .unwrap();
        }
        let (constraint, span) = key_layout.constraint(index as i64, &constraint_abbr(column));
        let constraint_offset = row_height * (span - 1).max(0) as f64 / 2.0;
        w.push_str(&table_row(
            s,
            &row,
            &column.name.label,
            &column.type_text.label,
            &constraint,
            constraint_offset,
            font_size,
            longest_name,
            theme,
        ));
        if visible < row_height {
            w.push_str("</svg>");
        }
        row.top_left.y += row_height;
        let moving_edge = revealing && row.top_left.y >= bottom;
        let inset = if moving_edge {
            row.top_left.y = bottom;
            radius
        } else if revealing {
            (radius - (bottom - row.top_left.y)).max(0.0)
        } else if index + 1 == columns.len() {
            radius
        } else {
            0.0
        };
        // table.go drawTable: SQLRowDivider, BorderCoversDivider, DividerInset, paintInBox.
        let last = moving_edge || index + 1 == columns.len();
        if last
            && shareable_svg_classes(s)
            && border_covers_divider(s, row.top_left.y, 2.0, share_themes)
        {
            break;
        }
        let right_inset = if last {
            inset
        } else {
            inset.max(key_layout.divider_inset(index as i64, s.font_size))
        };
        let mut line = ThemableElement::new("line", theme);
        (line.x1, line.y1) = (row.top_left.x + inset, row.top_left.y);
        (line.x2, line.y2) = (
            (row.top_left.x + row.width - right_inset).max(line.x1),
            row.top_left.y,
        );
        line.stroke = super::color::paint_in_box(
            w,
            defined,
            &s.fill,
            b.top_left.x,
            b.top_left.y,
            s.width,
            s.height,
        );
        line.style = "stroke-width:2".into();
        w.push_str(&line.render());
        if moving_edge {
            break;
        }
    }
    icon(w, s, &b)
}

/// table.go tableRow.
#[allow(clippy::too_many_arguments)]
fn table_row(
    s: &TargetShape,
    b: &geo::Box,
    name: &str,
    type_text: &str,
    constraint: &str,
    constraint_offset: f64,
    font_size: f64,
    longest_name: f64,
    theme: Option<&Theme>,
) -> String {
    let name_tl = Position::InsideMiddleLeft.get_point_on_box(b, NAME_PADDING, 0.0, font_size);
    let mut text = ThemableElement::new("text", theme);
    text.x = name_tl.x;
    text.y = name_tl.y + font_size * 3. / 4.;
    text.fill.clone_from(&s.primary_accent_color);
    text.class_name = "text".into();
    text.style = format!("text-anchor:start;font-size:{}px", go_v(font_size));
    text.content = escape_text(name);
    let mut out = text.render();
    text.x += longest_name + TYPE_PADDING;
    text.fill.clone_from(&s.neutral_accent_color);
    text.content = escape_text(type_text);
    out += &text.render();
    if !(constraint.is_empty() && super::stylesheet::uses_default_stylesheet()) {
        text.x = b.top_left.x + (b.width - NAME_PADDING);
        text.y += constraint_offset;
        text.fill.clone_from(&s.secondary_accent_color);
        text.style = format!("text-anchor:end;font-size:{}px", go_v(font_size));
        text.set_text(constraint);
        out += &text.render();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_primary_key_matches_v0_10_1_table() {
        // d2svg/table.go drawTable: a shared key is one centered "PK" and the
        // divider inside that cell stops before the badge. 200x90, font 16,
        // two columns: row height 30, DividerInset(0, 16) = 52, so x2 is 148.
        let shape: TargetShape = serde_json::from_value(serde_json::json!({
            "type": "sql_table",
            "width": 200,
            "height": 90,
            "fontSize": 16,
            "fill": "#fff",
            "stroke": "#000",
            "primaryKey": [0, 1],
            "columns": [
                {"name": {"label": "id"}, "type": {"label": "int"}},
                {"name": {"label": "name"}, "type": {"label": "text"}}
            ]
        }))
        .unwrap();
        let mut svg = String::new();
        draw_table(&mut svg, "h", &shape, None, &mut BTreeSet::new(), &[], None).unwrap();
        assert!(svg.contains(">PK<"), "{svg}");
        assert!(!svg.contains("PK\u{00B7}"), "{svg}");
        assert!(svg.contains("x2=\"148\""), "{svg}");
    }
}
