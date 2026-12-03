// SPDX-License-Identifier: MPL-2.0
// Port of d2target/annotation.go, d2target/annotation_marks.go and
// d2renderers/d2svg/annotation.go at the v0.10.1 pin. Marks are resolved in
// diagram coordinates, then painted above every object.

use std::collections::BTreeSet;

use super::connection::{ConnectionPath, PathCommand};
use super::element::{ThemableElement, Theme};
use super::geo::{self, Point, gomath};
use super::label::Position;
use super::markdown::MarkdownRenderer;
use super::svgtext::format_float;
use super::target_methods::{MULTIPLE_OFFSET, THREE_DEE_OFFSET};
use crate::target::playback::{PlaybackAnnotationText, PlaybackAnnotations, PlaybackMark};
use crate::target::{TargetAnnotation, TargetConnection, TargetDiagram, TargetShape};

const CIRCLE: &str = "circle";
const BOX: &str = "box";
const UNDERLINE: &str = "underline";
const BRACE: &str = "brace";
const CROSS: &str = "cross";
const TRACE: &str = "trace";
const HIGHLIGHT: &str = "highlight";
const ARROW: &str = "arrow";
const LASSO: &str = "lasso";

const DEFAULT_STROKE: &str = "#E8590C";
const HIGHLIGHT_STROKE: &str = "#FFD43B";
const STROKE_WIDTH: f64 = 3.0;
const TRACE_EXTRA_WIDTH: f64 = 8.0;
const TRACE_OPACITY: f64 = 0.38;
const HIGHLIGHT_OPACITY: f64 = 0.45;
const ARROW_REACH: f64 = 36.0;
const LABEL_GAP: f64 = 8.0;
const CAPTION_GAP: f64 = 28.0;
const NOTE_FONT_SIZE: i64 = 16;
const CAPTION_FONT_SIZE: i64 = 24;
const NO_ARROW: &str = "none";

struct Mark {
    id: String,
    strokes: Vec<Vec<Point>>,
    paint: String,
    width: f64,
    opacity: f64,
    flat: bool,
    label: String,
    note_paint: String,
    label_box: Option<geo::Box>,
    label_opacity: f64,
}

struct Pending<'a> {
    annotation: &'a TargetAnnotation,
    anchor: geo::Box,
    target: Option<geo::Box>,
    sides: Vec<&'static str>,
    aim: Option<geo::Box>,
    seed: f64,
    edge: Option<&'a TargetConnection>,
    leaving: bool,
}

