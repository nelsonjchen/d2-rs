// Port of d2target SharedShapeBorders, SharedBorderConnections, planRectRegions,
// planBorderRun, planContiguousRectRegions, and the d2svg residual painter.
// Covering wires own individual spans (`part < 0`). A shaft wholly inside the
// last rectangle border is border-owned: the connection stroke is hidden and
// the outline is not cut.

use std::collections::HashMap;

use d2_rs_core::stable_sort::StableSort;

use super::connection::{ConnectionPath, PathCommand};
use super::element::{ThemableElement, Theme, resolve_theme_color};
use super::geo::{self, Point};
use super::label::Position;
use super::markup::{self, attr, float_attr, literal_id, open_element};
use super::svgtext::{format_float, svg_id};
use crate::target::{TargetConnection, TargetShape};

#[derive(Clone, Debug)]
pub(crate) struct OutlineCmd {
    kind: u8,
    x: f64,
    y: f64,
}

#[derive(Clone, Debug)]
pub(crate) struct RectRegion {
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    outline: Vec<OutlineCmd>,
    dividers: Vec<(Point, Point)>,
}

#[derive(Clone, Debug)]
pub(crate) struct StrokePlan {
    pub(crate) hide: bool,
    pub(crate) region: Option<RectRegion>,
    /// `planBorderRun` residual for path index 0. `None` means this contour was not cut.
    pub(crate) residual: Option<ResidualBorder>,
    /// Residuals for path indexes above 0. Index 0 lives in `residual`.
    pub(crate) contours: Vec<Option<ResidualBorder>>,
}

/// d2target.ShapeBorder for one rect-family contour.
#[derive(Clone, Debug)]
pub(crate) struct ResidualBorder {
    path: Vec<BorderPathCmd>,
    cuts: Vec<BorderCut>,
}

#[derive(Clone, Copy, Debug)]
struct BorderPathCmd {
    kind: u8,
    c1: Point,
    c2: Point,
    end: Point,
}

#[derive(Clone, Copy, Debug)]
struct BorderCut {
    a: Point,
    b: Point,
    curved: bool,
}

pub(crate) struct Extent {
    z: i64,
    stroke: String,
    width: f64,
    classes: Vec<String>,
    axis: u8,
    at_bits: u64,
    lo: f64,
    hi: f64,
}

pub(crate) fn shape_border_plans(
    shapes: &[TargetShape],
    connections: &[TargetConnection],
    themes: &[Theme],
    wires: &[Vec<WireSegment>],
    edge_blocked: &[bool],
) -> (HashMap<String, StrokePlan>, Vec<bool>) {
    let mut out = HashMap::new();
    let none_owned = vec![false; connections.len()];
    if shapes.is_empty() || themes.is_empty() {
        return (out, none_owned);
    }
    let mut seen = HashMap::<&str, u32>::new();
    for shape in shapes {
        *seen.entry(shape.id.as_str()).or_insert(0) += 1;
    }
    let duplicate = seen;
    let mut order: Vec<usize> = (0..shapes.len()).collect();
    order.stable_sort_by(|&i, &j| {
        shapes[i]
            .z_index
            .cmp(&shapes[j].z_index)
            .then(shapes[i].level.cmp(&shapes[j].level))
    });
    let classified = classify_border_connections(shapes, connections, themes, wires, edge_blocked);
    let mut start = 0;
    while start < order.len() {
        let first = order[start];
        let shape = &shapes[first];
        let mut end = start + 1;
        if duplicate.get(shape.id.as_str()).copied().unwrap_or(0) <= 1
            && can_share_border(shape)
            && eligible_shape(shape, themes)
        {
            while end < order.len() {
                let next = &shapes[order[end]];
                if duplicate.get(next.id.as_str()).copied().unwrap_or(0) > 1
                    || !can_share_border(next)
                    || !eligible_shape(next, themes)
                    || shape.z_index != next.z_index
                    || border_ink(shape) != border_ink(next)
                    || shape.rendered_stroke_width() != next.rendered_stroke_width()
                    || !classes_eq(shape, next)
                {
                    break;
                }
                end += 1;
            }
            // Connections at this z follow the shapes. A later shape at the
            // same z breaks the paint run before those connections.
            let pass_wires = end == order.len() || shapes[order[end]].z_index != shape.z_index;
            let run_wires = if pass_wires {
                covering_commands(shape, connections, &classified.covering, wires)
            } else {
                Vec::new()
            };
            let extents = extents_from_segments(shape, &run_wires);
            if plan_rect_regions(
                &mut out,
                shapes,
                &order[start..end],
                (!extents.is_empty()).then_some(extents.as_slice()),
            ) {
                start = end;
                continue;
            }
            let slice = &order[start..end];
            if end - start > 1 || !run_wires.is_empty() || multipart_border(shape) {
                plan_border_run(&mut out, shapes, slice, &run_wires);
                plan_contiguous_rect_regions(&mut out, shapes, slice);
            }
        }
        start = end;
    }
    (out, classified.border_owned)
}

fn covering_disabled(shapes: &[TargetShape], connections: &[TargetConnection]) -> bool {
    shapes.iter().any(|shape| {
        shape.shape_type != "class"
            && shape.shape_type != "sql_table"
            && !shape.label.is_empty()
            && Position::from_string(shape.label_position_str()).is_border()
    }) || connections.iter().any(|connection| {
        connection.opacity.0 != 0.0 && (!connection.label.is_empty() || connection.icon.is_some())
    })
}
#[derive(Clone, Copy)]
pub(crate) struct WireSegment {
    from: Point,
    kind: u8,
    c1: Point,
    c2: Point,
    end: Point,
}

struct ClassifiedWires {
    covering: Vec<usize>,
    border_owned: Vec<bool>,
}

/// d2target.SharedBorderConnections. `edge_blocked` is the SVG crossing effect.
fn classify_border_connections(
    shapes: &[TargetShape],
    connections: &[TargetConnection],
    themes: &[Theme],
    wires: &[Vec<WireSegment>],
    edge_blocked: &[bool],
) -> ClassifiedWires {
    let mut border_owned = vec![false; connections.len()];
    if covering_disabled(shapes, connections) {
        return ClassifiedWires {
            covering: Vec::new(),
            border_owned,
        };
    }
    let mut last_at_z = HashMap::<i64, usize>::new();
    for (i, shape) in shapes.iter().enumerate() {
        if last_at_z
            .get(&shape.z_index)
            .is_some_and(|&last| shapes[last].level > shape.level)
        {
            continue;
        }
        last_at_z.insert(shape.z_index, i);
    }
    last_at_z.retain(|_, &mut i| {
        let shape = &shapes[i];
        can_share_border(shape)
            && strip_cell(shape)
            && shape.tooltip.is_empty()
            && shape.link.is_empty()
            && eligible_shape(shape, themes)
    });
    let mut first_at_z = HashMap::<i64, isize>::new();
    let mut covering = Vec::new();
    for (i, connection) in connections.iter().enumerate() {
        let z = connection.z_index;
        if first_at_z.get(&z).is_some_and(|&first| first < 0) {
            continue;
        }
        let seen = first_at_z.get(&z).copied();
        let paint_break = seen.is_some_and(|first| {
            first >= 0 && !same_connection_paint(connection, &connections[first as usize])
        });
        if !can_share_shaft(connection)
            || edge_blocked.get(i).copied().unwrap_or(false)
            || !shareable_connection(connection, themes)
            || paint_break
        {
            first_at_z.insert(z, -1);
            continue;
        }
        if seen.is_none() {
            first_at_z.insert(z, i as isize);
        }
        let segments = wires.get(i).map(Vec::as_slice).unwrap_or(&[]);
        if last_at_z
            .get(&z)
            .is_some_and(|&j| rect_contains_shaft(&shapes[j], connection, segments))
        {
            border_owned[i] = true;
        } else {
            covering.push(i);
        }
        if !solid_marker(&connection.src_arrow) || !solid_marker(&connection.dst_arrow) {
            last_at_z.remove(&z);
        }
    }
    ClassifiedWires {
        covering,
        border_owned,
    }
}

fn covering_commands(
    shape: &TargetShape,
    connections: &[TargetConnection],
    covering: &[usize],
    wires: &[Vec<WireSegment>],
) -> Vec<WireSegment> {
    let mut out = Vec::new();
    for &index in covering {
        let connection = &connections[index];
        if connection.z_index == shape.z_index && wire_matches_shape(connection, shape) {
            if let Some(segments) = wires.get(index) {
                out.extend(segments.iter().copied());
            }
        }
    }
    out
}

fn same_connection_paint(a: &TargetConnection, b: &TargetConnection) -> bool {
    a.stroke == b.stroke
        && a.rendered_stroke_width() == b.rendered_stroke_width()
        && a.classes.iter().eq(b.classes.iter())
}

fn wire_matches_shape(connection: &TargetConnection, shape: &TargetShape) -> bool {
    connection.stroke == border_ink(shape)
        && connection.rendered_stroke_width() == shape.rendered_stroke_width()
        && connection.classes.iter().eq(shape.classes.iter())
}

fn can_share_shaft(connection: &TargetConnection) -> bool {
    connection.opacity.0 == 1.0
        && connection.rendered_stroke_width() > 0.0
        && connection.stroke_dash.0 == 0.0
        && !connection.animated
        && connection.label.is_empty()
        && connection.src_label.is_none()
        && connection.dst_label.is_none()
        && connection.tooltip.is_empty()
        && connection.icon.is_none()
        && connection.motion_clip.is_none()
        && connection.motion_label.is_none()
        && connection.motion_tip.is_empty()
        && connection.motion_dash_offset.0 == 0.0
}

fn solid_marker(arrow: &str) -> bool {
    matches!(
        arrow,
        "none" | "arrow" | "triangle" | "line" | "filled-circle" | "filled-diamond" | "filled-box"
    )
}

fn shareable_connection(connection: &TargetConnection, themes: &[Theme]) -> bool {
    shareable_class_values(connection.classes.iter())
        && opaque_stroke_in(&connection.stroke, themes)
}

/// d2target.rectContainsShaft. `segments` are already arrowhead-adjusted.
fn rect_contains_shaft(
    shape: &TargetShape,
    connection: &TargetConnection,
    segments: &[WireSegment],
) -> bool {
    let route_len = connection.route.as_ref().map_or(0, |route| route.len());
    if route_len != 2
        || connection.is_curve
        || connection.stroke != shape.stroke
        || connection.rendered_stroke_width() != shape.rendered_stroke_width()
        || !connection.classes.iter().eq(shape.classes.iter())
    {
        return false;
    }
    let [segment] = segments else {
        return false;
    };
    if segment.kind != b'L' {
        return false;
    }
    let (a, b) = (segment.from, segment.end);
    let (x, y) = (shape.pos.x as f64, shape.pos.y as f64);
    let (right, bottom) = (x + shape.width as f64, y + shape.height as f64);
    let horizontal = a.y == b.y && (a.y == y || a.y == bottom);
    let vertical = a.x == b.x && (a.x == x || a.x == right);
    if horizontal {
        let (start, end) = (a.x.min(b.x), a.x.max(b.x));
        start >= x && end <= right
    } else if vertical {
        let (start, end) = (a.y.min(b.y), a.y.max(b.y));
        start >= y && end <= bottom
    } else {
        false
    }
}

pub(crate) fn collect_wire_segments<P: Fn(usize) -> Point>(
    path: &ConnectionPath<'_, P>,
    out: &mut Vec<WireSegment>,
) {
    let mut from = Point::default();
    let mut started = false;
    path.visit(path.adjustments(), |command| {
        match command {
            PathCommand::Move(point) => {
                from = point;
                started = true;
            }
            PathCommand::Line(end) => {
                if started {
                    out.push(WireSegment {
                        from,
                        kind: b'L',
                        c1: Point::default(),
                        c2: Point::default(),
                        end,
                    });
                }
                from = end;
            }
            PathCommand::Cubic(c1, c2, end) => {
                if started {
                    out.push(WireSegment {
                        from,
                        kind: b'C',
                        c1,
                        c2,
                        end,
                    });
                }
                from = end;
            }
            PathCommand::SmoothCubic(c2, end) => {
                // Go's S command stores the line end as Control1.
                if started {
                    out.push(WireSegment {
                        from,
                        kind: b'S',
                        c1: from,
                        c2,
                        end,
                    });
                }
                from = end;
            }
        }
        true
    });
}

fn extents_from_segments(shape: &TargetShape, segments: &[WireSegment]) -> Vec<Extent> {
    let mut extents = Vec::new();
    let classes: Vec<String> = shape.classes.iter().cloned().collect();
    let stroke = border_ink(shape).to_owned();
    let width = shape.rendered_stroke_width();
    for segment in segments {
        let controls = (segment.kind != b'L').then_some((segment.c1, segment.c2));
        push_extent(
            &mut extents,
            shape.z_index,
            &stroke,
            width,
            &classes,
            segment.from,
            segment.end,
            controls,
        );
    }
    extents
}

fn push_extent(
    extents: &mut Vec<Extent>,
    z: i64,
    stroke: &str,
    width: f64,
    classes: &[String],
    from: Point,
    end: Point,
    controls: Option<(Point, Point)>,
) {
    let curve = controls.is_some();
    let (axis, at, lo, hi) =
        if from.y == end.y && controls.is_none_or(|(a, b)| a.y == from.y && b.y == from.y) {
            let (mut lo, mut hi) = (from.x.min(end.x), from.x.max(end.x));
            if let Some((a, b)) = controls.filter(|_| curve) {
                lo = lo.min(a.x).min(b.x);
                hi = hi.max(a.x).max(b.x);
            }
            (b'h', from.y, lo, hi)
        } else if from.x == end.x && controls.is_none_or(|(a, b)| a.x == from.x && b.x == from.x) {
            let (mut lo, mut hi) = (from.y.min(end.y), from.y.max(end.y));
            if let Some((a, b)) = controls.filter(|_| curve) {
                lo = lo.min(a.y).min(b.y);
                hi = hi.max(a.y).max(b.y);
            }
            (b'v', from.x, lo, hi)
        } else {
            return;
        };
    if let Some(previous) = extents.iter_mut().find(|extent| {
        extent.z == z
            && extent.stroke == stroke
            && extent.width == width
            && extent.classes == classes
            && extent.axis == axis
            && extent.at_bits == at.to_bits()
    }) {
        previous.lo = previous.lo.min(lo);
        previous.hi = previous.hi.max(hi);
        return;
    }
    extents.push(Extent {
        z,
        stroke: stroke.to_owned(),
        width,
        classes: classes.to_vec(),
        axis,
        at_bits: at.to_bits(),
        lo,
        hi,
    });
}

fn overlaps(extents: &[Extent], shape: &TargetShape, axis: u8, at: i64, lo: i64, hi: i64) -> bool {
    let at = at as f64;
    let (lo, hi) = (lo as f64, hi as f64);
    extents.iter().any(|extent| {
        extent.z == shape.z_index
            && extent.stroke == border_ink(shape)
            && extent.width == shape.rendered_stroke_width()
            && extent.classes.iter().eq(shape.classes.iter())
            && extent.axis == axis
            && extent.at_bits == at.to_bits()
            && hi.min(extent.hi) > lo.max(extent.lo)
    })
}

fn border_ink(shape: &TargetShape) -> &str {
    if shape.shape_type == "class" || shape.shape_type == "sql_table" {
        &shape.fill
    } else {
        &shape.stroke
    }
}

fn classes_eq(a: &TargetShape, b: &TargetShape) -> bool {
    a.classes.iter().eq(b.classes.iter())
}