fn clamp_unit(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

/// `dist` in annotation.go. `math.Hypot` differs by architecture, so lengths
/// that feed comparisons use `sqrt(dx*dx + dy*dy)`.
fn dist(dx: f64, dy: f64) -> f64 {
    (dx * dx + dy * dy).sqrt()
}

fn drawn_range(a: &TargetAnnotation) -> (f64, f64) {
    a.drawn
        .as_ref()
        .map(|range| (range[0].0, range[1].0))
        .unwrap_or((0.0, 1.0))
}

fn note_opacity(a: &TargetAnnotation) -> f64 {
    let (from, to) = drawn_range(a);
    clamp_unit((to - 0.5) / 0.4) * (1.0 - clamp_unit(from * 3.0))
}

fn caption_opacity(a: &TargetAnnotation) -> f64 {
    let (from, to) = drawn_range(a);
    clamp_unit(to) * (1.0 - clamp_unit(from))
}

fn stroke_paint(a: &TargetAnnotation) -> String {
    if !a.stroke.is_empty() {
        return a.stroke.clone();
    }
    if a.shape == HIGHLIGHT {
        return HIGHLIGHT_STROKE.to_owned();
    }
    DEFAULT_STROKE.to_owned()
}

fn note_paint(a: &TargetAnnotation) -> String {
    if !a.font_color.is_empty() {
        return a.font_color.clone();
    }
    if a.shape == HIGHLIGHT {
        return DEFAULT_STROKE.to_owned();
    }
    stroke_paint(a)
}

fn caption_paint(a: &TargetAnnotation) -> String {
    if !a.font_color.is_empty() {
        return a.font_color.clone();
    }
    if !a.stroke.is_empty() {
        return a.stroke.clone();
    }
    "N1".to_owned()
}

fn tenths(v: f64) -> i64 {
    (v * 10.0 + 0.5 + 1e-7).floor() as i64
}

fn snap_tenth(v: f64) -> f64 {
    tenths(v) as f64 / 10.0
}

fn go_mod(x: f64, y: f64) -> f64 {
    x - (x / y).trunc() * y
}

fn painted_box(s: &TargetShape) -> geo::Box {
    let offset = s.motion_offset.as_ref();
    let mut rect = geo::Box::new(
        Point::new(
            s.pos.x as f64 + offset.map_or(0.0, |p| p.x.0),
            s.pos.y as f64 + offset.map_or(0.0, |p| p.y.0),
        ),
        s.width as f64,
        s.height as f64,
    );
    let (dx, dy) = painted_effect_offset(s);
    if dx == 0 && dy == 0 {
        return rect;
    }
    rect.top_left.y -= dy as f64;
    rect.width += dx as f64;
    rect.height += dy as f64;
    rect
}

fn painted_effect_offset(s: &TargetShape) -> (i64, i64) {
    if s.three_dee {
        match s.shape_type.as_str() {
            "" | "rectangle" | "square" | "sequence_diagram" | "sequence-diagram"
            | "edge-group" | "actor-group" | "actor" | "hierarchy" => {
                return (THREE_DEE_OFFSET, THREE_DEE_OFFSET);
            }
            "hexagon" => return (THREE_DEE_OFFSET, THREE_DEE_OFFSET / 2),
            _ => {}
        }
    }
    if s.multiple {
        match s.shape_type.as_str() {
            "class" | "sql-table" | "sql_table" | "image" | "text" | "code" => (0, 0),
            _ => (MULTIPLE_OFFSET, MULTIPLE_OFFSET),
        }
    } else {
        (0, 0)
    }
}

fn shape_label_box(s: &TargetShape) -> Option<geo::Box> {
    if s.label.is_empty()
        || s.label_width <= 0
        || matches!(
            s.shape_type.as_str(),
            "class" | "sql-table" | "sql_table" | "code"
        )
    {
        return None;
    }
    let mut position = Position::from_string(s.label_position_str());
    if position == Position::Unset && (s.language == "markdown" || s.language == "latex") {
        position = Position::InsideMiddleCenter;
    }
    let geometry = s.geometry();
    let label_box = if position.is_outside() || position.is_border() {
        s.outer_label_box(geometry.get_box())
    } else {
        geometry.get_inner_box()
    };
    let mut tl = s.label_top_left(position, &label_box);
    if let Some(offset) = &s.motion_offset {
        tl.x += offset.x.0;
        tl.y += offset.y.0;
    }
    Some(geo::Box::new(
        tl,
        s.label_width as f64,
        s.label_height as f64,
    ))
}

fn connection_label_box(c: &TargetConnection) -> Option<geo::Box> {
    if c.label.is_empty() || c.label_width <= 0 || c.label_height <= 0 {
        return None;
    }
    let tl = c.try_get_label_top_left(&c.route_points())?;
    Some(geo::Box::new(
        tl,
        c.label_width as f64,
        c.label_height as f64,
    ))
}

fn grow_box(b: &geo::Box, by: f64) -> geo::Box {
    geo::Box::new(
        Point::new(b.top_left.x - by, b.top_left.y - by),
        b.width + 2.0 * by,
        b.height + 2.0 * by,
    )
}

fn union_box(a: &geo::Box, b: &geo::Box) -> geo::Box {
    let x1 = a.top_left.x.min(b.top_left.x);
    let y1 = a.top_left.y.min(b.top_left.y);
    let x2 = (a.top_left.x + a.width).max(b.top_left.x + b.width);
    let y2 = (a.top_left.y + a.height).max(b.top_left.y + b.height);
    geo::Box::new(Point::new(x1, y1), x2 - x1, y2 - y1)
}

fn mark_seed(id: &str) -> f64 {
    let mut h: u32 = 0x811c_9dc5;
    for byte in id.as_bytes() {
        h ^= u32::from(*byte);
        h = h.wrapping_mul(0x0100_0193);
    }
    f64::from(h % 6283) / 1000.0
}

fn bounds_of(strokes: &[Vec<Point>], width: f64) -> Option<(f64, f64, f64, f64)> {
    let mut any = false;
    let (mut x1, mut y1) = (f64::INFINITY, f64::INFINITY);
    let (mut x2, mut y2) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for stroke in strokes {
        for p in stroke {
            any = true;
            x1 = x1.min(p.x);
            y1 = y1.min(p.y);
            x2 = x2.max(p.x);
            y2 = y2.max(p.y);
        }
    }
    if !any {
        return None;
    }
    let half = width / 2.0;
    Some((x1 - half, y1 - half, x2 + half, y2 + half))
}

fn box_from_bounds(bounds: (f64, f64, f64, f64)) -> geo::Box {
    geo::Box::new(
        Point::new(bounds.0, bounds.1),
        bounds.2 - bounds.0,
        bounds.3 - bounds.1,
    )
}

/// Diagram.annotationMarks. `cut` false is the viewport reservation.
fn annotation_marks(diagram: &TargetDiagram, cut: bool) -> Vec<Mark> {
    let has_shape = diagram
        .shapes_slice()
        .iter()
        .any(|s| s.annotation.is_some() || s.leaving_annotation.is_some());
    let has_connection = diagram
        .connections_slice()
        .iter()
        .any(|c| c.annotation.is_some() || c.leaving_annotation.is_some());
    if !has_shape && !has_connection {
        return Vec::new();
    }

    let shape_box = |id: &str| {
        diagram
            .shapes_slice()
            .iter()
            .find(|s| s.id == id)
            .map(painted_box)
    };

    let mut marks = Vec::new();
    let mut notes: Vec<Pending> = Vec::new();
    let arrow_sides = [
        "top-right",
        "top-left",
        "bottom-right",
        "bottom-left",
        "center-right",
        "top-center",
        "bottom-center",
        "center-left",
    ];

    for s in diagram.shapes_slice() {
        for (leaving, annotation) in [
            (true, s.leaving_annotation.as_ref()),
            (false, s.annotation.as_ref()),
        ] {
            let Some(a) = annotation else {
                continue;
            };
            let rect = painted_box(s);
            let mut mark = Mark {
                id: if leaving {
                    format!("{}:leaving", s.id)
                } else {
                    s.id.clone()
                },
                strokes: Vec::new(),
                paint: stroke_paint(a),
                width: STROKE_WIDTH,
                opacity: 1.0,
                flat: false,
                label: String::new(),
                note_paint: String::new(),
                label_box: None,
                label_opacity: 0.0,
            };
            let mut aim = None;
            match a.shape.as_str() {
                HIGHLIGHT => {
                    let (band, lines) = shape_highlight_band(s, &rect);
                    let (strokes, width) = highlight_strokes(&band, lines, mark_seed(&s.id));
                    mark.strokes = strokes;
                    mark.width = width;
                    mark.opacity = HIGHLIGHT_OPACITY;
                    mark.flat = true;
                }
                LASSO => {
                    let mut held = vec![rect];
                    for id in &a.members {
                        if id != &s.id
                            && let Some(other) = shape_box(id)
                        {
                            held.push(other);
                        }
                    }
                    let ids =
                        std::iter::once(s.id.as_str()).chain(a.members.iter().map(String::as_str));
                    let mut others = Vec::new();
                    for other in diagram.shapes_slice() {
                        let related = ids.clone().any(|id| {
                            other.id == id
                                || other.id.starts_with(&format!("{id}."))
                                || id.starts_with(&format!("{}.", other.id))
                        });
                        if !related && let Some(other_box) = shape_box(&other.id) {
                            others.push(other_box);
                        }
                    }
                    mark.strokes = vec![lasso_stroke(&held, &others, mark_seed(&s.id))];
                }
                ARROW => aim = Some(rect),
                _ => mark.strokes = shape_mark_strokes(s, a, &rect),
            }
            let mut sides: Vec<&str> = vec![
                "center-right",
                "top-center",
                "bottom-center",
                "center-left",
                "top-start",
                "top-end",
                "bottom-start",
                "bottom-end",
                "top-left",
                "top-right",
                "bottom-left",
                "bottom-right",
            ];
            match a.shape.as_str() {
                BRACE => {
                    sides = vec![brace_side(&a.position)];
                    match sides[0] {
                        "bottom-center" => sides.extend(["bottom-start", "bottom-end"]),
                        "top-center" => sides.extend(["top-start", "top-end"]),
                        _ => {}
                    }
                }
                UNDERLINE => {
                    sides = vec!["bottom-center", "center-right", "top-center", "center-left"];
                }
                ARROW => sides = arrow_sides.to_vec(),
                _ => {}
            }
            let anchor = match a.shape.as_str() {
                ARROW => grow_box(&rect, ARROW_REACH),
                HIGHLIGHT => {
                    let ink = bounds_of(&mark.strokes, mark.width)
                        .map(box_from_bounds)
                        .unwrap_or(rect);
                    union_box(&ink, &rect)
                }
                _ => bounds_of(&mark.strokes, mark.width)
                    .map(box_from_bounds)
                    .unwrap_or(rect),
            };
            mark.note_paint = note_paint(a);
            let seed = mark_seed(&s.id);
            marks.push(mark);
            notes.push(Pending {
                annotation: a,
                anchor,
                target: Some(rect),
                sides,
                aim,
                seed,
                edge: None,
                leaving,
            });
        }
    }

    for c in diagram.connections_slice() {
        for (leaving, annotation) in [
            (true, c.leaving_annotation.as_ref()),
            (false, c.annotation.as_ref()),
        ] {
            let Some(a) = annotation else {
                continue;
            };
            if c.route_points().len() < 2 {
                continue;
            }
            let mut mark = Mark {
                id: if leaving {
                    format!("{}:leaving", c.id)
                } else {
                    c.id.clone()
                },
                strokes: Vec::new(),
                paint: stroke_paint(a),
                width: STROKE_WIDTH,
                opacity: 1.0,
                flat: false,
                label: String::new(),
                note_paint: String::new(),
                label_box: None,
                label_opacity: 0.0,
            };
            let mut route = flatten_route(c);
            let mid = point_along(&route, 0.5);
            let mut aim = None;
            let mut sides: Vec<&str> = vec![
                "top-center",
                "center-right",
                "bottom-center",
                "center-left",
                "top-right",
                "bottom-right",
                "top-left",
                "bottom-left",
            ];
            let band = connection_label_box(c);
            let anchor = match a.shape.as_str() {
                CROSS => {
                    mark.strokes = route_cross_strokes(&route, mark_seed(&c.id));
                    bounds_of(&mark.strokes, mark.width)
                        .map(box_from_bounds)
                        .unwrap_or_default()
                }
                ARROW => {
                    aim = Some(geo::Box::new(
                        Point::new(mid.x - 1.0, mid.y - 1.0),
                        2.0,
                        2.0,
                    ));
                    sides = arrow_sides.to_vec();
                    grow_box(aim.as_ref().unwrap(), ARROW_REACH)
                }
                HIGHLIGHT if band.is_some() => {
                    let band = band.unwrap();
                    let lines = 1 + c.label.matches('\n').count();
                    let (strokes, width) = highlight_strokes(&band, lines, mark_seed(&c.id));
                    mark.strokes = strokes;
                    mark.width = width;
                    mark.opacity = HIGHLIGHT_OPACITY;
                    mark.flat = true;
                    bounds_of(&mark.strokes, mark.width)
                        .map(box_from_bounds)
                        .unwrap_or_default()
                }
                _ => {
                    mark.width = c.rendered_stroke_width() + TRACE_EXTRA_WIDTH;
                    mark.opacity = TRACE_OPACITY;
                    if c.src_arrow != NO_ARROW && c.dst_arrow == NO_ARROW {
                        route.reverse();
                    }
                    mark.strokes = vec![route];
                    geo::Box::new(
                        Point::new(mid.x - mark.width / 2.0, mid.y - mark.width / 2.0),
                        mark.width,
                        mark.width,
                    )
                }
            };
            mark.note_paint = note_paint(a);
            let seed = mark_seed(&c.id);
            marks.push(mark);
            notes.push(Pending {
                annotation: a,
                anchor,
                target: None,
                sides,
                aim,
                seed,
                edge: Some(c),
                leaving,
            });
        }
    }

    let mut placed = [Vec::new(), Vec::new()];
    let mut ink_boxes: Vec<Option<geo::Box>> = vec![None; marks.len()];
    for i in 0..notes.len() {
        let a = notes[i].annotation;
        let generation = usize::from(notes[i].leaving);
        let labelled = !a.label.is_empty() && a.label_width > 0 && a.label_height > 0;
        let (w, h) = if labelled {
            (a.label_width as f64, a.label_height as f64)
        } else if notes[i].aim.is_some() {
            (0.0, 0.0)
        } else {
            continue;
        };
        let mut best = None;
        let mut best_score = f64::INFINITY;
        // d2target/annotation.go:242 treats an authored near side as the
        // sole candidate. Braces keep their stroke-aligned fallback slots.
        let position = a.position.as_str();
        let sides = if !position.is_empty() && a.shape != BRACE {
            std::slice::from_ref(&position)
        } else {
            notes[i].sides.as_slice()
        };
        for side in sides {
            let rect = note_box(&notes[i].anchor, side, w, h);
            let score = note_collisions(
                diagram,
                &rect,
                notes[i].target,
                &placed[generation],
                &marks,
                &notes,
                &mut ink_boxes,
                i,
            );
            if score < best_score {
                best = Some(rect);
                best_score = score;
            }
            if score == 0.0 {
                break;
            }
        }
        if best_score > 0.0 && labelled && a.position.is_empty() {
            if let Some(wire) = horizontal_message_box(notes[i].edge) {
                for side in ["center-right", "center-left"] {
                    let rect = note_box(&wire, side, w, h);
                    if note_collisions(
                        diagram,
                        &rect,
                        notes[i].target,
                        &placed[generation],
                        &marks,
                        &notes,
                        &mut ink_boxes,
                        i,
                    ) == 0.0
                    {
                        best = Some(rect);
                        break;
                    }
                }
            }
        }
        if labelled {
            if let Some(best) = best {
                marks[i].label = a.label.clone();
                marks[i].label_box = Some(best);
                marks[i].label_opacity = note_opacity(a);
                placed[generation].push(best);
            }
        }
        if notes[i].aim.is_some() {
            let from = best.unwrap_or(notes[i].anchor);
            marks[i].strokes = arrow_strokes(&from, notes[i].aim.as_ref().unwrap(), notes[i].seed);
            ink_boxes[i] = None;
        }
    }
    if cut {
        for (mark, note) in marks.iter_mut().zip(&notes) {
            mark.strokes = cut_strokes(&mark.strokes, note.annotation);
        }
    }
    marks
}

fn note_collisions(
    diagram: &TargetDiagram,
    note: &geo::Box,
    target: Option<geo::Box>,
    placed: &[geo::Box],
    marks: &[Mark],
    notes: &[Pending],
    ink_boxes: &mut [Option<geo::Box>],
    index: usize,
) -> f64 {
    let mut score = 0.0;
    for s in diagram.shapes_slice() {
        let rect = painted_box(s);
        if target.is_some_and(|target| box_contains(&rect, &target)) {
            continue;
        }
        score += overlap_area(note, &rect);
    }
    for c in diagram.connections_slice() {
        let route = c.route_points();
        if route_near(&route, note) {
            score += line_inside(&route, note);
        }
        if !c.label.is_empty()
            && let Some(tl) = c.try_get_label_top_left(&route)
        {
            score += 4.0
                * overlap_area(
                    note,
                    &geo::Box::new(tl, c.label_width as f64, c.label_height as f64),
                );
        }
    }
    for other in placed {
        score += 8.0 * overlap_area(note, other);
    }
    for j in 0..marks.len() {
        if j != index
            && notes[j].leaving == notes[index].leaving
            && overlap_area(ink_box(marks, ink_boxes, j), note) > 0.0
        {
            score += ink_inside(&marks[j].strokes, note);
        }
    }
    score
}

fn ink_box<'a>(marks: &[Mark], ink_boxes: &'a mut [Option<geo::Box>], j: usize) -> &'a geo::Box {
    if ink_boxes[j].is_none() {
        let bounds = bounds_of(&marks[j].strokes, marks[j].width).unwrap_or((0.0, 0.0, 0.0, 0.0));
        ink_boxes[j] = Some(box_from_bounds(bounds));
    }
    ink_boxes[j].as_ref().unwrap()
}

fn horizontal_message_box(c: Option<&TargetConnection>) -> Option<geo::Box> {
    let c = c?;
    if c.sequence_role != "message" {
        return None;
    }
    let route = c.route_points();
    if route.len() != 2 || route[0].y != route[1].y || route[0].x == route[1].x {
        return None;
    }
    Some(geo::Box::new(
        Point::new(route[0].x.min(route[1].x), route[0].y),
        (route[0].x - route[1].x).abs(),
        0.0,
    ))
}

fn brace_side(position: &str) -> &'static str {
    match position {
        "top-center" | "center-left" | "center-right" => match position {
            "top-center" => "top-center",
            "center-left" => "center-left",
            _ => "center-right",
        },
        _ => "bottom-center",
    }
}

fn note_box(anchor: &geo::Box, side: &str, w: f64, h: f64) -> geo::Box {
    let left = anchor.top_left.x;
    let top = anchor.top_left.y;
    let right = left + anchor.width;
    let bottom = top + anchor.height;
    let mut x = left + anchor.width / 2.0 - w / 2.0;
    let mut y = top + anchor.height / 2.0 - h / 2.0;
    match side {
        "top-center" | "top-left" | "top-right" | "top-start" | "top-end" => {
            y = top - LABEL_GAP - h;
        }
        "bottom-center" | "bottom-left" | "bottom-right" | "bottom-start" | "bottom-end" => {
            y = bottom + LABEL_GAP;
        }
        _ => {}
    }
    match side {
        "center-left" | "top-left" | "bottom-left" => x = left - LABEL_GAP - w,
        "center-right" | "top-right" | "bottom-right" => x = right + LABEL_GAP,
        "top-start" | "bottom-start" => x = left,
        "top-end" | "bottom-end" => x = right - w,
        _ => {}
    }
    geo::Box::new(Point::new(x.round(), y.round()), w, h)
}

fn overlap_area(a: &geo::Box, b: &geo::Box) -> f64 {
    let w = (a.top_left.x + a.width).min(b.top_left.x + b.width) - a.top_left.x.max(b.top_left.x);
    let h = (a.top_left.y + a.height).min(b.top_left.y + b.height) - a.top_left.y.max(b.top_left.y);
    if w <= 0.0 || h <= 0.0 { 0.0 } else { w * h }
}

fn box_contains(outer: &geo::Box, inner: &geo::Box) -> bool {
    outer.top_left.x <= inner.top_left.x
        && outer.top_left.y <= inner.top_left.y
        && outer.top_left.x + outer.width >= inner.top_left.x + inner.width
        && outer.top_left.y + outer.height >= inner.top_left.y + inner.height
}

fn line_inside(pts: &[Point], rect: &geo::Box) -> f64 {
    const SPACING: f64 = 8.0;
    const WEIGHT: f64 = 90.0;
    let mut score = 0.0;
    for pair in pts.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let steps = (dist(b.x - a.x, b.y - a.y) / SPACING).max(1.0) as i64;
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let x = a.x + (b.x - a.x) * t;
            let y = a.y + (b.y - a.y) * t;
            if x >= rect.top_left.x
                && x <= rect.top_left.x + rect.width
                && y >= rect.top_left.y
                && y <= rect.top_left.y + rect.height
            {
                score += WEIGHT;
            }
        }
    }
    score
}

fn ink_inside(strokes: &[Vec<Point>], rect: &geo::Box) -> f64 {
    strokes.iter().map(|stroke| line_inside(stroke, rect)).sum()
}

fn route_near(route: &[Point], rect: &geo::Box) -> bool {
    let Some(first) = route.first() else {
        return false;
    };
    let (mut x1, mut y1, mut x2, mut y2) = (first.x, first.y, first.x, first.y);
    for p in &route[1..] {
        x1 = x1.min(p.x);
        y1 = y1.min(p.y);
        x2 = x2.max(p.x);
        y2 = y2.max(p.y);
    }
    x1 <= rect.top_left.x + rect.width
        && x2 >= rect.top_left.x
        && y1 <= rect.top_left.y + rect.height
        && y2 >= rect.top_left.y
}

fn shape_mark_strokes(s: &TargetShape, a: &TargetAnnotation, rect: &geo::Box) -> Vec<Vec<Point>> {
    let seed = mark_seed(&s.id);
    match a.shape.as_str() {
        BOX => vec![box_stroke(rect, seed)],
        UNDERLINE => vec![underline_stroke(s, rect, seed)],
        BRACE => vec![brace_stroke(rect, brace_side(&a.position))],
        CROSS => cross_strokes(rect, seed),
        _ => {
            let round = s.shape_type == "circle" || s.shape_type == "oval";
            vec![ring_stroke(rect, round, seed)]
        }
    }
}

fn ring_stroke(rect: &geo::Box, round: bool, seed: f64) -> Vec<Point> {
    const SAMPLES: i32 = 220;
    const TURNS: f64 = 1.07;
    const PAD: f64 = 6.0;
    let cx = rect.top_left.x + rect.width / 2.0;
    let cy = rect.top_left.y + rect.height / 2.0;
    let (n, k) = if round {
        (2.0, 1.0)
    } else {
        let n = 2.5;
        (n, gomath::pow(2.0, 1.0 / n))
    };
    let a = rect.width / 2.0 * k + PAD;
    let b = rect.height / 2.0 * k + PAD;
    let start = -2.25 + 0.3 * gomath::sin(seed);
    let mut pts = Vec::with_capacity(SAMPLES as usize + 1);
    for i in 0..=SAMPLES {
        let u = f64::from(i) / f64::from(SAMPLES);
        let t = start + u * TURNS * 2.0 * std::f64::consts::PI;
        let wobble = 1.0
            + 0.016 * gomath::sin(1.7 * t + seed)
            + 0.01 * gomath::sin(3.1 * t + 2.0 * seed)
            + (u - 0.5) * 0.07;
        let (ct, st) = (gomath::cos(t), gomath::sin(t));
        let x = gomath::pow(ct.abs(), 2.0 / n).copysign(ct);
        let y = gomath::pow(st.abs(), 2.0 / n).copysign(st);
        pts.push(Point::new(cx + a * wobble * x, cy + b * wobble * y));
    }
    simplify(&pts)
}

fn box_stroke(rect: &geo::Box, seed: f64) -> Vec<Point> {
    const PAD: f64 = 7.0;
    const RADIUS: f64 = 9.0;
    let x1 = rect.top_left.x - PAD;
    let y1 = rect.top_left.y - PAD;
    let x2 = rect.top_left.x + rect.width + PAD;
    let y2 = rect.top_left.y + rect.height + PAD;
    let mut pts = Vec::new();
    let side = |pts: &mut Vec<Point>, ax, ay, bx, by, nx, ny| {
        let length = dist(bx - ax, by - ay);
        let steps = (length / 12.0).max(2.0) as i64;
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let bow = 1.4
                * gomath::sin(std::f64::consts::PI * t)
                * gomath::sin(seed + ax * 0.01 + ay * 0.013);
            pts.push(Point::new(
                ax + (bx - ax) * t + nx * bow,
                ay + (by - ay) * t + ny * bow,
            ));
        }
    };
    let corner = |pts: &mut Vec<Point>, cx, cy, from| {
        for i in 1..6 {
            let t = from + f64::from(i) / 6.0 * std::f64::consts::PI / 2.0;
            pts.push(Point::new(
                cx + RADIUS * gomath::cos(t),
                cy + RADIUS * gomath::sin(t),
            ));
        }
    };
    side(&mut pts, x1 + RADIUS, y1, x2 - RADIUS, y1, 0.0, -1.0);
    corner(
        &mut pts,
        x2 - RADIUS,
        y1 + RADIUS,
        -std::f64::consts::PI / 2.0,
    );
    side(&mut pts, x2, y1 + RADIUS, x2, y2 - RADIUS, 1.0, 0.0);
    corner(&mut pts, x2 - RADIUS, y2 - RADIUS, 0.0);
    side(&mut pts, x2 - RADIUS, y2, x1 + RADIUS, y2, 0.0, 1.0);
    corner(
        &mut pts,
        x1 + RADIUS,
        y2 - RADIUS,
        std::f64::consts::PI / 2.0,
    );
    side(&mut pts, x1, y2 - RADIUS, x1, y1 + RADIUS, -1.0, 0.0);
    corner(&mut pts, x1 + RADIUS, y1 + RADIUS, std::f64::consts::PI);
    let overshoot = 18.0_f64.min(rect.width / 3.0);
    pts.push(Point::new(x1 + RADIUS + overshoot * 0.5, y1 - 0.8));
    pts.push(Point::new(x1 + RADIUS + overshoot, y1 - 2.0));
    simplify(&pts)
}