fn can_share_border(shape: &TargetShape) -> bool {
    if shape.opacity.0 != 1.0
        || shape.rendered_stroke_width() <= 0.0
        || shape.width <= 0
        || shape.height <= 0
        || shape.stroke_dash.0 != 0.0
        || shape.animated
        || shape.multiple
        || shape.double_border
        || shape.shadow
        || shape.three_dee
        || shape.blend
        || shape.sketch_fill_transition.is_some()
        || shape.motion_scale.0 != 0.0
        || shape.motion_clip.is_some()
        || shape.motion_label_top_left.is_some()
        || shape.motion_label_box.is_some()
        || shape.row_reveal.is_some()
        || shape.outline_progress.is_some()
        || (!shape.label.is_empty()
            && Position::from_string(shape.label_position_str()).is_border())
    {
        return false;
    }
    if matches!(shape.shape_type.as_str(), "text" | "code" | "image") {
        return false;
    }
    let ink = border_ink(shape);
    super::color::is_theme_color(ink) || is_opaque_literal(ink)
}

fn eligible_shape(shape: &TargetShape, themes: &[Theme]) -> bool {
    shape.shape_type != "square"
        && shape.shape_type != "circle"
        && shareable_classes(shape)
        && opaque_stroke_in(border_ink(shape), themes)
}

fn shareable_classes(shape: &TargetShape) -> bool {
    shareable_class_values(shape.classes.iter())
}

fn shareable_class_values<'a>(classes: impl IntoIterator<Item = &'a String>) -> bool {
    for value in classes {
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
            ) || is_theme_class(class)
                || class.starts_with("sketch-overlay-")
            {
                return false;
            }
        }
    }
    true
}

fn is_theme_class(class: &str) -> bool {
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

fn is_opaque_literal(raw: &str) -> bool {
    d2_rs_math::svg_color::parse(raw).is_some_and(|parsed| parsed[3] == 1.0)
}

fn opaque_stroke_in(stroke: &str, themes: &[Theme]) -> bool {
    if !super::color::is_theme_color(stroke) {
        return is_opaque_literal(stroke);
    }
    !themes.is_empty()
        && themes
            .iter()
            .all(|theme| is_opaque_literal(resolve_theme_color(theme, stroke)))
}

fn strip_cell(shape: &TargetShape) -> bool {
    if shape.shape_type != "rectangle"
        && shape.shape_type != "square"
        && !shape.shape_type.is_empty()
    {
        return false;
    }
    let pattern = shape.fill_pattern_str();
    if shape.border_radius != 0
        || shape.icon.is_some()
        || (!pattern.is_empty() && pattern != "none")
    {
        return false;
    }
    if shape.label.is_empty() {
        return true;
    }
    let position = Position::from_string(shape.label_position_str());
    if shape.label_width <= 0
        || shape.label_height <= 0
        || !shape.language.is_empty()
        || position.is_outside()
        || position.is_border()
    {
        return false;
    }
    let bounds = geo::Box::new(shape.top_left(), shape.width as f64, shape.height as f64);
    let label = shape.label_top_left(position, &bounds);
    let pad = shape.rendered_stroke_width() / 2.0 + 1.0;
    label.x - pad >= bounds.top_left.x
        && label.y - pad >= bounds.top_left.y
        && label.x + shape.label_width as f64 + pad <= bounds.top_left.x + bounds.width
        && label.y + shape.label_height as f64 + pad <= bounds.top_left.y + bounds.height
}

#[derive(Clone, Copy)]
struct TileEvent {
    at: i64,
    pos: i64,
    cell: usize,
    vertical: bool,
    positive: bool,
    end: bool,
}

#[derive(Clone, Copy)]
struct TileSegment {
    from_x: i64,
    from_y: i64,
    to_x: i64,
    to_y: i64,
    cell: usize,
    divider: bool,
}

#[derive(Clone, Copy)]
struct TileBounds {
    left: i64,
    top: i64,
    right: i64,
    bottom: i64,
}

impl TileBounds {
    fn union(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            top: self.top.min(other.top),
            right: self.right.max(other.right),
            bottom: self.bottom.max(other.bottom),
        }
    }
}

struct TileCounts(Vec<i32>);

impl TileCounts {
    fn new(len: usize) -> Self {
        Self(vec![0; len])
    }

    fn add(&mut self, mut index: i32, change: i32) {
        index += 1;
        while (index as usize) < self.0.len() {
            self.0[index as usize] += change;
            index += index.isolate_lowest_one();
        }
    }

    fn before(&self, mut index: i32) -> i32 {
        let mut n = 0;
        while index > 0 {
            n += self.0[index as usize];
            index -= index.isolate_lowest_one();
        }
        n
    }
}

fn plan_rect_regions(
    out: &mut HashMap<String, StrokePlan>,
    shapes: &[TargetShape],
    run: &[usize],
    extents: Option<&[Extent]>,
) -> bool {
    if run.len() < 2 {
        return false;
    }
    let mut events = Vec::with_capacity(8 * run.len());
    let mut bounds = vec![
        TileBounds {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        run.len()
    ];
    for (j, &index) in run.iter().enumerate() {
        let shape = &shapes[index];
        if shape.level != shapes[run[0]].level || !strip_cell(shape) {
            return false;
        }
        let (x, y) = (shape.pos.x, shape.pos.y);
        let (right, bottom) = (x + shape.width, y + shape.height);
        if right <= x || bottom <= y {
            return false;
        }
        if let Some(extents) = extents {
            if overlaps(extents, shape, b'h', y, x, right)
                || overlaps(extents, shape, b'h', bottom, x, right)
                || overlaps(extents, shape, b'v', x, y, bottom)
                || overlaps(extents, shape, b'v', right, y, bottom)
            {
                return false;
            }
        }
        let mut side = |vertical, positive, at, lo, hi| {
            events.push(TileEvent {
                at,
                pos: lo,
                cell: j,
                vertical,
                positive,
                end: false,
            });
            events.push(TileEvent {
                at,
                pos: hi,
                cell: j,
                vertical,
                positive,
                end: true,
            });
        };
        side(false, true, y, x, right);
        side(false, false, bottom, x, right);
        side(true, false, x, y, bottom);
        side(true, true, right, y, bottom);
        bounds[j] = TileBounds {
            left: x,
            top: y,
            right,
            bottom,
        };
    }
    events.stable_sort_by(|a, b| {
        a.vertical
            .cmp(&b.vertical)
            .then(a.at.cmp(&b.at))
            .then(a.pos.cmp(&b.pos))
            .then_with(|| match (a.end, b.end) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            })
    });
    let mut parent: Vec<usize> = (0..run.len()).collect();
    let root = |parent: &mut [usize], mut index: usize| {
        while parent[index] != index {
            parent[index] = parent[parent[index]];
            index = parent[index];
        }
        index
    };
    let mut segments = Vec::new();
    let mut joined = false;
    let mut start = 0;
    while start < events.len() {
        let mut end = start + 1;
        let first = events[start];
        while end < events.len()
            && events[end].vertical == first.vertical
            && events[end].at == first.at
        {
            end += 1;
        }
        let mut active = [-1i32, -1];
        let mut prev = first.pos;
        let point = |pos: i64| {
            if first.vertical {
                (first.at, pos)
            } else {
                (pos, first.at)
            }
        };
        for event in &events[start..end] {
            if event.pos != prev && (active[0] >= 0 || active[1] >= 0) {
                let (mut from_x, mut from_y) = point(prev);
                let (mut to_x, mut to_y) = point(event.pos);
                let mut cell = active[1];
                if active[1] < 0 {
                    std::mem::swap(&mut from_x, &mut to_x);
                    std::mem::swap(&mut from_y, &mut to_y);
                    cell = active[0];
                }
                let mut segment = TileSegment {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                    cell: cell as usize,
                    divider: false,
                };
                if active[0] >= 0 && active[1] >= 0 {
                    let (a, b) = (
                        root(&mut parent, active[0] as usize),
                        root(&mut parent, active[1] as usize),
                    );
                    parent[a.max(b)] = a.min(b);
                    segment.divider = true;
                    joined = true;
                }
                segments.push(segment);
            }
            let index = usize::from(event.positive);
            if event.end {
                active[index] = -1;
            } else {
                if active[index] >= 0 {
                    return false;
                }
                active[index] = event.cell as i32;
            }
            prev = event.pos;
        }
        start = end;
    }
    if !joined {
        return true;
    }
    if tile_interiors_overlap(&bounds) {
        return false;
    }
    struct Region {
        bounds: TileBounds,
        cells: Vec<usize>,
        edges: Vec<TileSegment>,
        dividers: Vec<TileSegment>,
    }
    let mut regions: HashMap<usize, Region> = HashMap::new();
    for (j, bound) in bounds.iter().enumerate() {
        let key = root(&mut parent, j);
        let region = regions.entry(key).or_insert_with(|| Region {
            bounds: *bound,
            cells: Vec::new(),
            edges: Vec::new(),
            dividers: Vec::new(),
        });
        region.bounds = region.bounds.union(*bound);
        region.cells.push(j);
    }
    for segment in segments {
        let key = root(&mut parent, segment.cell);
        let region = regions.get_mut(&key).expect("segment cell has a region");
        if region.cells.len() < 2 {
            continue;
        }
        if segment.divider {
            region.dividers.push(segment);
        } else {
            region.edges.push(segment);
        }
    }
    let interleaved = regions.values().any(|region| {
        region.cells.last().copied().unwrap_or(0) - region.cells.first().copied().unwrap_or(0) + 1
            != region.cells.len()
    });
    if interleaved {
        let pad = (shapes[run[0]].rendered_stroke_width() / 2.0).ceil() as i64 + 1;
        let mut paint_bounds = Vec::new();
        for region in regions.values() {
            let bound = region.bounds;
            let expanded = TileBounds {
                left: bound.left - pad,
                top: bound.top - pad,
                right: bound.right + pad,
                bottom: bound.bottom + pad,
            };
            if expanded.left > bound.left
                || expanded.top > bound.top
                || expanded.right < bound.right
                || expanded.bottom < bound.bottom
            {
                return false;
            }
            paint_bounds.push(expanded);
        }
        if tile_interiors_overlap(&paint_bounds) {
            return false;
        }
    }
    let mut planned = Vec::new();
    for (key, region) in &regions {
        if region.cells.len() < 2 {
            continue;
        }
        let Some(rect) = tile_outline(&region.edges) else {
            return false;
        };
        let mut dividers = Vec::new();
        let mut index = 0;
        while index < region.dividers.len() {
            let mut segment = region.dividers[index];
            index += 1;
            let vertical = segment.from_x == segment.to_x;
            while index < region.dividers.len()
                && segment.to_x == region.dividers[index].from_x
                && segment.to_y == region.dividers[index].from_y
                && vertical == (region.dividers[index].from_x == region.dividers[index].to_x)
            {
                segment.to_x = region.dividers[index].to_x;
                segment.to_y = region.dividers[index].to_y;
                index += 1;
            }
            dividers.push((
                Point::new(segment.from_x as f64, segment.from_y as f64),
                Point::new(segment.to_x as f64, segment.to_y as f64),
            ));
        }
        planned.push((*key, rect, dividers, region.cells.clone()));
    }
    for (_key, mut rect, dividers, cells) in planned {
        rect.dividers = dividers;
        for &cell in &cells {
            out.insert(
                shapes[run[cell]].id.clone(),
                StrokePlan {
                    hide: true,
                    region: None,
                    residual: None,
                    contours: Vec::new(),
                },
            );
        }
        let last = cells[cells.len() - 1];
        out.insert(
            shapes[run[last]].id.clone(),
            StrokePlan {
                hide: true,
                region: Some(rect),
                residual: None,
                contours: Vec::new(),
            },
        );
    }
    true
}
/// d2target.planContiguousRectRegions. In a mixed run the sweep rejects, a
/// consecutive strip can still share its contour when every cut is the next
/// cell's full side and the last cell kept its border.
fn plan_contiguous_rect_regions(
    out: &mut HashMap<String, StrokePlan>,
    shapes: &[TargetShape],
    run: &[usize],
) {
    let mut start = 0;
    while start + 1 < run.len() {
        let mut end = start + 1;
        while end < run.len() {
            let earlier = &shapes[run[end - 1]];
            let later = &shapes[run[end]];
            let cuts = rect_cuts(out, &earlier.id);
            if cuts.len() != 1
                || earlier.level != later.level
                || !strip_cell(earlier)
                || !strip_cell(later)
                || !full_cell_side(earlier, later, cuts[0])
            {
                break;
            }
            end += 1;
        }
        if end - start > 1 && path_unset(out, &shapes[run[end - 1]].id) {
            plan_rect_regions(out, shapes, &run[start..end], None);
        }
        start = end;
    }
}

fn rect_cuts<'a>(out: &'a HashMap<String, StrokePlan>, id: &str) -> &'a [BorderCut] {
    out.get(id)
        .and_then(|plan| plan.residual.as_ref())
        .map(|border| border.cuts.as_slice())
        .unwrap_or(&[])
}

/// Go's nil path: this contour was not cut. An empty residual is non-nil.
fn path_unset(out: &HashMap<String, StrokePlan>, id: &str) -> bool {
    out.get(id)
        .and_then(|plan| plan.residual.as_ref())
        .is_none()
}

fn full_cell_side(a: &TargetShape, b: &TargetShape, cut: BorderCut) -> bool {
    let (x, y) = (a.pos.x, a.pos.y);
    let (right, bottom) = (x + a.width, y + a.height);
    if a.pos.y == b.pos.y && a.height == b.height && (right == b.pos.x || b.pos.x + b.width == x) {
        let seam = x.max(b.pos.x) as f64;
        return cut.a == Point::new(seam, y as f64) && cut.b == Point::new(seam, bottom as f64);
    }
    if a.pos.x == b.pos.x && a.width == b.width && (bottom == b.pos.y || b.pos.y + b.height == y) {
        let seam = y.max(b.pos.y) as f64;
        return cut.a == Point::new(x as f64, seam) && cut.b == Point::new(right as f64, seam);
    }
    false
}

fn tile_interiors_overlap(bounds: &[TileBounds]) -> bool {
    #[derive(Clone, Copy)]
    struct Event {
        x: i64,
        index: usize,
        close: bool,
    }
    let mut events = Vec::with_capacity(2 * bounds.len());
    let mut ys = Vec::with_capacity(2 * bounds.len());
    for (index, bound) in bounds.iter().enumerate() {
        events.push(Event {
            x: bound.left,
            index,
            close: false,
        });
        events.push(Event {
            x: bound.right,
            index,
            close: true,
        });
        ys.push(bound.top);
        ys.push(bound.bottom);
    }
    events.stable_sort_by(|a, b| {
        a.x.cmp(&b.x).then_with(|| match (a.close, b.close) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => std::cmp::Ordering::Equal,
        })
    });
    ys.sort();
    ys.dedup();
    let mut begins = TileCounts::new(ys.len() + 1);
    let mut ends = TileCounts::new(ys.len() + 1);
    for event in events {
        let bound = bounds[event.index];
        let lo = ys.partition_point(|&y| y < bound.top) as i32;
        let hi = ys.partition_point(|&y| y < bound.bottom) as i32;
        let mut change = -1;
        if !event.close {
            if begins.before(hi) > ends.before(lo + 1) {
                return true;
            }
            change = 1;
        }
        begins.add(lo, change);
        ends.add(hi, change);
    }
    false
}