fn underline_stroke(s: &TargetShape, rect: &geo::Box, seed: f64) -> Vec<Point> {
    let (mut x1, mut x2) = (rect.top_left.x, rect.top_left.x + rect.width);
    let mut y = rect.top_left.y + rect.height + 7.0;
    if let Some(label_box) = shape_label_box(s) {
        x1 = label_box.top_left.x - 5.0;
        x2 = label_box.top_left.x + s.label_width as f64 + 5.0;
        y = label_box.top_left.y + s.label_height as f64 + 2.0;
    }
    let length = x2 - x1;
    const TURN: f64 = 1.3;
    const SPREAD: f64 = 2.8;
    let u = 0.5 + 0.5 * gomath::sin(seed);
    let v = 0.5 + 0.5 * gomath::cos(1.7 * seed);
    let rise = 1.4_f64.min(length * 0.02);
    let inset = 8.0_f64.min(length * 0.12) * (0.5 + u);
    let short = 18.0_f64.min(length * 0.22) * (0.5 + v);
    let mut pts = Vec::with_capacity(64);
    let pass = |pts: &mut Vec<Point>, ax: f64, ay: f64, bx: f64, by: f64, phase: f64| {
        let span = (bx - ax).abs();
        let steps = (span / 6.0).max(6.0) as i64;
        let waves = (span / 90.0).round().max(1.0);
        for i in 0..=steps {
            let t = i as f64 / steps as f64;
            let waver = 0.6
                * gomath::sin(std::f64::consts::PI * t)
                * gomath::sin(std::f64::consts::PI * waves * t + phase);
            pts.push(Point::new(ax + (bx - ax) * t, ay + (by - ay) * t + waver));
        }
    };
    let reverse = |pts: &mut Vec<Point>, x: f64, y: f64, side: f64| {
        for i in 1..6 {
            let a = -std::f64::consts::PI / 2.0 + f64::from(i) / 6.0 * std::f64::consts::PI;
            pts.push(Point::new(
                x + side * TURN * gomath::cos(a),
                y + TURN + TURN * gomath::sin(a),
            ));
        }
    };
    let left = x1 + inset;
    let second = y + 2.0 * TURN + SPREAD;
    let third = second + 2.0 * TURN;
    pass(&mut pts, x1, y, x2, y - rise, seed);
    reverse(&mut pts, x2, y - rise, 1.0);
    pass(
        &mut pts,
        x2,
        y - rise + 2.0 * TURN,
        left,
        second,
        seed + 2.0,
    );
    reverse(&mut pts, left, second, -1.0);
    pass(&mut pts, left, third, x2 - short, third - rise, seed + 4.0);
    simplify(&pts)
}

fn brace_stroke(rect: &geo::Box, side: &str) -> Vec<Point> {
    const GAP: f64 = 8.0;
    const DEPTH: f64 = 11.0;
    let length = if side == "center-left" || side == "center-right" {
        rect.height
    } else {
        rect.width
    };
    let d = DEPTH.min(length / 4.0);
    let mid = length / 2.0;
    let mut local = vec![Point::new(0.0, 0.0)];
    let quad = |local: &mut Vec<Point>, x0, y0, cx, cy, x1, y1| {
        for i in 1..=10 {
            let t = f64::from(i) / 10.0;
            let mt = 1.0 - t;
            local.push(Point::new(
                mt * mt * x0 + 2.0 * mt * t * cx + t * t * x1,
                mt * mt * y0 + 2.0 * mt * t * cy + t * t * y1,
            ));
        }
    };
    quad(&mut local, 0.0, 0.0, 0.0, d, d, d);
    local.push(Point::new(mid - d, d));
    quad(&mut local, mid - d, d, mid, d, mid, 2.0 * d);
    quad(&mut local, mid, 2.0 * d, mid, d, mid + d, d);
    local.push(Point::new(length - d, d));
    quad(&mut local, length - d, d, length, d, length, 0.0);
    let x1 = rect.top_left.x;
    let y1 = rect.top_left.y;
    let x2 = x1 + rect.width;
    let y2 = y1 + rect.height;
    let pts = local
        .into_iter()
        .map(|p| match side {
            "top-center" => Point::new(x1 + p.x, y1 - GAP - p.y),
            "center-left" => Point::new(x1 - GAP - p.y, y1 + p.x),
            "center-right" => Point::new(x2 + GAP + p.y, y1 + p.x),
            _ => Point::new(x1 + p.x, y2 + GAP + p.y),
        })
        .collect::<Vec<_>>();
    simplify(&pts)
}

fn strike(ax: f64, ay: f64, bx: f64, by: f64, bow: f64) -> Vec<Point> {
    let length = dist(bx - ax, by - ay);
    if length == 0.0 {
        return Vec::new();
    }
    let (nx, ny) = (-(by - ay) / length, (bx - ax) / length);
    let steps = (length / 10.0).max(6.0) as i64;
    let mut pts = Vec::with_capacity(steps as usize + 1);
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        let off = bow * gomath::sin(std::f64::consts::PI * t);
        pts.push(Point::new(
            ax + (bx - ax) * t + nx * off,
            ay + (by - ay) * t + ny * off,
        ));
    }
    simplify(&pts)
}

fn cross_strokes(rect: &geo::Box, seed: f64) -> Vec<Vec<Point>> {
    let x1 = rect.top_left.x;
    let y1 = rect.top_left.y;
    let x2 = x1 + rect.width;
    let y2 = y1 + rect.height;
    let diagonal = dist(rect.width, rect.height);
    if diagonal == 0.0 {
        return Vec::new();
    }
    let (ux, uy) = (rect.width / diagonal, rect.height / diagonal);
    let past = 9.0_f64.max(15.0_f64.min(rect.width.min(rect.height) * 0.22));
    let u = 0.5 + 0.5 * gomath::sin(seed);
    let v = 0.5 + 0.5 * gomath::cos(1.7 * seed);
    let a = past * (0.85 + 0.25 * u);
    let b = past * (1.08 - 0.2 * u);
    let c = past * (1.0 - 0.18 * v);
    let d = past * (0.82 + 0.26 * v);
    let bow = 4.0_f64.min(diagonal * 0.02);
    vec![
        strike(
            x1 - ux * a,
            y1 - uy * a,
            x2 + ux * b,
            y2 + uy * b,
            bow * (1.0 + 0.3 * gomath::sin(seed)),
        ),
        strike(
            x2 + ux * c,
            y1 - uy * c,
            x1 - ux * d,
            y2 + uy * d,
            -bow * (1.0 + 0.3 * gomath::cos(seed)),
        ),
    ]
}

fn route_cross_strokes(route: &[Point], seed: f64) -> Vec<Vec<Point>> {
    const ARM: f64 = 26.0;
    const CLEARANCE: f64 = 24.0 * std::f64::consts::PI / 180.0;
    let mid = point_along(route, 0.5);
    let mut turn = 0.0;
    let total = stroke_length(route);
    if total > 0.0 {
        let reach = 6.0_f64.min(total / 4.0) / total;
        let p = point_along(route, 0.5 - reach);
        let q = point_along(route, 0.5 + reach);
        let (mut dx, mut dy) = (tenths(q.x) - tenths(p.x), tenths(q.y) - tenths(p.y));
        if dx < 0 {
            dx = -dx;
            dy = -dy;
        }
        let rise = dy.abs();
        if dx != 0 && rise != 0 {
            let near = std::f64::consts::PI / 4.0
                - gomath::atan2((dx.min(rise)) as f64, (dx.max(rise)) as f64);
            if near < CLEARANCE {
                turn = CLEARANCE - near;
                if rise > dx {
                    turn = -turn;
                }
                if dy < 0 {
                    turn = -turn;
                }
            }
        }
    }
    let (ax, ay) = (
        gomath::cos(std::f64::consts::PI / 4.0 + turn),
        gomath::sin(std::f64::consts::PI / 4.0 + turn),
    );
    let (bx, by) = (
        gomath::cos(turn - std::f64::consts::PI / 4.0),
        gomath::sin(turn - std::f64::consts::PI / 4.0),
    );
    let u = 0.5 + 0.5 * gomath::sin(seed);
    let v = 0.5 + 0.5 * gomath::cos(1.7 * seed);
    let (a1, a2) = (ARM * (0.92 + 0.12 * u), ARM * (1.06 - 0.1 * u));
    let (b1, b2) = (ARM * (1.04 - 0.1 * v), ARM * (0.9 + 0.14 * v));
    vec![
        strike(
            mid.x - ax * a1,
            mid.y - ay * a1,
            mid.x + ax * a2,
            mid.y + ay * a2,
            1.0 + 0.4 * gomath::sin(seed),
        ),
        strike(
            mid.x + bx * b1,
            mid.y + by * b1,
            mid.x - bx * b2,
            mid.y - by * b2,
            -1.0 - 0.4 * gomath::cos(seed),
        ),
    ]
}