fn tile_outline(edges: &[TileSegment]) -> Option<RectRegion> {
    if edges.is_empty() {
        return None;
    }
    let mut edges = edges.to_vec();
    edges.stable_sort_by(|a, b| a.from_y.cmp(&b.from_y).then(a.from_x.cmp(&b.from_x)));
    let mut next = HashMap::new();
    let (mut min_x, mut max_x) = (edges[0].from_x, edges[0].from_x);
    let (mut min_y, mut max_y) = (edges[0].from_y, edges[0].from_y);
    for segment in &edges {
        if next
            .insert(
                (segment.from_x, segment.from_y),
                (segment.to_x, segment.to_y),
            )
            .is_some()
        {
            return None;
        }
        min_x = min_x.min(segment.from_x);
        max_x = max_x.max(segment.from_x);
        min_y = min_y.min(segment.from_y);
        max_y = max_y.max(segment.from_y);
    }
    let width = max_x - min_x;
    let height = max_y - min_y;
    if width <= 0 || height <= 0 {
        return None;
    }
    let mut outline = Vec::new();
    for segment in &edges {
        if !next.contains_key(&(segment.from_x, segment.from_y)) {
            continue;
        }
        outline.push(OutlineCmd {
            kind: b'M',
            x: segment.from_x as f64,
            y: segment.from_y as f64,
        });
        let start = (segment.from_x, segment.from_y);
        let mut point = start;
        loop {
            let Some(next_point) = next.remove(&point) else {
                return None;
            };
            if next_point == start {
                break;
            }
            let Some(&after) = next.get(&next_point) else {
                return None;
            };
            if (point.0 == next_point.0) != (next_point.0 == after.0) {
                outline.push(OutlineCmd {
                    kind: b'L',
                    x: next_point.0 as f64,
                    y: next_point.1 as f64,
                });
            }
            point = next_point;
        }
        outline.push(OutlineCmd {
            kind: b'Z',
            x: 0.0,
            y: 0.0,
        });
    }
    if outline.len() == 5 {
        outline.clear();
    }
    Some(RectRegion {
        x: min_x,
        y: min_y,
        width,
        height,
        outline,
        dividers: Vec::new(),
    })
}

pub(crate) fn render_region(
    region: &RectRegion,
    stroke: &str,
    style: &str,
    classes: impl IntoIterator<Item = impl AsRef<str>>,
    theme: Option<&Theme>,
) -> String {
    let mut class = String::from("shared-border");
    for extra in classes {
        class.push(' ');
        class.push_str(extra.as_ref());
    }
    let mut out = format!(
        r#"<g class="{}" pointer-events="none" aria-hidden="true">"#,
        super::markup::escape_attribute(&class)
    );
    if region.outline.is_empty() {
        let mut frame = ThemableElement::new("rect", theme);
        frame.x = region.x as f64;
        frame.y = region.y as f64;
        frame.width = region.width as f64;
        frame.height = region.height as f64;
        frame.stroke = stroke.to_owned();
        frame.style = style.to_owned();
        frame.fill = "none".into();
        frame.class_name = "shape".into();
        out.push_str(&frame.render());
    } else {
        let mut frame = ThemableElement::new("path", theme);
        frame.d = outline_path(&region.outline);
        frame.stroke = stroke.to_owned();
        frame.style = style.to_owned();
        frame.fill = "none".into();
        frame.class_name = "shape".into();
        out.push_str(&frame.render());
    }
    for (from, to) in &region.dividers {
        let mut line = ThemableElement::new("line", theme);
        line.x1 = from.x;
        line.x2 = to.x;
        line.y1 = from.y;
        line.y2 = to.y;
        line.stroke = stroke.to_owned();
        line.style = style.to_owned();
        line.class_name = "shape".into();
        out.push_str(&line.render());
    }
    out.push_str("</g>");
    out
}

fn outline_path(commands: &[OutlineCmd]) -> String {
    let mut path = String::new();
    for (index, command) in commands.iter().enumerate() {
        if index > 0 {
            path.push(' ');
        }
        path.push(command.kind as char);
        if command.kind == b'Z' {
            continue;
        }
        path.push(' ');
        path.push_str(&format_float(command.x));
        path.push(' ');
        path.push_str(&format_float(command.y));
    }
    path
}

fn rect_family(shape: &TargetShape) -> bool {
    matches!(
        shape.shape_type.as_str(),
        "" | "rectangle" | "square" | "sequence_diagram" | "hierarchy" | "class" | "sql_table"
    )
}

#[derive(Clone, Copy)]
struct SegmentCmd {
    kind: u8,
    c1: Point,
    c2: Point,
    end: Point,
}

fn move_to(end: Point) -> SegmentCmd {
    SegmentCmd {
        kind: b'M',
        c1: Point::default(),
        c2: Point::default(),
        end,
    }
}

fn line_to(end: Point) -> SegmentCmd {
    SegmentCmd {
        kind: b'L',
        c1: Point::default(),
        c2: Point::default(),
        end,
    }
}

fn cubic_to(c1: Point, c2: Point, end: Point) -> SegmentCmd {
    SegmentCmd {
        kind: b'C',
        c1,
        c2,
        end,
    }
}

fn close_cmd() -> SegmentCmd {
    SegmentCmd {
        kind: b'Z',
        c1: Point::default(),
        c2: Point::default(),
        end: Point::default(),
    }
}

/// d2target.borderPaths for the rectangle family. Other shapes return None.
fn rect_border_path(shape: &TargetShape) -> Option<Vec<SegmentCmd>> {
    if !rect_family(shape) {
        return None;
    }
    let (x, y) = (shape.pos.x as f64, shape.pos.y as f64);
    let (w, h) = (shape.width as f64, shape.height as f64);
    let r = shape.border_radius as f64;
    if r > w.min(h) / 2.0 || r < 0.0 {
        return Some(Vec::new());
    }
    let p = |dx: f64, dy: f64| Point::new(x + dx, y + dy);
    if r == 0.0 {
        return Some(vec![
            move_to(p(0.0, 0.0)),
            line_to(p(w, 0.0)),
            line_to(p(w, h)),
            line_to(p(0.0, h)),
            close_cmd(),
        ]);
    }
    // Native rect corners use this quarter-circle cubic.
    let k = 0.5522847498307936 * r;
    Some(vec![
        move_to(p(r, 0.0)),
        line_to(p(w - r, 0.0)),
        cubic_to(p(w - r + k, 0.0), p(w, r - k), p(w, r)),
        line_to(p(w, h - r)),
        cubic_to(p(w, h - r + k), p(w - r + k, h), p(w - r, h)),
        line_to(p(r, h)),
        cubic_to(p(r - k, h), p(0.0, h - r + k), p(0.0, h - r)),
        line_to(p(0.0, r)),
        cubic_to(p(0.0, r - k), p(r - k, 0.0), p(r, 0.0)),
        close_cmd(),
    ])
}

struct BorderPiece {
    part: isize,
    from: Point,
    kind: u8,
    c1: Point,
    c2: Point,
    end: Point,
    /// None retains the original segment. Some is its visible coverage.
    visible: Option<Vec<(Point, Point)>>,
}