fn sample_cubic(pts: &mut Vec<Point>, current: Point, c1: Point, c2: Point, end: Point) {
    for i in 1..=16 {
        let t = f64::from(i) / 16.0;
        let mt = 1.0 - t;
        pts.push(Point::new(
            mt * mt * mt * current.x
                + 3.0 * mt * mt * t * c1.x
                + 3.0 * mt * t * t * c2.x
                + t * t * t * end.x,
            mt * mt * mt * current.y
                + 3.0 * mt * mt * t * c1.y
                + 3.0 * mt * t * t * c2.y
                + t * t * t * end.y,
        ));
    }
}

fn flatten_route(c: &TargetConnection) -> Vec<Point> {
    let route = c.route_points();
    if route.len() < 2 {
        return Vec::new();
    }
    let path = ConnectionPath {
        point: |i: usize| route[i],
        len: route.len(),
        is_curve: c.is_curve,
        border_radius: c.border_radius.0,
        stroke_width: c.stroke_width as f64,
        src_arrow: c.src_arrow.as_str(),
        dst_arrow: c.dst_arrow.as_str(),
        src_width: 0.0,
        dst_width: 0.0,
        motion_tip: c.motion_tip.as_str(),
    };
    let mut pts = Vec::new();
    let mut current = Point::default();
    path.visit((Point::default(), Point::default()), |cmd| {
        match cmd {
            PathCommand::Move(end) | PathCommand::Line(end) => pts.push(end),
            PathCommand::Cubic(c1, c2, end) => sample_cubic(&mut pts, current, c1, c2, end),
            PathCommand::SmoothCubic(c2, end) => sample_cubic(&mut pts, current, current, c2, end),
        }
        current = match cmd {
            PathCommand::Move(end)
            | PathCommand::Line(end)
            | PathCommand::Cubic(_, _, end)
            | PathCommand::SmoothCubic(_, end) => end,
        };
        true
    });
    simplify(&pts)
}

fn stroke_length(pts: &[Point]) -> f64 {
    pts.windows(2)
        .map(|pair| dist(pair[1].x - pair[0].x, pair[1].y - pair[0].y))
        .sum()
}

fn point_along(pts: &[Point], fraction: f64) -> Point {
    let Some(last) = pts.last().copied() else {
        return Point::default();
    };
    let mut target = stroke_length(pts) * clamp_unit(fraction);
    for pair in pts.windows(2) {
        let seg = dist(pair[1].x - pair[0].x, pair[1].y - pair[0].y);
        if target <= seg && seg > 0.0 {
            let t = target / seg;
            return Point::new(
                pair[0].x + (pair[1].x - pair[0].x) * t,
                pair[0].y + (pair[1].y - pair[0].y) * t,
            );
        }
        target -= seg;
    }
    last
}

fn cut_strokes(strokes: &[Vec<Point>], a: &TargetAnnotation) -> Vec<Vec<Point>> {
    let (from, to) = drawn_range(a);
    if from <= 0.0 && to >= 1.0 {
        return strokes.to_vec();
    }
    let total: f64 = strokes.iter().map(|s| stroke_length(s)).sum();
    let (start, end) = (from * total, to * total);
    if end - start < 0.5 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut offset = 0.0;
    for s in strokes {
        let length = stroke_length(s);
        let lo = (start - offset).max(0.0);
        let hi = (end - offset).min(length);
        offset += length;
        if hi - lo < 0.5 {
            continue;
        }
        let mut part = Vec::new();
        let mut walked = 0.0;
        for pair in s.windows(2) {
            let seg = dist(pair[1].x - pair[0].x, pair[1].y - pair[0].y);
            let seg_start = walked;
            let seg_end = walked + seg;
            walked = seg_end;
            if seg_end < lo || seg_start > hi || seg == 0.0 {
                continue;
            }
            let at = |d: f64| {
                let t = (d - seg_start) / seg;
                Point::new(
                    snap_tenth(pair[0].x + (pair[1].x - pair[0].x) * t),
                    snap_tenth(pair[0].y + (pair[1].y - pair[0].y) * t),
                )
            };
            if part.is_empty() {
                part.push(at(lo.max(seg_start)));
            }
            part.push(at(hi.min(seg_end)));
        }
        if part.len() > 1 {
            out.push(part);
        }
    }
    out
}

fn simplify(pts: &[Point]) -> Vec<Point> {
    #[derive(Clone, Copy, PartialEq)]
    struct Q {
        x: i64,
        y: i64,
    }
    let mut q = Vec::with_capacity(pts.len());
    for p in pts {
        let next = Q {
            x: tenths(p.x),
            y: tenths(p.y),
        };
        if q.last() != Some(&next) {
            q.push(next);
        }
    }
    let mut keep = vec![false; q.len()];
    if !q.is_empty() {
        keep[0] = true;
        keep[q.len() - 1] = true;
    }
    let mut stack = Vec::new();
    if q.len() > 2 {
        stack.push((0, q.len() - 1));
    }
    while let Some((a, b)) = stack.pop() {
        let dx = (q[b].x - q[a].x) as f64;
        let dy = (q[b].y - q[a].y) as f64;
        let chord = dx * dx + dy * dy;
        let mut worst = 0.0;
        let mut index = -1;
        for i in (a + 1)..b {
            let ex = (q[i].x - q[a].x) as f64;
            let ey = (q[i].y - q[a].y) as f64;
            let prod_dy = dy * ex;
            let prod_dx = dx * ey;
            let mut d = (prod_dy - prod_dx).abs();
            if chord == 0.0 {
                d = ex * ex + ey * ey;
            }
            if d > worst {
                worst = d;
                index = i as i32;
            }
        }
        let mut far = worst > 4.0;
        if chord != 0.0 {
            let worst_sq = worst * worst;
            let limit = 4.0 * chord;
            far = worst_sq > limit;
        }
        if index >= 0 && far {
            let index = index as usize;
            keep[index] = true;
            stack.push((a, index));
            stack.push((index, b));
        }
    }
    q.into_iter()
        .enumerate()
        .filter(|(i, _)| keep[*i])
        .map(|(_, p)| Point::new(p.x as f64 / 10.0, p.y as f64 / 10.0))
        .collect()
}

fn shape_highlight_band(s: &TargetShape, rect: &geo::Box) -> (geo::Box, usize) {
    if let Some(label_box) = shape_label_box(s) {
        let mut lines = 1;
        if s.language.is_empty() {
            lines += s.label.matches('\n').count();
        }
        return (label_box, lines);
    }
    let height = 24.0_f64.min(rect.height / 2.0);
    (
        geo::Box::new(
            Point::new(
                rect.top_left.x + 6.0,
                rect.top_left.y + rect.height / 2.0 - height / 2.0,
            ),
            (rect.width - 12.0).max(0.0),
            height,
        ),
        1,
    )
}

fn highlight_strokes(band: &geo::Box, lines: usize, seed: f64) -> (Vec<Vec<Point>>, f64) {
    let lines = lines.max(1);
    let line_height = band.height / lines as f64;
    let width = 12.0_f64.max(line_height);
    let x1 = band.top_left.x - 5.0;
    let x2 = band.top_left.x + band.width + 5.0;
    let span = x2 - x1;
    let steps = (span / 14.0).max(4.0) as i64;
    let mut strokes = Vec::with_capacity(lines);
    for i in 0..lines {
        let y = band.top_left.y + line_height * (i as f64 + 0.5);
        let tilt = 1.1 * gomath::sin(seed + 1.9 * i as f64);
        let mut pts = Vec::with_capacity(steps as usize + 1);
        for k in 0..=steps {
            let t = k as f64 / steps as f64;
            let waver = 0.7
                * gomath::sin(std::f64::consts::PI * t)
                * gomath::sin(2.3 * t + seed + i as f64);
            pts.push(Point::new(x1 + span * t, y - tilt + 2.0 * tilt * t + waver));
        }
        strokes.push(simplify(&pts));
    }
    (strokes, width)
}

fn nearest_on_box(b: &geo::Box, p: Point) -> Point {
    Point::new(
        b.top_left.x.max((b.top_left.x + b.width).min(p.x)),
        b.top_left.y.max((b.top_left.y + b.height).min(p.y)),
    )
}

fn arrow_strokes(note: &geo::Box, aim: &geo::Box, seed: f64) -> Vec<Vec<Point>> {
    let center = Point::new(
        aim.top_left.x + aim.width / 2.0,
        aim.top_left.y + aim.height / 2.0,
    );
    let from = nearest_on_box(&grow_box(note, 4.0), center);
    let to = nearest_on_box(&grow_box(aim, 6.0), from);
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    let length = dist(dx, dy);
    if length < 8.0 {
        return Vec::new();
    }
    let mut bow = 12.0_f64.min(snap_tenth(length * 0.18));
    if gomath::sin(seed) < 0.0 {
        bow = -bow;
    }
    let cx = from.x + dx / 2.0 - dy / length * bow;
    let cy = from.y + dy / 2.0 + dx / length * bow;
    const STEPS: i32 = 14;
    let mut shaft = Vec::with_capacity(STEPS as usize + 1);
    for i in 0..=STEPS {
        let t = f64::from(i) / f64::from(STEPS);
        let a = (1.0 - t) * (1.0 - t);
        let b = 2.0 * t * (1.0 - t);
        let c = t * t;
        shaft.push(Point::new(
            a * from.x + b * cx + c * to.x,
            a * from.y + b * cy + c * to.y,
        ));
    }
    let shaft = simplify(&shaft);
    let tip = *shaft.last().unwrap_or(&to);
    let (mut tx, mut ty) = (to.x - cx, to.y - cy);
    let tl = dist(tx, ty);
    if tl == 0.0 {
        return vec![shaft];
    }
    tx /= tl;
    ty /= tl;
    const BARB: f64 = 11.0;
    const SPREAD: f64 = 0.5;
    let head = |angle: f64| {
        let (sin, cos) = (gomath::sin(angle), gomath::cos(angle));
        let bx = tx * cos - ty * sin;
        let by = tx * sin + ty * cos;
        vec![
            tip,
            Point::new(snap_tenth(tip.x - BARB * bx), snap_tenth(tip.y - BARB * by)),
        ]
    };
    vec![shaft, head(SPREAD), head(-SPREAD)]
}

fn convex_hull(mut pts: Vec<Point>) -> Vec<Point> {
    pts.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    let cross =
        |o: Point, a: Point, b: Point| (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x);
    let mut hull = Vec::with_capacity(pts.len() + 1);
    for p in &pts {
        while hull.len() >= 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], *p) <= 0.0 {
            hull.pop();
        }
        hull.push(*p);
    }
    let lower = hull.len() + 1;
    for p in pts.iter().rev().skip(1) {
        while hull.len() >= lower && cross(hull[hull.len() - 2], hull[hull.len() - 1], *p) <= 0.0 {
            hull.pop();
        }
        hull.push(*p);
    }
    hull.pop();
    hull
}

fn clip_segment(a: Point, b: Point, rect: &geo::Box) -> (f64, f64, bool) {
    let x1 = rect.top_left.x;
    let y1 = rect.top_left.y;
    let x2 = x1 + rect.width;
    let y2 = y1 + rect.height;
    let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    for (p, q) in [
        (-dx, a.x - x1),
        (dx, x2 - a.x),
        (-dy, a.y - y1),
        (dy, y2 - a.y),
    ] {
        if p == 0.0 {
            if q <= 0.0 {
                return (0.0, 0.0, false);
            }
            continue;
        }
        let t = q / p;
        if p < 0.0 {
            t0 = t0.max(t);
        } else {
            t1 = t1.min(t);
        }
    }
    (t0, t1, t0 < t1)
}

fn segment_crosses_box(a: Point, b: Point, rect: &geo::Box) -> bool {
    clip_segment(a, b, rect).2
}

fn box_corners(b: &geo::Box) -> [Point; 4] {
    let x1 = b.top_left.x;
    let y1 = b.top_left.y;
    let x2 = x1 + b.width;
    let y2 = y1 + b.height;
    [
        Point::new(x1, y1),
        Point::new(x2, y1),
        Point::new(x2, y2),
        Point::new(x1, y2),
    ]
}

fn segments_cross(a: Point, b: Point, c: Point, d: Point) -> bool {
    let side = |p: Point, q: Point, r: Point| (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x);
    let (d1, d2) = (side(c, d, a), side(c, d, b));
    let (d3, d4) = (side(a, b, c), side(a, b, d));
    (d1 > 0.0) != (d2 > 0.0)
        && d1 != 0.0
        && d2 != 0.0
        && (d3 > 0.0) != (d4 > 0.0)
        && d3 != 0.0
        && d4 != 0.0
}