struct BorderPart {
    id: String,
    path_index: usize,
    start: usize,
    end: usize,
    closed: bool,
    rect: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct LineKey {
    axis: u8,
    at: u64,
}

fn axis_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

fn point_key(p: Point) -> (u64, u64) {
    (axis_bits(p.x), axis_bits(p.y))
}

fn line_coord(line: LineKey, p: Point) -> f64 {
    if line.axis == b'v' { p.y } else { p.x }
}

struct LineSpan {
    lo: Point,
    hi: Point,
    index: usize,
}

/// d2target.shaftLines.add for axis-aligned chords. A non-aligned cubic is a
/// curve, matching add's false return when controls leave the chord.
fn add_line(
    lines: &mut HashMap<LineKey, Vec<LineSpan>>,
    from: Point,
    kind: u8,
    c1: Point,
    c2: Point,
    end: Point,
    index: usize,
) -> bool {
    if from == end {
        return false;
    }
    let key = if from.x == end.x {
        LineKey {
            axis: b'v',
            at: axis_bits(from.x),
        }
    } else if from.y == end.y {
        LineKey {
            axis: b'h',
            at: axis_bits(from.y),
        }
    } else {
        return false;
    };
    let (mut lo, mut hi) = (from, end);
    if line_coord(key, lo) > line_coord(key, hi) {
        std::mem::swap(&mut lo, &mut hi);
    }
    if kind != b'L' {
        for p in [c1, c2] {
            if p == from || p == end {
                continue;
            }
            let on_line = match key.axis {
                b'v' => p.x == from.x,
                _ => p.y == from.y,
            };
            if !on_line
                || line_coord(key, p) < line_coord(key, lo)
                || line_coord(key, p) > line_coord(key, hi)
            {
                return false;
            }
        }
    }
    lines
        .entry(key)
        .or_default()
        .push(LineSpan { lo, hi, index });
    true
}

fn claim_free(next: &mut [usize], mut i: usize) -> usize {
    while next[i] != i {
        next[i] = next[next[i]];
        i = next[i];
    }
    i
}

/// d2target.assignBorderLine.
fn assign_border_line(
    line: LineKey,
    spans: &[LineSpan],
    pieces: &mut [BorderPiece],
    changed: &mut [bool],
) {
    if spans.len() < 2 {
        return;
    }
    let mut single = true;
    let mut disjoint = true;
    let mut end = line_coord(line, spans[0].hi);
    for span in &spans[1..] {
        single = single && pieces[span.index].part == pieces[spans[0].index].part;
        disjoint = disjoint && line_coord(line, span.lo) >= end;
        if !single && !disjoint {
            break;
        }
        end = line_coord(line, span.hi);
    }
    if single || disjoint {
        return;
    }
    let mut points = Vec::with_capacity(spans.len() * 2);
    for span in spans {
        points.push(span.lo);
        points.push(span.hi);
    }
    points.sort_by(|a, b| {
        line_coord(line, *a)
            .partial_cmp(&line_coord(line, *b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    points.dedup();
    let mut pos = HashMap::with_capacity(points.len());
    let mut next: Vec<usize> = (0..points.len()).collect();
    for (i, p) in points.iter().enumerate() {
        pos.insert(point_key(*p), i);
    }
    let mut end = spans.len();
    while end > 0 {
        let mut start = end - 1;
        let part = pieces[spans[start].index].part;
        while start > 0 && pieces[spans[start - 1].index].part == part {
            start -= 1;
        }
        // Wire spans claim intervals but have no residual of their own.
        if part >= 0 {
            for span in &spans[start..end] {
                let lo = pos[&point_key(span.lo)];
                let hi = pos[&point_key(span.hi)];
                let mut kept = Vec::new();
                let mut at = claim_free(&mut next, lo);
                while at < hi {
                    let begin = at;
                    while at < hi && next[at] == at {
                        at += 1;
                    }
                    kept.push((points[begin], points[at]));
                    at = claim_free(&mut next, at);
                }
                let full = kept.len() == 1 && kept[0].0 == span.lo && kept[0].1 == span.hi;
                if !full {
                    pieces[span.index].visible = Some(kept);
                    changed[part as usize] = true;
                }
            }
        }
        for span in &spans[start..end] {
            let hi = pos[&point_key(span.hi)];
            let mut at = claim_free(&mut next, pos[&point_key(span.lo)]);
            while at < hi {
                next[at] = at + 1;
                at = claim_free(&mut next, at);
            }
        }
        end = start;
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CurveKey {
    pts: [(u64, u64); 4],
    rect: bool,
}

fn cubic_key(a: Point, b: Point, c: Point, d: Point) -> [(u64, u64); 4] {
    let pk = point_key;
    if a.compare(&d) > 0 || (a == d && b.compare(&c) > 0) {
        [pk(d), pk(c), pk(b), pk(a)]
    } else {
        [pk(a), pk(b), pk(c), pk(d)]
    }
}

fn multipart_border(shape: &TargetShape) -> bool {
    matches!(
        shape.shape_type.as_str(),
        "page" | "cylinder" | "queue" | "c4-person"
    )
}

fn segment_from_command(cmd: super::svgpath::PathCommand) -> SegmentCmd {
    let kind = match cmd.kind {
        super::svgpath::PathCommandKind::Move => b'M',
        super::svgpath::PathCommandKind::Line => b'L',
        super::svgpath::PathCommandKind::Cubic => b'C',
        super::svgpath::PathCommandKind::Close => b'Z',
    };
    SegmentCmd {
        kind,
        c1: cmd.control1,
        c2: cmd.control2,
        end: cmd.end,
    }
}

/// d2target.borderPaths. The rectangle family uses the native corner cubic.
/// Every other shape uses its absolute path commands.
fn border_paths(shape: &TargetShape) -> Vec<(Vec<SegmentCmd>, bool)> {
    if rect_family(shape) {
        return match rect_border_path(shape) {
            Some(path) if !path.is_empty() => vec![(path, true)],
            _ => Vec::new(),
        };
    }
    let Some(paths) = shape.geometry().get_path_commands() else {
        return Vec::new();
    };
    paths
        .into_iter()
        .map(|path| (path.into_iter().map(segment_from_command).collect(), false))
        .collect()
}

fn hidden_stroke() -> StrokePlan {
    StrokePlan {
        hide: false,
        region: None,
        residual: Some(ResidualBorder {
            path: Vec::new(),
            cuts: Vec::new(),
        }),
        contours: Vec::new(),
    }
}

fn set_contour(
    out: &mut HashMap<String, StrokePlan>,
    id: String,
    path_index: usize,
    border: ResidualBorder,
) {
    let plan = out.entry(id).or_insert_with(|| StrokePlan {
        hide: false,
        region: None,
        residual: None,
        contours: Vec::new(),
    });
    if path_index == 0 {
        plan.residual = Some(border);
        return;
    }
    if plan.contours.len() <= path_index {
        plan.contours.resize(path_index + 1, None);
    }
    plan.contours[path_index] = Some(border);
}

/// d2target.planBorderRun. Covering wires are `part < 0` and claim intervals
/// without a residual. Identical ovals hide the earlier stroke.
fn plan_border_run(
    out: &mut HashMap<String, StrokePlan>,
    shapes: &[TargetShape],
    run: &[usize],
    wires: &[WireSegment],
) {
    let mut lines: HashMap<LineKey, Vec<LineSpan>> = HashMap::new();
    let mut pieces = Vec::new();
    let mut parts = Vec::new();
    let mut curves: HashMap<CurveKey, usize> = HashMap::new();
    let mut repeated: HashMap<usize, usize> = HashMap::new();
    let mut changed = Vec::new();
    let mut ovals: HashMap<(i64, i64, i64, i64), String> = HashMap::new();
    for &index in run {
        let shape = &shapes[index];
        if shape.shape_type == "oval" || shape.shape_type == "circle" {
            let key = (shape.pos.x, shape.pos.y, shape.width, shape.height);
            if let Some(previous) = ovals.insert(key, shape.id.clone()) {
                out.insert(previous, hidden_stroke());
            }
            continue;
        }
        for (path_index, (path, rect)) in border_paths(shape).into_iter().enumerate() {
            if path.len() < 2 || path[0].kind != b'M' {
                continue;
            }
            let part = parts.len() as isize;
            let begin = pieces.len();
            let start = path[0].end;
            let mut from = start;
            for cmd in &path[1..] {
                let mut cmd = *cmd;
                if cmd.kind == b'Z' {
                    cmd = line_to(start);
                }
                if from == cmd.end && (cmd.kind == b'L' || (cmd.c1 == from && cmd.c2 == from)) {
                    continue;
                }
                let idx = pieces.len();
                pieces.push(BorderPiece {
                    part,
                    from,
                    kind: cmd.kind,
                    c1: cmd.c1,
                    c2: cmd.c2,
                    end: cmd.end,
                    visible: None,
                });
                if !add_line(&mut lines, from, cmd.kind, cmd.c1, cmd.c2, cmd.end, idx)
                    && cmd.kind == b'C'
                {
                    let key = CurveKey {
                        pts: cubic_key(from, cmd.c1, cmd.c2, cmd.end),
                        rect,
                    };
                    if let Some(&old) = curves.get(&key) {
                        if pieces[old].part == part {
                            repeated.insert(idx, old);
                        } else {
                            let mut old = old;
                            loop {
                                pieces[old].visible = Some(Vec::new());
                                changed[pieces[old].part as usize] = true;
                                match repeated.get(&old).copied() {
                                    Some(previous) => old = previous,
                                    None => break,
                                }
                            }
                        }
                    }
                    curves.insert(key, idx);
                }
                from = cmd.end;
            }
            let closed = path.last().is_some_and(|cmd| cmd.kind == b'Z');
            parts.push(BorderPart {
                id: shape.id.clone(),
                path_index,
                start: begin,
                end: pieces.len(),
                closed,
                rect,
            });
            changed.push(false);
        }
    }
    for segment in wires {
        if add_line(
            &mut lines,
            segment.from,
            segment.kind,
            segment.c1,
            segment.c2,
            segment.end,
            pieces.len(),
        ) {
            pieces.push(BorderPiece {
                part: -1,
                from: Point::default(),
                kind: 0,
                c1: Point::default(),
                c2: Point::default(),
                end: Point::default(),
                visible: None,
            });
        }
    }
    let repeated_lines: Vec<(LineKey, Vec<LineSpan>)> = lines
        .into_iter()
        .filter(|(_, spans)| spans.len() >= 2)
        .collect();
    for (line, spans) in &repeated_lines {
        assign_border_line(*line, spans, &mut pieces, &mut changed);
    }
    for (i, part) in parts.iter().enumerate() {
        if !changed[i] {
            continue;
        }
        let segments = &pieces[part.start..part.end];
        let path = residual_border(segments, part.closed);
        let cuts = if part.rect && !path.is_empty() {
            rect_border_cuts(segments)
        } else {
            Vec::new()
        };
        set_contour(
            out,
            part.id.clone(),
            part.path_index,
            ResidualBorder { path, cuts },
        );
    }
}

/// d2target.residualBorder.
fn residual_border(pieces: &[BorderPiece], closed: bool) -> Vec<BorderPathCmd> {
    struct Kept {
        from: Point,
        cmd: BorderPathCmd,
    }
    let mut kept = Vec::new();
    for piece in pieces {
        let Some(visible) = &piece.visible else {
            kept.push(Kept {
                from: piece.from,
                cmd: BorderPathCmd {
                    kind: piece.kind,
                    c1: piece.c1,
                    c2: piece.c2,
                    end: piece.end,
                },
            });
            continue;
        };
        let backward = piece.from.x > piece.end.x
            || (piece.from.x == piece.end.x && piece.from.y > piece.end.y);
        for i in 0..visible.len() {
            let (mut lo, mut hi) = visible[i];
            if backward {
                (lo, hi) = visible[visible.len() - 1 - i];
                std::mem::swap(&mut lo, &mut hi);
            }
            kept.push(Kept {
                from: lo,
                cmd: BorderPathCmd {
                    kind: b'L',
                    c1: Point::default(),
                    c2: Point::default(),
                    end: hi,
                },
            });
        }
    }
    if kept.is_empty() {
        return Vec::new();
    }
    let mut start = 0;
    for i in 0..kept.len() {
        let prev = kept[(i + kept.len() - 1) % kept.len()].cmd.end;
        if closed && prev != kept[i].from {
            start = i;
            break;
        }
    }
    let mut out = Vec::new();
    let mut pen = None;
    for j in 0..kept.len() {
        let piece = &kept[(start + j) % kept.len()];
        if j == 0 || pen != Some(piece.from) {
            out.push(BorderPathCmd {
                kind: b'M',
                c1: Point::default(),
                c2: Point::default(),
                end: piece.from,
            });
        }
        out.push(piece.cmd);
        pen = Some(piece.cmd.end);
    }
    out
}

/// d2target.rectBorderCuts.
fn rect_border_cuts(pieces: &[BorderPiece]) -> Vec<BorderCut> {
    let mut cuts = Vec::new();
    for piece in pieces {
        let Some(visible) = &piece.visible else {
            continue;
        };
        if piece.kind == b'C' {
            cuts.push(BorderCut {
                a: piece.from,
                b: piece.end,
                curved: true,
            });
            continue;
        }
        let backward = piece.from.x > piece.end.x
            || (piece.from.x == piece.end.x && piece.from.y > piece.end.y);
        let (mut from, end) = if backward {
            (piece.end, piece.from)
        } else {
            (piece.from, piece.end)
        };
        for (lo, hi) in visible {
            if from != *lo {
                cuts.push(BorderCut {
                    a: from,
                    b: *lo,
                    curved: false,
                });
            }
            from = *hi;
        }
        if from != end {
            cuts.push(BorderCut {
                a: from,
                b: end,
                curved: false,
            });
        }
    }
    cuts
}

fn border_path_data(commands: &[BorderPathCmd]) -> String {
    let mut path = String::new();
    for (index, cmd) in commands.iter().enumerate() {
        if index > 0 {
            path.push(' ');
        }
        match cmd.kind {
            b'M' => path.push('M'),
            b'L' => path.push('L'),
            b'C' => {
                path.push('C');
                for p in [cmd.c1, cmd.c2] {
                    path.push(' ');
                    path.push_str(&format_float(p.x));
                    path.push(' ');
                    path.push_str(&format_float(p.y));
                }
            }
            b'Z' => {
                path.push('Z');
                continue;
            }
            _ => continue,
        }
        path.push(' ');
        path.push_str(&format_float(cmd.end.x));
        path.push(' ');
        path.push_str(&format_float(cmd.end.y));
    }
    path
}

fn empty_tag(name: &str, attributes: &[super::markup::Attribute]) -> String {
    format!("<{name}{}/>", markup::render_attributes(attributes))
}

fn bounds_attrs(x: f64, y: f64, right: f64, bottom: f64) -> Vec<super::markup::Attribute> {
    vec![
        float_attr("x", x),
        float_attr("y", y),
        float_attr("width", right - x),
        float_attr("height", bottom - y),
    ]
}

/// d2svg.cutRectBorder. Returns the mask element and sets the border mask.
fn cut_rect_border(
    border: &mut ThemableElement,
    shape: &TargetShape,
    scope: &str,
    cuts: &[BorderCut],
) -> String {
    let (x, y) = (border.x, border.y);
    let (right, bottom) = (x + border.width, y + border.height);
    let pad = shape.rendered_stroke_width() / 2.0 + 2.0;
    let id = literal_id(&format!("{scope}-border-{}", svg_id(&shape.id)));
    let mut attrs = bounds_attrs(x - pad, y - pad, right + pad, bottom + pad);
    attrs.push(attr("id", id.as_str()));
    attrs.push(attr("maskUnits", "userSpaceOnUse"));
    let mut out = open_element("mask", &attrs);
    let mut white = bounds_attrs(x - pad, y - pad, right + pad, bottom + pad);
    white.push(attr("fill", "white"));
    out.push_str(&empty_tag("rect", &white));
    for cut in cuts {
        let (a, b) = (cut.a, cut.b);
        let (mut x1, mut y1) = (a.x.min(b.x), a.y.min(b.y));
        let (mut x2, mut y2) = (a.x.max(b.x), a.y.max(b.y));
        if cut.curved {
            if x1 == x {
                x1 -= pad;
            }
            if x2 == right {
                x2 += pad;
            }
            if y1 == y {
                y1 -= pad;
            }
            if y2 == bottom {
                y2 += pad;
            }
            let mut hole = bounds_attrs(x1, y1, x2, y2);
            hole.push(attr("fill", "black"));
            out.push_str(&empty_tag("rect", &hole));
            continue;
        }
        let horizontal = a.y == b.y;
        let (lo, hi, axis, min_side, max_side) = if horizontal {
            (x1, x2, a.y, x, right)
        } else {
            (y1, y2, a.x, y, bottom)
        };
        let d = pad.min((hi - lo) / 2.0);
        let mut start = lo;
        let mut end = hi;
        if lo == min_side {
            start += d;
        }
        if hi == max_side {
            end -= d;
        }
        let points = |u: f64, v: f64| {
            let (u, v) = if horizontal { (u, v) } else { (v, u) };
            format!("{},{}", format_float(u), format_float(v))
        };
        let polygon = [
            points(lo, axis),
            points(start, axis - pad),
            points(end, axis - pad),
            points(hi, axis),
            points(end, axis + pad),
            points(start, axis + pad),
        ]
        .join(" ");
        out.push_str(&empty_tag(
            "polygon",
            &[attr("points", polygon), attr("fill", "black")],
        ));
    }
    out.push_str("</mask>");
    border.set_mask_id(&id);
    out
}

fn pattern_overlay<'a>(body: &ThemableElement<'a>) -> Option<ThemableElement<'a>> {
    let pattern = body.fill_pattern.to_ascii_lowercase();
    if pattern.is_empty() || pattern == "none" {
        return None;
    }
    let mut overlay = body.clone();
    overlay.fill.clear();
    overlay.stroke.clear();
    overlay.background_color.clear();
    overlay.color.clear();
    overlay.class_name = format!("{pattern}-overlay");
    overlay.fill_pattern.clear();
    Some(overlay)
}

/// d2svg.borderedShape. The fill keeps the original body; the residual stroke
/// follows it, then the pattern overlay.
pub(crate) fn paint_bordered_shape(
    body: &ThemableElement,
    residual: &ResidualBorder,
    shape: &TargetShape,
    scope: &str,
    theme: Option<&Theme>,
) -> String {
    let overlay = pattern_overlay(body);
    let mut fill = body.clone();
    fill.fill_pattern.clear();
    fill.add_attributes([attr("stroke-opacity", "0")]);
    let mut out = fill.render();
    if !residual.path.is_empty() {
        let thick = !residual.cuts.is_empty()
            && body.width.min(body.height) > shape.rendered_stroke_width() + 4.0;
        if thick {
            let mut border = body.clone();
            border.fill_pattern.clear();
            out.push_str(&cut_rect_border(&mut border, shape, scope, &residual.cuts));
            border.fill = "none".into();
            border.add_attributes([attr("pointer-events", "none")]);
            out.push_str(&border.render());
        } else {
            let mut border = ThemableElement::new("path", theme);
            border.d = border_path_data(&residual.path);
            border.stroke.clone_from(&body.stroke);
            border.style.clone_from(&body.style);
            border.fill = "none".into();
            border.add_attributes([attr("pointer-events", "none")]);
            out.push_str(&border.render());
        }
    }
    if let Some(overlay) = overlay {
        out.push_str(&overlay.render());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{Point, WireSegment, shape_border_plans};
    use crate::target::{GoFloat, HashIntPoint, HashPoint, TargetConnection, TargetShape};

    fn box_shape(id: &str, x: i64, y: i64, w: i64, h: i64) -> TargetShape {
        TargetShape {
            id: id.into(),
            shape_type: "rectangle".into(),
            pos: HashIntPoint { x, y },
            width: w,
            height: h,
            opacity: GoFloat(1.0),
            stroke_width: 1,
            fill: "white".into(),
            stroke: "#123456".into(),
            ..Default::default()
        }
    }

    fn shaft(x1: f64, y1: f64, x2: f64, y2: f64) -> (TargetConnection, WireSegment) {
        (
            TargetConnection {
                id: "wire".into(),
                src_arrow: "none".into(),
                dst_arrow: "none".into(),
                opacity: GoFloat(1.0),
                stroke_width: 1,
                stroke: "#123456".into(),
                route: Some(
                    vec![
                        Some(HashPoint {
                            x: GoFloat(x1),
                            y: GoFloat(y1),
                        }),
                        Some(HashPoint {
                            x: GoFloat(x2),
                            y: GoFloat(y2),
                        }),
                    ]
                    .into(),
                ),
                ..Default::default()
            },
            WireSegment {
                from: Point::new(x1, y1),
                kind: b'L',
                c1: Point::default(),
                c2: Point::default(),
                end: Point::new(x2, y2),
            },
        )
    }

    fn plan(
        shape: TargetShape,
        connection: TargetConnection,
        segment: WireSegment,
    ) -> (
        std::collections::HashMap<String, super::StrokePlan>,
        Vec<bool>,
    ) {
        shape_border_plans(
            &[shape],
            &[connection],
            &[super::Theme::find(0)],
            &[vec![segment]],
            &[false],
        )
    }

    #[test]
    fn covering_wire_owns_the_right_side() {
        let (connection, segment) = shaft(20.0, -3.0, 20.0, 15.0);
        let (plans, owned) = plan(box_shape("frame", 0, 0, 20, 12), connection, segment);
        assert!(!owned[0]);
        let path = &plans["frame"].residual.as_ref().unwrap().path;
        assert_eq!(path.len(), 4);
    }

    #[test]
    fn off_edge_wire_does_not_cover() {
        let off = f64::from_bits(20.0_f64.to_bits() + 1);
        let (connection, segment) = shaft(off, -3.0, off, 15.0);
        let (plans, _) = plan(box_shape("frame", 0, 0, 20, 12), connection, segment);
        assert!(plans.is_empty());
    }

    #[test]
    fn lower_z_wire_does_not_cover() {
        let (mut connection, segment) = shaft(20.0, -3.0, 20.0, 15.0);
        connection.z_index = -1;
        let (plans, owned) = plan(box_shape("frame", 0, 0, 20, 12), connection, segment);
        assert!(plans.is_empty());
        assert!(!owned[0]);
    }

    #[test]
    fn enclosed_shaft_is_border_owned() {
        let (connection, segment) = shaft(80.0, 0.0, 100.0, 0.0);
        let (plans, owned) = plan(box_shape("box", 0, 0, 100, 25), connection, segment);
        assert!(owned[0]);
        assert!(plans.is_empty());
    }

    #[test]
    fn hidden_shaft_keeps_markers() {
        let connection = TargetConnection {
            id: "wire".into(),
            src_arrow: "triangle".into(),
            dst_arrow: "triangle".into(),
            opacity: GoFloat(1.0),
            stroke_width: 2,
            stroke: "#000".into(),
            route: Some(
                vec![
                    Some(HashPoint {
                        x: GoFloat(0.0),
                        y: GoFloat(0.0),
                    }),
                    Some(HashPoint {
                        x: GoFloat(40.0),
                        y: GoFloat(0.0),
                    }),
                ]
                .into(),
            ),
            ..Default::default()
        };
        let mut out = String::new();
        let mut defined = std::collections::BTreeSet::new();
        let shapes = std::collections::HashMap::new();
        let theme = super::Theme::find(0);
        let mut markdown = super::super::markdown::MarkdownRenderer::new(None, None, Some(&theme));
        super::super::render::draw_connection(
            &mut out,
            "h",
            None,
            &connection,
            &mut defined,
            &shapes,
            false,
            Some(&theme),
            &mut markdown,
            true,
            true,
            true,
        )
        .unwrap();
        let marker_start = out.find("marker-start=").expect("marker kept");
        let marker_end = out.find("marker-end=").expect("marker kept");
        let mask = out.find("mask=").expect("board mask");
        let opacity = out.find("stroke-opacity=\"0\"").expect("hidden shaft");
        assert!(marker_start < marker_end);
        assert!(marker_end < mask);
        assert!(mask < opacity);
    }
}