fn inside_outline(outline: &[Point], p: Point) -> bool {
    let mut inside = false;
    let mut j = outline.len() - 1;
    for i in 0..outline.len() {
        let (a, b) = (outline[i], outline[j]);
        if (a.y > p.y) != (b.y > p.y) && p.x < a.x + (b.x - a.x) * (p.y - a.y) / (b.y - a.y) {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn lasso_outline(held: &[geo::Box], others: &[geo::Box], pad: f64) -> Vec<Point> {
    const CLEAR: f64 = 8.0;
    const MAX_DENT: f64 = 90.0;
    let mut corners = Vec::with_capacity(4 * held.len());
    let padded: Vec<_> = held
        .iter()
        .map(|b| {
            let grown = grow_box(b, pad);
            let x1 = b.top_left.x - pad;
            let y1 = b.top_left.y - pad;
            let x2 = b.top_left.x + b.width + pad;
            let y2 = b.top_left.y + b.height + pad;
            corners.extend([
                Point::new(x1, y1),
                Point::new(x2, y1),
                Point::new(x2, y2),
                Point::new(x1, y2),
            ]);
            grown
        })
        .collect();
    let mut outline = convex_hull(corners);
    let inward =
        |a: Point, b: Point, c: Point| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    for _ in 0..4 {
        if outline.len() < 3 {
            break;
        }
        let mut bent = false;
        for other in others {
            let rect = grow_box(other, CLEAR);
            let inner = grow_box(&rect, -0.5);
            let (mut edge, mut depth) = (-1_i32, f64::INFINITY);
            for i in 0..outline.len() {
                let a = outline[i];
                let b = outline[(i + 1) % outline.len()];
                if !segment_crosses_box(a, b, &inner) {
                    continue;
                }
                let length = dist(b.x - a.x, b.y - a.y);
                let mut deepest = 0.0_f64;
                for c in box_corners(&rect) {
                    deepest = deepest.max(snap_tenth(inward(a, b, c) / length));
                }
                if deepest > 0.0 && deepest < depth {
                    edge = i as i32;
                    depth = deepest;
                }
            }
            if edge < 0 || depth > MAX_DENT {
                continue;
            }
            let edge = edge as usize;
            let a = outline[edge];
            let b = outline[(edge + 1) % outline.len()];
            let mut round = Vec::new();
            for c in box_corners(&rect) {
                if inward(a, b, c) > 0.0 {
                    round.push(c);
                }
            }
            let along = |c: Point| (c.x - a.x) * (b.x - a.x) + (c.y - a.y) * (b.y - a.y);
            round.sort_by(|p, q| along(*p).total_cmp(&along(*q)));
            let length = dist(b.x - a.x, b.y - a.y);
            let (enter, exit, _) = clip_segment(a, b, &rect);
            let ramp = 48.0_f64.max(2.0 * depth);
            let on = |distance: f64| {
                Point::new(
                    snap_tenth(a.x + (b.x - a.x) / length * distance),
                    snap_tenth(a.y + (b.y - a.y) / length * distance),
                )
            };
            let mut path = vec![a];
            let leave = snap_tenth(enter * length - ramp);
            if leave > 1.0 {
                path.push(on(leave));
            }
            path.extend(round.iter().copied());
            let rejoin = snap_tenth(exit * length + ramp);
            if rejoin < snap_tenth(length) - 1.0 {
                path.push(on(rejoin));
            }
            path.push(b);
            let mut ok = round.iter().all(|c| inside_outline(&outline, *c));
            for pair in path.windows(2) {
                if !ok {
                    break;
                }
                for (j, p) in outline.iter().enumerate() {
                    if j != edge
                        && segments_cross(pair[0], pair[1], *p, outline[(j + 1) % outline.len()])
                    {
                        ok = false;
                        break;
                    }
                }
            }
            for pair in path.windows(2) {
                if !ok {
                    break;
                }
                for h in &padded {
                    if segment_crosses_box(pair[0], pair[1], &grow_box(h, -1.0)) {
                        ok = false;
                        break;
                    }
                }
            }
            if !ok {
                continue;
            }
            let mut next = Vec::with_capacity(outline.len() + path.len());
            next.extend_from_slice(&outline[..=edge]);
            next.extend_from_slice(&path[1..path.len() - 1]);
            next.extend_from_slice(&outline[edge + 1..]);
            outline = next;
            bent = true;
        }
        if !bent {
            break;
        }
    }
    outline
}

fn lasso_stroke(held: &[geo::Box], others: &[geo::Box], seed: f64) -> Vec<Point> {
    const PAD: f64 = 12.0;
    const RADIUS: f64 = 30.0;
    const SPACING: f64 = 9.0;
    const OVERLAP: f64 = 0.06;
    const PER_CORNER: i32 = 7;
    let hull = lasso_outline(held, others, PAD);
    let n = hull.len();
    if n < 3 {
        return Vec::new();
    }
    let mut first = 0;
    for (i, v) in hull.iter().enumerate() {
        if v.x + v.y < hull[first].x + hull[first].y {
            first = i;
        }
    }
    let mut ring = Vec::with_capacity(n * PER_CORNER as usize);
    for k in 0..n {
        let i = (first + k) % n;
        let prev = hull[(i + n - 1) % n];
        let v = hull[i];
        let next = hull[(i + 1) % n];
        let in_len = dist(v.x - prev.x, v.y - prev.y);
        let out_len = dist(next.x - v.x, next.y - v.y);
        if in_len == 0.0 || out_len == 0.0 {
            continue;
        }
        let r = RADIUS.min(in_len.min(out_len) / 2.0);
        let ax = v.x + (prev.x - v.x) / in_len * r;
        let ay = v.y + (prev.y - v.y) / in_len * r;
        let bx = v.x + (next.x - v.x) / out_len * r;
        let by = v.y + (next.y - v.y) / out_len * r;
        for j in 0..PER_CORNER {
            let t = f64::from(j) / f64::from(PER_CORNER - 1);
            let p = (1.0 - t) * (1.0 - t);
            let q = 2.0 * t * (1.0 - t);
            let s = t * t;
            ring.push(Point::new(
                p * ax + q * v.x + s * bx,
                p * ay + q * v.y + s * by,
            ));
        }
    }
    if ring.len() < 3 {
        return Vec::new();
    }
    let mut lengths = vec![0.0; ring.len()];
    let (mut total, mut cx, mut cy) = (0.0, 0.0, 0.0);
    for (i, p) in ring.iter().enumerate() {
        let q = ring[(i + 1) % ring.len()];
        lengths[i] = dist(q.x - p.x, q.y - p.y);
        total += lengths[i];
        cx += p.x;
        cy += p.y;
    }
    cx /= ring.len() as f64;
    cy /= ring.len() as f64;
    let at = |mut s: f64| {
        s = go_mod(s, total);
        for (i, l) in lengths.iter().copied().enumerate() {
            if s <= l || i == lengths.len() - 1 {
                let p = ring[i];
                let q = ring[(i + 1) % ring.len()];
                let t = if l > 0.0 { (s / l).min(1.0) } else { 0.0 };
                return Point::new(p.x + (q.x - p.x) * t, p.y + (q.y - p.y) * t);
            }
            s -= l;
        }
        ring[0]
    };
    let start = RADIUS * (0.5 + 0.2 * gomath::sin(seed));
    let steps = (24.0_f64).max(total * (1.0 + OVERLAP) / SPACING) as i64;
    let mut pts = Vec::with_capacity(steps as usize + 1);
    for i in 0..=steps {
        let u = i as f64 / steps as f64;
        let p = at(start + u * (1.0 + OVERLAP) * total);
        let (dx, dy) = (p.x - cx, p.y - cy);
        let mut d = dist(dx, dy);
        if d == 0.0 {
            d = 1.0;
        }
        let off = (u - 0.5) * 6.0 + 1.2 * gomath::sin(u * 19.0 + seed);
        pts.push(Point::new(p.x + dx / d * off, p.y + dy / d * off));
    }
    simplify(&pts)
}

fn caption_box(a: &TargetAnnotation, ink: ((i64, i64), (i64, i64))) -> Option<geo::Box> {
    if a.label.is_empty() || a.label_width <= 0 || a.label_height <= 0 {
        return None;
    }
    let w = a.label_width as f64;
    let h = a.label_height as f64;
    let (mut cx, mut top) = (
        (ink.0.0 + ink.1.0) as f64 / 2.0,
        ink.1.1 as f64 + CAPTION_GAP,
    );
    if let Some(anchor) = &a.anchor {
        cx = anchor.x as f64;
        top = anchor.y as f64;
    }
    Some(geo::Box::new(
        Point::new((cx - w / 2.0).round(), top.round()),
        w,
        h,
    ))
}

fn opacity_text(opacity: f64) -> String {
    format_float((opacity * 1000.0 + 0.5) as i64 as f64 / 1000.0)
}

fn polyline_data(points: &[Point]) -> String {
    let mut d = String::new();
    for (i, p) in points.iter().enumerate() {
        d.push(if i == 0 { 'M' } else { 'L' });
        d.push_str(&format_float(p.x));
        d.push(' ');
        d.push_str(&format_float(p.y));
    }
    d
}

fn draw_text(
    buf: &mut String,
    markdown: &mut MarkdownRenderer,
    text: &str,
    font_size: i64,
    rect: &geo::Box,
    paint: &str,
    opacity: f64,
    defined: &mut BTreeSet<String>,
) -> Result<(), String> {
    let layout = markdown.layout(text, "", font_size)?;
    let x = rect.top_left.x + (rect.width - layout.width as f64) / 2.0;
    let y = rect.top_left.y + (rect.height - layout.height as f64) / 2.0;
    let rendered = markdown.render(
        &layout,
        x,
        y,
        layout.width,
        layout.height,
        paint,
        "",
        false,
        false,
        None,
        defined,
    );
    if opacity < 1.0 {
        buf.push_str(&format!(r#"<g opacity="{}">"#, opacity_text(opacity)));
        buf.push_str(&rendered);
        buf.push_str("</g>");
    } else {
        buf.push_str(&rendered);
    }
    Ok(())
}

/// d2svg.drawAnnotations. Marks, then the leaving caption, then the caption.
pub(crate) fn draw_annotations(
    buf: &mut String,
    diagram: &TargetDiagram,
    inline_theme: Option<&Theme>,
    defined: &mut BTreeSet<String>,
    markdown: &mut MarkdownRenderer,
) -> Result<(), String> {
    for mark in annotation_marks(diagram, true) {
        if mark.strokes.is_empty() && (mark.label_box.is_none() || mark.label_opacity <= 0.0) {
            continue;
        }
        buf.push_str(r#"<g class="annotation">"#);
        let translucent = !mark.strokes.is_empty() && mark.opacity < 1.0;
        if translucent {
            buf.push_str(&format!(
                r#"<g style="opacity:{}">"#,
                opacity_text(mark.opacity)
            ));
        }
        let linecap = if mark.flat { "butt" } else { "round" };
        for stroke in &mark.strokes {
            if stroke.is_empty() {
                continue;
            }
            let mut el = ThemableElement::new("path", inline_theme);
            el.d = polyline_data(stroke);
            el.fill = "none".to_owned();
            el.stroke = mark.paint.clone();
            el.style = format!(
                "stroke-width:{};stroke-linecap:{linecap};stroke-linejoin:round",
                format_float(mark.width)
            );
            buf.push_str(&el.render());
        }
        if translucent {
            buf.push_str("</g>");
        }
        if let Some(label_box) = mark.label_box.as_ref().filter(|_| mark.label_opacity > 0.0) {
            draw_text(
                buf,
                markdown,
                &mark.label,
                NOTE_FONT_SIZE,
                label_box,
                &mark.note_paint,
                mark.label_opacity,
                defined,
            )?;
        }
        buf.push_str("</g>");
    }

    let ink = ink_extent(diagram);
    for caption in [
        diagram.root.leaving_annotation.as_ref(),
        diagram.root.annotation.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(rect) = caption_box(caption, ink) else {
            continue;
        };
        let opacity = caption_opacity(caption);
        if opacity <= 0.0 {
            continue;
        }
        buf.push_str(r#"<g class="annotation caption">"#);
        draw_text(
            buf,
            markdown,
            &caption.label,
            CAPTION_FONT_SIZE,
            &rect,
            &caption_paint(caption),
            opacity,
            defined,
        )?;
        buf.push_str("</g>");
    }
    Ok(())
}

fn ink_extent(diagram: &TargetDiagram) -> ((i64, i64), (i64, i64)) {
    // CaptionBox sits under InkBoundingBox, which excludes the caption itself.
    diagram.ink_bounds().unwrap_or(((0, 0), (0, 0)))
}

pub(crate) fn union_mark_bounds(
    diagram: &TargetDiagram,
    x1: &mut i64,
    y1: &mut i64,
    x2: &mut i64,
    y2: &mut i64,
) {
    for mark in annotation_marks(diagram, false) {
        if let Some((mx1, my1, mx2, my2)) = bounds_of(&mark.strokes, mark.width) {
            *x1 = (*x1).min(mx1.floor() as i64);
            *y1 = (*y1).min(my1.floor() as i64);
            *x2 = (*x2).max(mx2.ceil() as i64);
            *y2 = (*y2).max(my2.ceil() as i64);
        }
        if let Some(rect) = mark.label_box {
            *x1 = (*x1).min(rect.top_left.x.floor() as i64);
            *y1 = (*y1).min(rect.top_left.y.floor() as i64);
            *x2 = (*x2).max((rect.top_left.x + rect.width).ceil() as i64);
            *y2 = (*y2).max((rect.top_left.y + rect.height).ceil() as i64);
        }
    }
}

pub(crate) fn union_caption_bounds(
    diagram: &TargetDiagram,
    ink: ((i64, i64), (i64, i64)),
    x1: &mut i64,
    y1: &mut i64,
    x2: &mut i64,
    y2: &mut i64,
) {
    for caption in [
        diagram.root.leaving_annotation.as_ref(),
        diagram.root.annotation.as_ref(),
    ]
    .into_iter()
    .flatten()
    {
        let Some(rect) = caption_box(caption, ink) else {
            continue;
        };
        *x1 = (*x1).min(rect.top_left.x.floor() as i64);
        *y1 = (*y1).min(rect.top_left.y.floor() as i64);
        *x2 = (*x2).max((rect.top_left.x + rect.width).ceil() as i64);
        *y2 = (*y2).max((rect.top_left.y + rect.height).ceil() as i64);
    }
}

pub(crate) fn playback_artwork(diagram: &TargetDiagram) -> PlaybackAnnotations {
    let ink = ink_extent(diagram);
    let [mut left, mut top, mut right, mut bottom] =
        diagram
            .canvas
            .as_ref()
            .map_or([i64::MAX, i64::MAX, i64::MIN, i64::MIN], |canvas| {
                [
                    canvas.x,
                    canvas.y,
                    canvas.x + canvas.width,
                    canvas.y + canvas.height,
                ]
            });
    union_mark_bounds(diagram, &mut left, &mut top, &mut right, &mut bottom);
    union_caption_bounds(diagram, ink, &mut left, &mut top, &mut right, &mut bottom);

    let text = |label, rect: geo::Box, paint, opacity, font_size| PlaybackAnnotationText {
        label,
        bounds: [rect.top_left.x, rect.top_left.y, rect.width, rect.height],
        paint,
        opacity,
        font_size,
    };
    let marks = annotation_marks(diagram, true)
        .into_iter()
        .filter_map(|mark| {
            let note = mark
                .label_box
                .filter(|_| mark.label_opacity > 0.0)
                .map(|box_| {
                    text(
                        mark.label,
                        box_,
                        mark.note_paint,
                        mark.label_opacity,
                        NOTE_FONT_SIZE,
                    )
                });
            if mark.strokes.is_empty() && note.is_none() {
                return None;
            }
            let strokes = mark
                .strokes
                .into_iter()
                .map(|stroke| stroke.into_iter().map(|p| [p.x, p.y]).collect())
                .collect();
            Some(PlaybackMark {
                id: mark.id,
                strokes,
                paint: mark.paint,
                width: mark.width,
                opacity: mark.opacity,
                flat: mark.flat,
                note,
            })
        })
        .collect();
    let captions = [
        diagram.root.leaving_annotation.as_ref(),
        diagram.root.annotation.as_ref(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|caption| {
        let box_ = caption_box(caption, ink)?;
        let opacity = caption_opacity(caption);
        (opacity > 0.0).then(|| {
            text(
                caption.label.clone(),
                box_,
                caption_paint(caption),
                opacity,
                CAPTION_FONT_SIZE,
            )
        })
    })
    .collect();
    PlaybackAnnotations {
        bounds: (left <= right && top <= bottom).then_some([left, top, right, bottom]),
        marks,
        captions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn shape(id: &str, x: i64, annotation: serde_json::Value) -> serde_json::Value {
        json!({
            "id": id,
            "type": "rectangle",
            "pos": {"x": x, "y": 0},
            "width": 100,
            "height": 60,
            "opacity": 1,
            "strokeWidth": 2,
            "fill": "#fff",
            "stroke": "#000",
            "annotation": annotation
        })
    }

    fn diagram(extra: serde_json::Value) -> TargetDiagram {
        let mut value = json!({
            "shapes": [
                shape("a", 0, json!({"shape": "circle", "label": "**late**", "labelWidth": 30, "labelHeight": 21})),
                shape("b", 300, json!({"shape": "cross", "stroke": "#0000ff"}))
            ],
            "connections": [{
                "id": "(a -> b)[0]",
                "src": "a",
                "dst": "b",
                "srcArrow": "none",
                "dstArrow": "none",
                "opacity": 1,
                "strokeWidth": 2,
                "borderRadius": 10,
                "stroke": "#000",
                "route": [{"x": 100, "y": 30}, {"x": 300, "y": 30}],
                "annotation": {"shape": "trace"}
            }],
            "root": {"annotation": {"label": "A caption.", "labelWidth": 110, "labelHeight": 31}}
        });
        if let serde_json::Value::Object(extra) = extra {
            for (k, v) in extra {
                value[k] = v;
            }
        }
        serde_json::from_value(value).unwrap()
    }

    fn painted(diagram: &TargetDiagram) -> String {
        let bytes =
            super::super::render::render(diagram, &super::super::render::RenderOpts::default())
                .unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn render_annotations_match_the_release_contract() {
        let board = diagram(json!({}));
        let svg = painted(&board);
        assert_eq!(svg.matches(r#"<g class="annotation">"#).count(), 3, "{svg}");
        assert_eq!(svg.matches(r#"<g class="annotation caption">"#).count(), 1);
        let shape_at = svg.rfind(r#"class="shape""#).unwrap_or(0);
        let mark_at = svg.find(r#"<g class="annotation">"#).unwrap();
        assert!(shape_at < mark_at, "a shape is painted over an annotation");
        let strokes: usize = svg
            .split(r#"<g class="annotation">"#)
            .skip(1)
            .map(|part| {
                part.split("</g>")
                    .next()
                    .unwrap_or(part)
                    .matches("<path")
                    .count()
            })
            .sum();
        assert_eq!(strokes, 4, "got {strokes} pen strokes, want 4");
        for want in [
            DEFAULT_STROKE,
            "#0000ff",
            "late",
            "A caption.",
            "opacity:0.38",
        ] {
            assert!(svg.contains(want), "output is missing {want}");
        }
        assert!(
            !svg.contains("**late**"),
            "note was not rendered as Markdown"
        );

        let mut bare = diagram(json!({}));
        for shape in bare.shapes.as_deref_mut().unwrap() {
            shape.annotation = None;
        }
        bare.connections.as_deref_mut().unwrap()[0].annotation = None;
        bare.root.annotation = None;
        let bare = painted(&bare);
        assert!(!bare.contains("annotation"));
        let height = |svg: &str| {
            let start = svg.find(r#"class=""#).unwrap();
            let slice = &svg[start..];
            let height = slice.split("height=\"").nth(1).unwrap();
            height.split('"').next().unwrap().parse::<i64>().unwrap()
        };
        assert!(
            height(&svg) > height(&bare),
            "annotated board is not taller"
        );
    }

    #[test]
    fn partly_drawn_ring_keeps_the_viewport_and_holds_the_note() {
        let mut whole = diagram(json!({}));
        whole.shapes.as_deref_mut().unwrap()[1].annotation = None;
        whole.connections.as_deref_mut().unwrap()[0].annotation = None;
        let mut half = whole.clone();
        let mut none = whole.clone();
        half.shapes.as_deref_mut().unwrap()[0]
            .annotation
            .as_mut()
            .unwrap()
            .drawn = Some([crate::target::GoFloat(0.0), crate::target::GoFloat(0.5)]);
        none.shapes.as_deref_mut().unwrap()[0]
            .annotation
            .as_mut()
            .unwrap()
            .drawn = Some([crate::target::GoFloat(0.0), crate::target::GoFloat(0.0)]);
        let whole = painted(&whole);
        let half = painted(&half);
        let none = painted(&none);
        let ink = |svg: &str| {
            svg.match_indices("stroke-linecap:round")
                .map(|(at, _)| {
                    svg[..at]
                        .rfind("d=\"")
                        .map(|start| svg[start + 3..].find('"').unwrap_or(0))
                        .unwrap_or(0)
                })
                .sum::<usize>()
        };
        let whole_ink = ink(&whole);
        let half_ink = ink(&half);
        assert!(
            half_ink > 0 && half_ink < whole_ink,
            "half {half_ink} whole {whole_ink}"
        );
        assert!(whole.contains("late") && !half.contains("late"));
        assert!(!none.contains(r#"<g class="annotation">"#));
        let view = |svg: &str| {
            svg.split("viewBox=\"")
                .nth(1)
                .unwrap()
                .split('"')
                .next()
                .unwrap()
                .to_owned()
        };
        assert_eq!(view(&whole), view(&none));
    }

    #[test]
    fn authored_annotation_side_is_used_even_when_obstructed() {
        let mut obstacle = shape("b", 0, serde_json::Value::Null);
        obstacle["pos"]["y"] = json!(62);
        let board = diagram(json!({
            "shapes": [shape("a", 0, json!({
                "shape": "cross", "position": "bottom-center", "label": "note",
                "labelWidth": 40, "labelHeight": 20
            })), obstacle],
            "connections": []
        }));
        let marks = annotation_marks(&board, false);
        let note = marks[0].label_box.unwrap();
        assert!(note.top_left.y > 60.0);
    }

    #[test]
    fn every_mark_kind_emits_ink() {
        for kind in ["box", "underline", "brace", "highlight", "arrow", "lasso"] {
            let board = serde_json::from_value::<TargetDiagram>(json!({
                "shapes": [shape("a", 0, json!({"shape": kind, "label": "note", "labelWidth": 40, "labelHeight": 20}))],
                "root": {}
            }))
            .unwrap();
            let svg = painted(&board);
            assert!(
                svg.contains(r#"<g class="annotation">"#) && svg.contains("stroke-linecap:"),
                "{kind} produced no ink:\n{svg}"
            );
        }
    }

    #[test]
    fn three_dee_and_multiple_marks_enclose_the_painted_shape() {
        // d2renderers/d2svg/annotation_test.go TestRenderAnnotationsOn3DMultipleAndC4Person
        let cases = [
            (
                "3d rectangle",
                json!({"3d": true}),
                100.0,
                185.0,
                275.0,
                270.0,
            ),
            (
                "3d hexagon",
                json!({"type": "hexagon", "3d": true}),
                100.0,
                192.5,
                275.0,
                270.0,
            ),
            (
                "multiple",
                json!({"multiple": true}),
                100.0,
                190.0,
                270.0,
                270.0,
            ),
            (
                "c4-person",
                json!({"type": "c4-person", "width": 120, "height": 120}),
                100.0,
                200.0,
                220.0,
                320.0,
            ),
            (
                "multiple c4-person",
                json!({"type": "c4-person", "width": 120, "height": 120, "multiple": true}),
                100.0,
                190.0,
                230.0,
                320.0,
            ),
        ];
        for (name, extra, want_left, want_top, want_right, want_bottom) in cases {
            for kind in ["box", "circle"] {
                let mut shape = json!({
                    "id": "a",
                    "type": "rectangle",
                    "pos": {"x": 100, "y": 200},
                    "width": 160,
                    "height": 70,
                    "opacity": 1,
                    "strokeWidth": 2,
                    "fill": "#fff",
                    "stroke": "#000",
                    "annotation": {"shape": kind}
                });
                if let (serde_json::Value::Object(shape), serde_json::Value::Object(extra)) =
                    (&mut shape, &extra)
                {
                    for (k, v) in extra {
                        shape.insert(k.clone(), v.clone());
                    }
                }
                let board = serde_json::from_value::<TargetDiagram>(json!({
                    "shapes": [shape],
                    "root": {}
                }))
                .unwrap();
                let svg = painted(&board);
                let group = svg.split(r#"<g class="annotation">"#).nth(1).unwrap_or("");
                let path = group
                    .split("d=\"")
                    .nth(1)
                    .unwrap_or("")
                    .split('"')
                    .next()
                    .unwrap_or("");
                let mut min_x = f64::MAX;
                let mut min_y = f64::MAX;
                let mut max_x = f64::MIN;
                let mut max_y = f64::MIN;
                let mut nums = path
                    .split(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
                    .filter(|token| !token.is_empty() && *token != "-" && *token != ".");
                while let (Some(x), Some(y)) = (nums.next(), nums.next()) {
                    let (Ok(x), Ok(y)) = (x.parse::<f64>(), y.parse::<f64>()) else {
                        continue;
                    };
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                assert!(
                    min_x < want_left
                        && min_y < want_top
                        && max_x > want_right
                        && max_y > want_bottom,
                    "{name}/{kind} bounds ({min_x},{min_y})-({max_x},{max_y}) do not enclose ({want_left},{want_top})-({want_right},{want_bottom})\n{path}"
                );
            }
        }
    }
}
