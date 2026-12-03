// SPDX-License-Identifier: MPL-2.0
//! Structural step transitions for boards that TALA continued or that keep
//! their geometry. Port of d2lib/board_easing.go, board_reveal.go,
//! board_transfer.go, board_outline.go, sequence_trace.go, sql_row_reveal.go
//! and planStructuralTransition (grid_steps.go).
//!
//! Multiply-adds follow the arm64 FMADDD/FMSUBD/FNMSUBD sites of the v0.10.0
//! d2lib disassembly through d2_rs_core's go_fmadd family. Go folds constant
//! expressions exactly before rounding, so those appear as literals.

use std::collections::{HashMap, HashSet};

use d2_rs_core::{go_fmadd, go_fmsub, go_fnmsub};
use d2_rs_math::gomath::hypot;

use super::super::d2svg::color::same_gradient_paint;
use super::super::d2svg::connection::{ConnectionPath, PathCommand};
use super::super::d2svg::geo::{self, go_max, go_min};
use super::super::d2svg::label::{self, Position};
use super::super::d2svg::target_methods::arrowhead_dimensions;
use super::super::{
    GoFloat, GoSlice, HashIntPoint, HashPoint, TargetConnection, TargetDiagram, TargetMotionBox,
    TargetMotionLabel, TargetShape, TargetSqlRowReveal, ease_in_out,
};
use super::grid::{
    GridMotionEdges, grid_edge_center, grid_lerp_int, grid_phase, route_points, same_slot,
    scale_motion_shape, set_route,
};
use super::{TransitionGraph, frame_elements, is_lifeline};

/// d2sequence.SPAN_Z_INDEX and MESSAGE_Z_INDEX.
const SPAN_Z_INDEX: i64 = 2;
const MESSAGE_Z_INDEX: i64 = 4;

// ---- board_easing.go ----

/// boardGlide: accelerate from rest and spend the last two thirds slowing
/// down. arm64 fuses 1+5t, the 15t*t term and the final subtraction.
fn board_glide(t: f64) -> f64 {
    let remaining = 1.0 - t;
    let tail = remaining * remaining * remaining * remaining * remaining;
    0f64.max(go_fmsub(
        tail,
        go_fmadd(15.0 * t, t, go_fmadd(t, 5.0, 1.0)),
        1.0,
    ))
}

/// boardStroke: a stroke starts from rest, peaks a third of the way through,
/// then eases into its port.
pub(super) fn board_stroke(t: f64) -> f64 {
    if t > 0.5 {
        let r = 1.0 - t;
        return go_fmsub(r * r * r, go_fmadd(t, 3.0, 1.0), 1.0);
    }
    t * t * go_fmadd(t, go_fnmsub(t, 3.0, 8.0), 6.0)
}

/// boardCorner: slow the pen locally at a corner.
fn board_corner(distance: f64, corner: f64, radius: f64) -> f64 {
    if radius <= 0.0 || (distance - corner).abs() >= radius {
        return distance;
    }
    let x = (distance - corner) / radius;
    let taper = go_fmsub(x, x, 1.0);
    go_fmsub(0.48 * radius * x * taper, taper, distance)
}

/// boardArrowReach: a rotated arrowhead stays within its diagonal of the port.
fn board_arrow_reach(e: &TargetConnection) -> f64 {
    let stroke = e.rendered_stroke_width();
    let (aw, ah) = arrowhead_dimensions(&e.src_arrow, stroke);
    let (bw, bh) = arrowhead_dimensions(&e.dst_arrow, stroke);
    hypot(aw, ah).max(hypot(bw, bh))
}

/// gridPhase where Go's inlined `t` is the product `a*b` (FNMSUBD).
fn fused_phase(a: f64, b: f64, start: f64, end: f64) -> f64 {
    0f64.max(1f64.min(go_fnmsub(a, b, start) / (end - start)))
}

fn shape_map(shapes: &[TargetShape]) -> HashMap<&str, &TargetShape> {
    shapes.iter().map(|s| (s.id.as_str(), s)).collect()
}

fn same_points(a: &TargetConnection, b: &TargetConnection) -> bool {
    let (a, b) = (
        a.route.as_deref().unwrap_or_default(),
        b.route.as_deref().unwrap_or_default(),
    );
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.is_some() && b.is_some() && a == b)
}

fn route_has_nil(e: &TargetConnection) -> bool {
    e.route
        .as_deref()
        .unwrap_or_default()
        .iter()
        .any(Option::is_none)
}

fn route_len(e: &TargetConnection) -> usize {
    e.route.as_deref().map_or(0, <[_]>::len)
}

fn route_point(e: &TargetConnection, i: usize) -> geo::Point {
    let p = e.route.as_deref().unwrap()[i].as_ref().unwrap();
    geo::Point::new(p.x.0, p.y.0)
}

/// sameBoardCanvas: the root label stores the board name and is never
/// painted on the canvas.
pub(super) fn same_board_canvas(prev: &TargetDiagram, next: &TargetDiagram) -> bool {
    let mut root = prev.root.clone();
    root.label.clone_from(&next.root.label);
    same_surviving_shape(&root, &next.root)
        && prev.legend == next.legend
        && prev.font_family == next.font_family
        && prev.mono_font_family == next.mono_font_family
}

// ---- image.Rectangle ----

/// image.Rectangle with Go's empty, Inset, In, Overlaps and Union semantics.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rect {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl Rect {
    /// image.Rect canonicalizes its corners.
    fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Rect {
        Rect {
            x0: x0.min(x1),
            y0: y0.min(y1),
            x1: x0.max(x1),
            y1: y0.max(y1),
        }
    }

    fn of(s: &TargetShape) -> Rect {
        Rect::new(s.pos.x, s.pos.y, s.pos.x + s.width, s.pos.y + s.height)
    }

    fn dx(&self) -> i64 {
        self.x1 - self.x0
    }

    fn dy(&self) -> i64 {
        self.y1 - self.y0
    }

    fn empty(&self) -> bool {
        self.x0 >= self.x1 || self.y0 >= self.y1
    }

    fn inset(mut self, n: i64) -> Rect {
        if self.dx() < 2 * n {
            self.x0 = (self.x0 + self.x1) / 2;
            self.x1 = self.x0;
        } else {
            self.x0 += n;
            self.x1 -= n;
        }
        if self.dy() < 2 * n {
            self.y0 = (self.y0 + self.y1) / 2;
            self.y1 = self.y0;
        } else {
            self.y0 += n;
            self.y1 -= n;
        }
        self
    }

    fn within(&self, s: &Rect) -> bool {
        if self.empty() {
            return true;
        }
        s.x0 <= self.x0 && self.x1 <= s.x1 && s.y0 <= self.y0 && self.y1 <= s.y1
    }

    fn overlaps(&self, s: &Rect) -> bool {
        !self.empty()
            && !s.empty()
            && self.x0 < s.x1
            && s.x0 < self.x1
            && self.y0 < s.y1
            && s.y0 < self.y1
    }

    fn union(&self, s: &Rect) -> Rect {
        if self.empty() {
            return *s;
        }
        if s.empty() {
            return *self;
        }
        Rect {
            x0: self.x0.min(s.x0),
            y0: self.y0.min(s.y0),
            x1: self.x1.max(s.x1),
            y1: self.y1.max(s.y1),
        }
    }

    fn add(&self, x: i64, y: i64) -> Rect {
        Rect {
            x0: self.x0 + x,
            y0: self.y0 + y,
            x1: self.x1 + x,
            y1: self.y1 + y,
        }
    }
}

// ---- graph facts ----

struct Objects<'a> {
    graph: &'a TransitionGraph,
    by_id: HashMap<&'a str, usize>,
    containers: Vec<bool>,
}

impl<'a> Objects<'a> {
    fn new(graph: &'a TransitionGraph) -> Self {
        let mut containers = vec![false; graph.objects.len()];
        for object in &graph.objects {
            if let Some(parent) = object.parent {
                containers[parent] = true;
            }
        }
        Objects {
            graph,
            by_id: graph
                .objects
                .iter()
                .enumerate()
                .map(|(i, o)| (o.abs_id.as_str(), i))
                .collect(),
            containers,
        }
    }

    fn get(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    fn abs(&self, i: usize) -> &'a str {
        &self.graph.objects[i].abs_id
    }

    /// Object.IsDescendantOf, including the object itself.
    fn descends(&self, mut a: usize, b: usize) -> bool {
        loop {
            if a == b {
                return true;
            }
            match self.graph.objects[a].parent {
                Some(parent) => a = parent,
                None => return false,
            }
        }
    }

    /// ChildrenArray in Graph.Objects order.
    fn children(&self, i: Option<usize>) -> impl Iterator<Item = usize> + '_ {
        self.graph
            .objects
            .iter()
            .enumerate()
            .filter(move |(_, o)| o.parent == i)
            .map(|(j, _)| j)
    }
}

// ---- planStructuralStep ----

/// A step's structural plan (the structural part of boardTransitionPlan).
#[derive(Default)]
pub(super) struct StructuralPlan {
    pub(super) reveal: Option<BoardReveal>,
    pub(super) outline: Option<BoardOutline>,
    pub(super) transfer: Option<BoardTransfer>,
    pub(super) sql_rows: Option<SqlRowReveal>,
    pub(super) sequence: Option<SequenceTrace>,
    pub(super) cost: i64,
}

impl StructuralPlan {
    /// Go's `p.from != nil`.
    pub(super) fn has_from(&self) -> bool {
        self.reveal.is_some()
            || self.outline.is_some()
            || self.transfer.is_some()
            || self.sql_rows.is_some()
            || self.sequence.is_some()
    }

    pub(super) fn departing(&self) -> bool {
        self.reveal.as_ref().is_some_and(|r| r.departing)
    }

    /// The non-transfer branch of boardTransitionPlan.sample.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, progress: f64) {
        if let Some(reveal) = &self.reveal {
            reveal.apply(frame, progress);
        }
        if let Some(outline) = &self.outline {
            outline.apply(frame, progress);
        }
        if let Some(sql_rows) = &self.sql_rows {
            sql_rows.apply(frame, progress);
        }
        if let Some(sequence) = &self.sequence {
            sequence.apply(frame, progress);
        }
    }
}

/// planStructuralTransition.
pub(super) fn plan_structural_transition(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
    sketch: bool,
    tala: bool,
) -> StructuralPlan {
    let mut p = StructuralPlan::default();
    // Tables and sequence diagrams can prove their own anchors from the
    // rendered endpoints even when TALA did not continue the graph layout.
    if tala && !sketch {
        p.sequence = plan_sequence_trace(prev, next, prev_graph, next_graph);
    }
    let no_tweens = next.tween_frame_slice().is_empty();
    if tala && p.sequence.is_none() && no_tweens {
        p.sql_rows = plan_sql_row_reveal(prev, next);
    }
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
    let deletion = prev_shapes.len() > next_shapes.len() || prev_edges.len() > next_edges.len();
    if no_tweens && p.sql_rows.is_none() && p.sequence.is_none() {
        if deletion {
            p.reveal = plan_stable_leaf_change(next, prev, prev_graph, true);
        } else if tala && next.layout_continuity && !prev_shapes.is_empty() {
            p.transfer = BoardTransfer::new(prev, next, prev_graph, next_graph);
            if p.transfer.is_none() {
                p.reveal = build_board_reveal(prev, next, next_graph, false);
                if !sketch {
                    p.outline = plan_board_outline(prev, next, prev_graph, next_graph);
                }
                if p.outline.as_ref().is_some_and(|o| o.needs_reveal) && p.reveal.is_none() {
                    p.outline = None;
                }
            }
        } else if !next_graph.root_grid && !next_graph.root_sequence {
            p.reveal = plan_stable_leaf_change(prev, next, next_graph, false);
        }
    } else if tala && next.layout_continuity && !no_tweens && p.sequence.is_none() {
        // The authored sampler supplies paint. A reveal can draw over it
        // when all samples use the endpoint geometry.
        p.reveal = build_board_reveal(prev, next, next_graph, false)
            .filter(|_| reveal_tween_geometry_matches(next));
    }
    if p.has_from() {
        p.cost = frame_elements(prev) + frame_elements(next);
    }
    p
}

fn reveal_tween_geometry_matches(next: &TargetDiagram) -> bool {
    let (shapes, edges) = (next.shape_slice(), next.connection_slice());
    next.tween_frame_slice().iter().all(|frame| {
        let Some(frame) = frame else { return false };
        let (a, b) = (frame.shape_slice(), frame.connection_slice());
        a.len() == shapes.len()
            && b.len() == edges.len()
            && a.iter().zip(shapes).all(|(a, b)| {
                a.id == b.id
                    && a.shape_type == b.shape_type
                    && same_slot(a, b)
                    && a.label_width == b.label_width
                    && a.label_height == b.label_height
            })
            && b.iter()
                .zip(edges)
                .all(|(a, b)| a.id == b.id && a.is_curve == b.is_curve && same_points(a, b))
    })
}

// ---- sql_row_reveal.go ----

/// sqlRowReveal: add or remove trailing rows beneath a stationary table.
pub(super) struct SqlRowReveal {
    tables: Vec<(usize, SqlRowChange)>,
}

struct SqlRowChange {
    short: TargetShape,
    full: TargetShape,
    removing: bool,
}

fn columns(s: &TargetShape) -> &[super::super::TargetSqlColumn] {
    s.columns.as_deref().unwrap_or_default()
}

/// SQLTable.AppendsRowsTo.
fn appends_rows_to(full: &TargetShape, short: &TargetShape) -> bool {
    let (new, old) = (columns(full), columns(short));
    let (old_height, new_height) = (short.height, full.height);
    if new.len() <= old.len() || old_height <= 0 {
        return false;
    }
    if old_height as f64 / (old.len() + 1) as f64 != new_height as f64 / (new.len() + 1) as f64 {
        return false;
    }
    if old.is_empty() {
        return true;
    }
    if old != &new[..old.len()] {
        return false;
    }
    let widest = old.iter().map(|c| c.name.label_width).max().unwrap_or(0);
    new[old.len()..]
        .iter()
        .all(|c| c.name.label_width <= widest)
}

/// planSQLRowReveal.
fn plan_sql_row_reveal(prev: &TargetDiagram, next: &TargetDiagram) -> Option<SqlRowReveal> {
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    if prev_shapes.len() != next_shapes.len() {
        return None;
    }
    let mut tables = Vec::new();
    for (i, (from, to)) in prev_shapes.iter().zip(next_shapes).enumerate() {
        if to.shape_type != "sql-table" || columns(to).len() == columns(from).len() {
            continue;
        }
        let removing = columns(from).len() > columns(to).len();
        let (short, full) = if removing { (to, from) } else { (from, to) };
        if from.shape_type != to.shape_type
            || from.pos != to.pos
            || from.width != to.width
            || from.width <= 0
            || from.icon.is_some()
            || columns(short).is_empty() && short.border_radius > 0
            || !appends_rows_to(full, short)
        {
            return None;
        }
        tables.push((
            i,
            SqlRowChange {
                short: short.clone(),
                full: full.clone(),
                removing,
            },
        ));
    }
    if tables.is_empty() || !same_board_canvas(prev, next) || prev.connections != next.connections {
        return None;
    }
    for (i, (from, to)) in prev_shapes.iter().zip(next_shapes).enumerate() {
        let mut to = to.clone();
        if tables.iter().any(|(table, _)| *table == i) {
            to.columns.clone_from(&from.columns);
            to.height = from.height;
        }
        if *from != to {
            return None;
        }
    }
    Some(SqlRowReveal { tables })
}

impl SqlRowReveal {
    /// sqlRowReveal.apply.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, t: f64) {
        let Some(shapes) = frame.shapes.as_deref_mut() else {
            return;
        };
        for (i, change) in &self.tables {
            let progress = if change.removing { 1.0 - t } else { t };
            let retained = columns(&change.short).len();
            let rows = (columns(&change.full).len() - retained) as f64;
            // math.Modf of the inlined product: Trunc, then a fused remainder.
            let whole = (progress * rows).trunc();
            let local = go_fnmsub(progress, rows, whole).copysign(progress * rows);
            let height = (change.full.sql_row_height()
                * (1.0 + retained as f64 + whole + board_stroke(local)))
            .round() as i64;
            let table = &mut shapes[*i];
            if height == change.short.height && change.removing {
                continue; // The sample already contains the shorter destination table.
            }
            // Keep the outgoing columns and their original spacing until the moving
            // bottom edge has covered them, one row at a time from the bottom up.
            table.columns.clone_from(&change.full.columns);
            table.height = height;
            if height < change.full.height {
                table.row_reveal = Some(TargetSqlRowReveal {
                    full_height: change.full.height,
                });
            }
        }
    }
}

// ---- board_reveal.go ----

/// boardReveal: trace new connections outward from familiar objects. A new
/// leaf grows around its incoming port.
pub(super) struct BoardReveal {
    nodes: HashMap<String, BoardBirth>,
    wires: HashMap<String, BoardTrace>,
    end: f64,
    pub(super) departing: bool,
}

#[derive(Clone, Debug, Default)]
struct BoardBirth {
    pivot: geo::Point,
    rebound: f64,
    start: f64,
    contact: f64,
    end: f64,
    label_box: Option<TargetMotionBox>,
    label_at: Option<geo::Point>,
}

/// boardTrace.
struct BoardTrace {
    start: f64,
    end: f64,
    backwards: bool,
    /// Walked from the familiar end.
    points: Vec<geo::Point>,
    /// Cumulative polyline length at each point.
    lengths: Vec<f64>,
    /// Painted length of a backward, non-marching dashed line.
    dash_length: f64,
    /// Length needed to paint a partial route and its marker.
    min_draw: f64,
}

/// traceShapeWidths: rendered stroke widths by shape ID, built on first use.
#[derive(Default)]
struct TraceShapeWidths(Option<HashMap<String, f64>>);

impl TraceShapeWidths {
    fn widths(&mut self, shapes: &[TargetShape]) -> &HashMap<String, f64> {
        self.0.get_or_insert_with(|| {
            shapes
                .iter()
                .map(|s| (s.id.clone(), s.rendered_stroke_width()))
                .collect()
        })
    }

    fn path<'e>(
        &mut self,
        e: &'e TargetConnection,
        shapes: &[TargetShape],
        route: &'e [geo::Point],
    ) -> ConnectionPath<'e, impl Fn(usize) -> geo::Point + 'e> {
        let widths = self.widths(shapes);
        ConnectionPath {
            point: move |i: usize| route[i],
            len: route.len(),
            is_curve: e.is_curve,
            border_radius: e.border_radius.0,
            stroke_width: e.rendered_stroke_width(),
            src_arrow: &e.src_arrow,
            dst_arrow: &e.dst_arrow,
            src_width: widths.get(&e.src).copied().unwrap_or(0.0),
            dst_width: widths.get(&e.dst).copied().unwrap_or(0.0),
            motion_tip: &e.motion_tip,
        }
    }

    /// traceShapeWidths.adjustments.
    fn adjustments(
        &mut self,
        e: &TargetConnection,
        shapes: &[TargetShape],
    ) -> (geo::Point, geo::Point) {
        let route = route_points(e).unwrap_or_default();
        self.path(e, shapes, &route).adjustments()
    }

    /// traceShapeWidths.length: the rendered centerline, so existing dashes
    /// keep their phase as the start of a backward trace moves.
    fn length(&mut self, e: &TargetConnection, shapes: &[TargetShape]) -> f64 {
        let route = route_points(e).unwrap_or_default();
        let path = self.path(e, shapes, &route);
        let adjustments = path.adjustments();
        let mut prev = geo::Point::default();
        let mut length = 0.0;
        path.visit(adjustments, |cmd| {
            let (controls, end) = match cmd {
                PathCommand::Move(end) => {
                    prev = end;
                    return true;
                }
                PathCommand::Line(end) => (None, end),
                PathCommand::Cubic(c1, c2, end) => (Some((c1, c2)), end),
                // The smooth join's first control is the preceding line end.
                PathCommand::SmoothCubic(c2, end) => (Some((prev, c2)), end),
            };
            if let Some((c1, c2)) = controls {
                // Approximate the rounded bend in world-space units.
                let curve = geo::BezierCurve::new(vec![prev, c1, c2, end]);
                for j in 1..16 {
                    let p = curve.at(f64::from(j) / 16.0);
                    length += hypot(p.x - prev.x, p.y - prev.y);
                    prev = p;
                }
            }
            length += hypot(end.x - prev.x, end.y - prev.y);
            prev = end;
            true
        });
        length
    }
}

/// Without layout continuity, every survivor must keep its paint, geometry
/// and stacking order through a pure insertion or removal.
fn plan_stable_leaf_change(
    short: &TargetDiagram,
    full: &TargetDiagram,
    g: &TransitionGraph,
    departing: bool,
) -> Option<BoardReveal> {
    let (short_shapes, full_shapes) = (short.shape_slice(), full.shape_slice());
    let (short_edges, full_edges) = (short.connection_slice(), full.connection_slice());
    if full_shapes.len() > 256
        || full_edges.len() > 256
        || short_shapes.len() >= full_shapes.len() && short_edges.len() >= full_edges.len()
        || !same_board_canvas(short, full)
        || !unchanged_survivors(full_shapes, short_shapes, same_surviving_shape)
        || !unchanged_survivors(full_edges, short_edges, same_surviving_connection)
    {
        return None;
    }
    build_board_reveal(short, full, g, departing)?.ordinary_leaves(short, full, g)
}

fn unchanged_survivors<T>(full: &[T], short: &[T], equal: impl Fn(&T, &T) -> bool) -> bool {
    let mut j = 0;
    for item in full {
        if j < short.len() && equal(item, &short[j]) {
            j += 1;
        }
    }
    j == short.len()
}

fn same_surviving_shape(from: &TargetShape, to: &TargetShape) -> bool {
    if from.id != to.id {
        return false;
    }
    if from == to {
        return true;
    }
    let fill = same_gradient_paint(&from.fill, &to.fill);
    let stroke = same_gradient_paint(&from.stroke, &to.stroke);
    let color = same_gradient_paint(&from.color, &to.color);
    let label_fill = same_gradient_paint(
        from.label_fill.as_deref().unwrap_or_default(),
        to.label_fill.as_deref().unwrap_or_default(),
    );
    if !(fill || stroke || color || label_fill) {
        return false;
    }
    let mut shape = from.clone();
    if fill {
        shape.fill.clone_from(&to.fill);
    }
    if stroke {
        shape.stroke.clone_from(&to.stroke);
    }
    if color {
        shape.color.clone_from(&to.color);
    }
    if label_fill {
        shape.label_fill.clone_from(&to.label_fill);
    }
    shape == *to
}

fn same_surviving_connection(from: &TargetConnection, to: &TargetConnection) -> bool {
    if from.id != to.id {
        return false;
    }
    if from == to {
        return true;
    }
    let fill = same_gradient_paint(
        from.fill.as_deref().unwrap_or_default(),
        to.fill.as_deref().unwrap_or_default(),
    );
    let stroke = same_gradient_paint(&from.stroke, &to.stroke);
    let color = same_gradient_paint(&from.color, &to.color);
    if !(fill || stroke || color) {
        return false;
    }
    let mut connection = from.clone();
    if fill {
        connection.fill.clone_from(&to.fill);
    }
    if stroke {
        connection.stroke.clone_from(&to.stroke);
    }
    if color {
        connection.color.clone_from(&to.color);
    }
    connection == *to
}

/// These renderers lay out the content and its body together.
fn integral_board_text(s: &TargetShape) -> bool {
    matches!(
        s.shape_type.as_str(),
        "text" | "code" | "class" | "sql-table"
    ) || !s.language.is_empty() && s.language != "markdown" && s.language != "latex"
}

/// buildBoardReveal.
fn build_board_reveal(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    g: &TransitionGraph,
    departing: bool,
) -> Option<BoardReveal> {
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
    if next_shapes.len() > 256
        || next_edges.len() > 256
        || prev_shapes.len() > next_shapes.len()
        || prev_edges.len() > next_edges.len()
    {
        return None;
    }
    let shapes = shape_map(next_shapes);
    let mut depth: HashMap<&str, i64> = HashMap::with_capacity(shapes.len());
    let mut queue: Vec<&str> = Vec::new();
    for s in prev_shapes {
        match shapes.get(s.id.as_str()) {
            Some(n) if n.shape_type == s.shape_type && same_slot(s, n) => {}
            _ => return None,
        }
        depth.insert(&s.id, 0);
        queue.push(&s.id);
    }
    let old_edges: HashMap<&str, &TargetConnection> =
        prev_edges.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut added: Vec<usize> = Vec::new();
    let mut links: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut common = 0;
    for (index, e) in next_edges.iter().enumerate() {
        if let Some(old) = old_edges.get(e.id.as_str()) {
            if e.src != old.src
                || e.dst != old.dst
                || e.is_curve != old.is_curve
                || !same_points(e, old)
            {
                return None;
            }
            common += 1;
            continue;
        }
        if e.opacity.0 == 0.0 {
            continue;
        }
        if e.is_curve
            || route_len(e) < 2
            || route_has_nil(e)
            || !shapes.contains_key(e.src.as_str())
            || !shapes.contains_key(e.dst.as_str())
        {
            return None;
        }
        added.push(index);
        links.entry(&e.src).or_default().push(index);
        links.entry(&e.dst).or_default().push(index);
    }
    if common != old_edges.len() {
        return None;
    }
    // Choose one incoming route per leaf in native edge order. For two or
    // more new tiers, finish each pop before extending the next tier's wire.
    let mut arrival: HashMap<&str, usize> = HashMap::new();
    let mut i = 0;
    while i < queue.len() {
        let id = queue[i];
        for &index in links.get(id).map_or(&[][..], Vec::as_slice) {
            let e = &next_edges[index];
            let to = if id == e.dst {
                e.src.as_str()
            } else {
                e.dst.as_str()
            };
            if depth.contains_key(to) {
                continue;
            }
            depth.insert(to, depth[id] + 1);
            arrival.insert(to, index);
            queue.push(to);
        }
        i += 1;
    }
    let objects = Objects::new(g);
    let mut m = BoardReveal {
        nodes: HashMap::new(),
        wires: HashMap::new(),
        end: 0.0,
        departing,
    };
    for (n, object) in g.objects.iter().enumerate() {
        if objects.containers[n] {
            continue;
        }
        let id = object.abs_id.as_str();
        let Some(s) = shapes.get(id) else {
            continue;
        };
        if s.opacity.0 == 0.0 {
            continue;
        }
        let level = depth.get(id).copied();
        if level == Some(0) {
            continue;
        }
        let mut birth = BoardBirth {
            pivot: grid_edge_center(s),
            end: 0.5,
            ..BoardBirth::default()
        };
        if let Some(&index) = arrival.get(id) {
            let e = &next_edges[index];
            let port = if e.src == id {
                route_point(e, 0)
            } else {
                route_point(e, route_len(e) - 1)
            };
            birth.pivot = port;
            birth.end = level.unwrap_or(0) as f64;
        }
        // Fixed inside captions can be shown as soon as the body covers their ink.
        // Border captions and icons depend on the moving silhouette.
        let mut pos = Position::from_string(s.label_position_str());
        if pos == Position::Unset && (s.language == "markdown" || s.language == "latex") {
            pos = Position::InsideMiddleCenter;
        }
        if !s.label.is_empty()
            && !integral_board_text(s)
            && s.icon.is_none()
            && !pos.is_outside()
            && !pos.is_border()
            && s.width > 0
            && s.height > 0
        {
            birth.label_box = Some(TargetMotionBox {
                x: s.pos.x,
                y: s.pos.y,
                width: s.width,
                height: s.height,
            });
            birth.label_at = Some(s.label_top_left(pos, &s.geometry().get_inner_box()));
        }
        m.end = m.end.max(birth.end);
        m.nodes.insert(id.to_owned(), birth);
    }
    let mut shape_widths = TraceShapeWidths::default();
    for &index in &added {
        let e = &next_edges[index];
        let mut backwards = e.dst_arrow == "none" && e.src_arrow != "none";
        let mut start = m.node_end(&e.src).max(m.node_end(&e.dst));
        let mut end = start + 0.8;
        for id in [e.src.as_str(), e.dst.as_str()] {
            if arrival.get(id) == Some(&index) {
                backwards = e.src == id;
                start = (depth[id] - 1) as f64;
                end = start + 0.50;
                break;
            }
        }
        let mut wire = BoardTrace::new(e, backwards, start, end)?;
        wire.measure(e, next_shapes, &mut shape_widths);
        m.wires.insert(e.id.clone(), wire);
        m.end = m.end.max(end);
    }
    if m.end == 0.0 {
        return None;
    }
    for (id, &index) in &arrival {
        if let Some(birth) = m.nodes.get_mut(*id) {
            let wire = &m.wires[&next_edges[index].id];
            birth.start = wire.pickup();
            birth.contact = wire.end;
        }
    }
    // Only grow past the authored box after reserving the extra space.
    // Large edits still get the damped arrival within the ordinary footprint.
    if !departing && next_shapes.len() <= 40 && next_edges.len() <= 48 {
        for (n, object) in g.objects.iter().enumerate() {
            let id = object.abs_id.as_str();
            if let Some(birth) = m.nodes.get(id) {
                let rebound =
                    m.pop_clearance(n, &objects, next, &shapes, arrival.get(id).copied(), birth);
                m.nodes.get_mut(id).unwrap().rebound = rebound;
            }
        }
    }
    Some(m)
}

impl BoardReveal {
    /// Go's `m.nodes[id].end`, zero for a familiar object.
    fn node_end(&self, id: &str) -> f64 {
        self.nodes.get(id).map_or(0.0, |b| b.end)
    }

    /// ordinaryLeaves: each visibly changed body needs its own animation.
    /// Containers, sequence actors and renderer-owned shapes require their
    /// dedicated transitions.
    fn ordinary_leaves(
        self,
        short: &TargetDiagram,
        full: &TargetDiagram,
        g: &TransitionGraph,
    ) -> Option<Self> {
        let survivors = shape_map(short.shape_slice());
        for s in full.shape_slice() {
            if !survivors.contains_key(s.id.as_str())
                && s.opacity.0 > 0.0
                && !self.nodes.contains_key(&s.id)
            {
                return None;
            }
        }
        for n in &g.objects {
            if self.nodes.contains_key(&n.abs_id) && n.outer_sequence.is_some() {
                return None;
            }
        }
        for e in &g.edges {
            if self.wires.contains_key(&e.abs_id)
                && (g.objects[e.src].outer_sequence.is_some()
                    || e.dst.is_some_and(|d| g.objects[d].outer_sequence.is_some()))
            {
                return None;
            }
        }
        Some(self)
    }

    /// popClearance: a short scale rebound around the arrival port, only
    /// when the overshoot clears every neighbor.
    fn pop_clearance(
        &self,
        n: usize,
        objects: &Objects<'_>,
        d: &TargetDiagram,
        shapes: &HashMap<&str, &TargetShape>,
        arrival: Option<usize>,
        b: &BoardBirth,
    ) -> f64 {
        let s = shapes[objects.abs(n)];
        // Decorated shapes can extend beyond the body. Their contained arrival
        // doesn't need a painted-silhouette approximation.
        if s.shape_type != "rectangle"
            || s.shadow
            || s.three_dee
            || s.multiple
            || s.icon.is_some()
            || !s.language.is_empty()
            || !s.label_position_str().is_empty()
                && Position::from_string(s.label_position_str()) != Position::InsideMiddleCenter
            || s.label_width > s.width
            || s.label_height > s.height
            || s.width < 1
            || s.height < 1
        {
            return 0.0;
        }
        let body = Rect::of(s);
        if b.pivot.x < body.x0 as f64
            || b.pivot.x > body.x1 as f64
            || b.pivot.y < body.y0 as f64
            || b.pivot.y > body.y1 as f64
        {
            return 0.0;
        }
        let largest = s.width.max(s.height) as f64;
        let extra = 0.045f64.min(5.0 / largest);
        // Include the growing stroke, pixel rounding, and a second entrant's
        // five-pixel rebound when two leaves are introduced together.
        let pad = go_fmadd(
            (1.0 + extra) * s.rendered_stroke_width(),
            0.5,
            extra * largest,
        )
        .ceil() as i64
            + 2;
        let area = body.inset(-pad);
        let mut neighbor = d.detached_sample();
        neighbor.connections = None;
        for other in 0..objects.graph.objects.len() {
            if other == n {
                continue;
            }
            let Some(o) = shapes.get(objects.abs(other)) else {
                return 0.0;
            };
            if objects.descends(n, other) {
                if !o.can_draw_outline() {
                    return 0.0;
                }
                let mut r = Rect::of(o).inset(2 + (o.rendered_stroke_width() / 2.0).ceil() as i64);
                if !o.label.is_empty() {
                    match Position::from_string(o.label_position_str()) {
                        Position::InsideTopCenter => {
                            r.y0 += o.label_height + 2 * label::PADDING as i64;
                        }
                        Position::InsideBottomCenter => {
                            r.y1 -= o.label_height + 2 * label::PADDING as i64;
                        }
                        _ => return 0.0,
                    }
                }
                if !area.within(&r) {
                    return 0.0;
                }
            } else {
                neighbor.shapes = Some(GoSlice::from(vec![(*o).clone()]));
                let ((x0, y0), (x1, y1)) = neighbor.go_bounding_box().unwrap_or(((0, 0), (0, 0)));
                let mut reserved = Rect::new(x0, y0, x1, y1);
                if self.nodes.contains_key(&o.id) {
                    reserved = reserved.inset(-6);
                }
                if area.overlaps(&reserved) {
                    return 0.0;
                }
            }
        }
        for (index, e) in d.connection_slice().iter().enumerate() {
            if e.opacity.0 == 0.0 {
                continue;
            }
            if route_len(e) < 2 || route_has_nil(e) {
                return 0.0;
            }
            if arrival == Some(index) && route_len(e) == 2 {
                let other = if e.src == s.id {
                    route_point(e, 1)
                } else {
                    route_point(e, 0)
                };
                if b.pivot.x == body.x0 as f64 && other.x < b.pivot.x
                    || b.pivot.x == body.x1 as f64 && other.x > b.pivot.x
                    || b.pivot.y == body.y0 as f64 && other.y < b.pivot.y
                    || b.pivot.y == body.y1 as f64 && other.y > b.pivot.y
                {
                    continue;
                }
            }
            if self.wires.get(&e.id).is_some_and(|w| w.start >= b.end) {
                continue;
            }
            if e.icon.is_some()
                || !e.label.is_empty()
                || e.src_label.is_some()
                || e.dst_label.is_some()
                || !e.tooltip.is_empty()
                || !e.link.is_empty()
            {
                return 0.0;
            }
            let r = area.inset(-(board_arrow_reach(e).ceil() as i64));
            let mut expanded = s.clone();
            expanded.pos = HashIntPoint { x: r.x0, y: r.y0 };
            expanded.width = r.dx();
            expanded.height = r.dy();
            if transfer_wire_crosses(e, 0, 0, s, &expanded) {
                return 0.0;
            }
        }
        extra
    }

    /// boardReveal.apply.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, progress: f64) {
        let progress = if self.departing {
            1.0 - progress
        } else {
            progress
        };
        let now = progress * self.end;
        if let Some(shapes) = frame.shapes.as_deref_mut() {
            for s in shapes {
                let Some(birth) = self.nodes.get(&s.id) else {
                    continue;
                };
                if now >= birth.end {
                    continue;
                }
                let fin = s.clone();
                *s = birth.sample_shape(fin.clone(), now);
                // The appendix draws badges separately from the body. Attach them
                // at rest, including the first visible frame of a text or code card.
                if birth.rebound > 0.0 || s.opacity != fin.opacity || !same_slot(s, &fin) {
                    s.tooltip = String::new();
                    s.link = String::new();
                    s.pretty_link = None;
                    if !fin.link.is_empty() && fin.language == "markdown" {
                        // The outer link suppresses links inside the Markdown. Keep
                        // that caption with its link so a nested target never flashes.
                        s.label = String::new();
                    }
                }
            }
        }
        let Some(connections) = frame.connections.take() else {
            return;
        };
        let shapes = frame.shape_slice();
        let mut shape_widths = TraceShapeWidths::default();
        let mut result: Vec<TargetConnection> = Vec::with_capacity(connections.len());
        for mut e in connections.iter().cloned() {
            if let Some(wire) = self.wires.get(&e.id) {
                let t = fused_phase(progress, self.end, wire.start, wire.end);
                let fraction = wire.travel(t);
                if t < 1.0 && !wire.apply_prefix(&mut e, fraction) {
                    continue;
                }
                // Labels and badges use the full route for placement.
                if t < 1.0 || now < self.node_end(&e.src).max(self.node_end(&e.dst)) {
                    e.label = String::new();
                    e.icon = None;
                    e.src_label = None;
                    e.dst_label = None;
                    // The click and hover regions belong to the caption's box.
                    e.link = String::new();
                    e.pretty_link = String::new();
                    e.tooltip = String::new();
                    wire.pin_dashes(&mut e, shapes, &mut shape_widths);
                }
                // Do not let a full-size marker overwhelm a tiny first segment.
                if t < 1.0 && fraction * wire.total() < wire.min_draw {
                    continue;
                }
            }
            result.push(e);
        }
        frame.connections = Some(GoSlice::from(result));
    }
}

impl BoardBirth {
    /// boardBirth.progress.
    fn progress(&self, now: f64) -> f64 {
        if self.contact == 0.0 {
            return grid_phase(now, self.start, self.end);
        }
        // At contact the body is already opening, even when a short route or a
        // sparse sample schedule puts the first visible wire and node on one frame.
        const AT_CONTACT: f64 = 1.0 / 3.0;
        const AFTER_CONTACT: f64 = 2.0 / 3.0;
        if now < self.start {
            return 0.0;
        }
        if now < self.contact {
            let overlap = self.contact - self.start;
            let u = (now - self.start) / overlap;
            // Match the opening speed on both sides of contact.
            let end_slope = AFTER_CONTACT * overlap / (self.end - self.contact);
            return u * go_fmadd(1.0 - u, AT_CONTACT - end_slope, AT_CONTACT);
        }
        go_fmadd(
            grid_phase(now, self.contact, self.end),
            AFTER_CONTACT,
            AT_CONTACT,
        )
    }

    /// boardBirth.pop: a short scale rebound around the arrival port, or a
    /// cubic ease into the authored footprint when there is no clearance.
    fn pop(&self, t: f64) -> (f64, f64) {
        let alpha = ease_in_out(t / 0.32);
        if self.rebound == 0.0 {
            return (go_fmadd(0.68, ease_in_out(t), 0.32), alpha);
        }
        const PEAK: f64 = 0.59;
        if t < PEAK {
            return (
                go_fmadd(0.68 + self.rebound, ease_in_out(t / PEAK), 0.32),
                alpha,
            );
        }
        (
            go_fmadd(1.0 - ease_in_out((t - PEAK) / 0.41), self.rebound, 1.0),
            alpha,
        )
    }

    /// boardBirth.sampleShape.
    fn sample_shape(&self, mut fin: TargetShape, now: f64) -> TargetShape {
        let (scale, alpha) = self.pop(self.progress(now));
        if integral_board_text(&fin) {
            if alpha < 0.5 {
                fin.opacity = GoFloat(0.0);
            }
            return fin;
        }
        let x = go_fmadd(fin.pos.x as f64 - self.pivot.x, scale, self.pivot.x);
        let y = go_fmadd(fin.pos.y as f64 - self.pivot.y, scale, self.pivot.y);
        let mut s = scale_motion_shape(fin.clone(), x, y, scale, alpha);
        // s.Text, s.MotionScale = final.Text, final.MotionScale
        s.label.clone_from(&fin.label);
        s.font_size = fin.font_size;
        s.font_family.clone_from(&fin.font_family);
        s.language.clone_from(&fin.language);
        s.color.clone_from(&fin.color);
        s.italic = fin.italic;
        s.bold = fin.bold;
        s.underline = fin.underline;
        s.underline_progress = fin.underline_progress;
        s.markdown_strike.clone_from(&fin.markdown_strike);
        s.label_width = fin.label_width;
        s.label_height = fin.label_height;
        s.label_fill.clone_from(&fin.label_fill);
        s.motion_scale = fin.motion_scale;
        if s.label.is_empty() {
            return s;
        }
        if alpha == 1.0 {
            if same_slot(&s, &fin) {
                return s;
            }
            if let Some(p) = self.label_at {
                // An overshooting body already covers the authored silhouette,
                // including labels intentionally placed against its edge.
                if scale >= 1.0 {
                    s.motion_label_box.clone_from(&self.label_box);
                    return s;
                }
                let room = s.geometry().get_inner_box();
                let pad = label::PADDING.max(s.rendered_stroke_width() / 2.0);
                if p.x >= room.top_left.x + pad
                    && p.y >= room.top_left.y + pad
                    && p.x + s.label_width as f64 <= room.top_left.x + room.width - pad
                    && p.y + s.label_height as f64 <= room.top_left.y + room.height - pad
                {
                    s.motion_label_box.clone_from(&self.label_box);
                    return s;
                }
            }
        }
        s.label = String::new();
        s
    }
}

impl BoardTrace {
    /// newBoardTrace: arc lengths and the minimum visible stroke.
    fn new(e: &TargetConnection, backwards: bool, start: f64, end: f64) -> Option<Self> {
        let mut points = route_points(e)?;
        if backwards {
            points.reverse();
        }
        let mut lengths = vec![0.0; points.len()];
        for i in 1..points.len() {
            lengths[i] = lengths[i - 1]
                + hypot(points[i].x - points[i - 1].x, points[i].y - points[i - 1].y);
            if !(lengths[i] > lengths[i - 1]) || lengths[i].is_infinite() {
                return None;
            }
        }
        let stroke = e.rendered_stroke_width();
        let (src_width, _) = arrowhead_dimensions(&e.src_arrow, stroke);
        let (dst_width, _) = arrowhead_dimensions(&e.dst_arrow, stroke);
        Some(Self {
            start,
            end,
            backwards,
            points,
            lengths,
            dash_length: 0.0,
            min_draw: (src_width + dst_width).max(2.0 * stroke),
        })
    }

    /// boardTrace.measure.
    fn measure(
        &mut self,
        e: &TargetConnection,
        shapes: &[TargetShape],
        cache: &mut TraceShapeWidths,
    ) {
        let (src, dst) = cache.adjustments(e, shapes);
        let insets = hypot(src.x, src.y) + hypot(dst.x, dst.y);
        // The inset centerline must point forward, even between thick node borders.
        // Two markers also need room for their combined artwork inside that line.
        let mut shaft = e.rendered_stroke_width();
        if e.src_arrow != "none" && e.dst_arrow != "none" {
            shaft = self.min_draw;
        }
        self.min_draw = self.min_draw.max(insets + shaft);
        if self.backwards && e.stroke_dash.0 > 0.0 && !e.animated {
            self.dash_length = cache.length(e, shapes);
        }
    }

    /// boardTrace.pinDashes.
    fn pin_dashes(
        &self,
        e: &mut TargetConnection,
        shapes: &[TargetShape],
        cache: &mut TraceShapeWidths,
    ) {
        if self.dash_length > 0.0 {
            e.motion_dash_offset = GoFloat(self.dash_length - cache.length(e, shapes));
        }
    }

    fn total(&self) -> f64 {
        self.lengths[self.lengths.len() - 1]
    }

    /// boardTrace.pickup: start opening the node over the last six pixels of
    /// the incoming stroke.
    fn pickup(&self) -> f64 {
        let length = self.total();
        let target = (length - 6.0).max(0.90 * length).max(self.min_draw);
        if target >= length {
            return self.end; // The marker first fits on the complete wire.
        }
        let (mut lo, mut hi) = (0.0, 1.0);
        for _ in 0..20 {
            let mid = (lo + hi) / 2.0;
            if self.travel(mid) * length < target {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        go_fmadd(self.end - self.start, hi, self.start)
    }

    /// boardTrace.travel.
    fn travel(&self, t: f64) -> f64 {
        let distance = board_stroke(t);
        if self.points.len() <= 2 {
            return distance;
        }
        let total = self.total();
        let at = distance * total;
        let mut i = self.lengths.partition_point(|&length| length < at);
        if i > 0
            && go_fnmsub(distance, total, self.lengths[i - 1])
                < go_fmsub(distance, total, self.lengths[i])
        {
            i -= 1;
        }
        if i == 0 || i == self.points.len() - 1 {
            return distance;
        }
        let (a, b, c) = (self.points[i - 1], self.points[i], self.points[i + 1]);
        let (left, right) = (
            self.lengths[i] - self.lengths[i - 1],
            self.lengths[i + 1] - self.lengths[i],
        );
        // A tiny jog or an almost straight join should read as one stroke.
        // arm64 rounds the x product and fuses the y one.
        let dot = go_fmadd(b.y - a.y, c.y - b.y, (b.x - a.x) * (c.x - b.x));
        if left.min(right) < 8.0 || dot > std::f64::consts::SQRT_2 / 2.0 * left * right {
            return distance;
        }
        board_corner(
            distance,
            self.lengths[i] / total,
            0.10f64.min(left.min(right) / (2.0 * total)),
        )
    }

    /// boardTrace.prefix.
    fn prefix(&self, fraction: f64) -> Vec<geo::Point> {
        if fraction <= 0.0 {
            return Vec::new();
        }
        let total = self.total();
        let at = fraction * total;
        let mut i = self.lengths.partition_point(|&length| length < at);
        if i == 0 {
            return Vec::new();
        }
        if i == self.lengths.len() {
            i -= 1;
        }
        let mut path = self.points[..i].to_vec();
        let mut end = self.points[i];
        if at < self.lengths[i] {
            end = self.points[i - 1].interpolate(
                &end,
                go_fnmsub(fraction, total, self.lengths[i - 1])
                    / (self.lengths[i] - self.lengths[i - 1]),
            );
        }
        if path[path.len() - 1] != end {
            path.push(end);
        }
        if self.backwards {
            path.reverse();
        }
        path
    }

    /// boardTrace.applyPrefix.
    fn apply_prefix(&self, e: &mut TargetConnection, fraction: f64) -> bool {
        let path = self.prefix(fraction);
        set_route(e, &path);
        e.motion_tip = if self.backwards {
            "source"
        } else {
            "destination"
        }
        .to_owned();
        path.len() >= 2
    }
}

// ---- board_transfer.go ----

const TRANSFER_DEPART: f64 = 0.14;
const TRANSFER_ARRIVE: f64 = 0.84;

/// boardTransfer: one identifiable subtree changes scope and its wiring
/// survives the edit.
pub(super) struct BoardTransfer {
    before: TargetDiagram,
    /// Current ID -> previous shape.
    shapes: HashMap<String, TargetShape>,
    /// Current ID -> old rigid wire.
    stays: HashMap<String, TargetConnection>,
    old_stays: HashSet<String>,
    /// Shared host whose title changes sides.
    caption_ids: HashMap<String, String>,
    /// First instant when all rounded geometry has landed.
    reconnect: f64,
}

impl BoardTransfer {
    /// newBoardTransfer.
    fn new(
        prev: &TargetDiagram,
        next: &TargetDiagram,
        old_graph: &TransitionGraph,
        new_graph: &TransitionGraph,
    ) -> Option<Self> {
        let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
        let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
        if !next.layout_continuity
            || prev_shapes.len() != next_shapes.len()
            || next_shapes.len() > 40
            || prev_edges.len() != next_edges.len()
            || next_edges.len() > 48
        {
            return None;
        }
        let old_objects = Objects::new(old_graph);
        let new_objects = Objects::new(new_graph);
        let mut root = None;
        for (i, n) in new_graph.objects.iter().enumerate() {
            if old_objects.get(&n.abs_id).is_some()
                || n.parent
                    .is_some_and(|p| old_objects.get(new_objects.abs(p)).is_none())
            {
                continue;
            }
            if root.is_some() {
                return None;
            }
            root = Some(i);
        }
        let root = root?;
        let unique = |graph: &TransitionGraph, id: &str| -> Option<usize> {
            let mut found = None;
            for (i, n) in graph.objects.iter().enumerate() {
                if go_equal_fold(&n.id, id) {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(i);
                }
            }
            found
        };
        let root_id = &new_graph.objects[root].id;
        let prior = unique(old_graph, root_id)?;
        if unique(new_graph, root_id) != Some(root) {
            return None;
        }
        let (old_shapes, new_shapes) = (shape_map(prev_shapes), shape_map(next_shapes));
        if new_shapes.contains_key(old_objects.abs(prior)) {
            return None;
        }
        let old_root = old_shapes.get(old_objects.abs(prior))?;
        let new_root = new_shapes.get(new_objects.abs(root))?;
        if old_root.pos == new_root.pos {
            return None;
        }
        let (dx, dy) = (
            new_root.pos.x - old_root.pos.x,
            new_root.pos.y - old_root.pos.y,
        );
        let mut shapes: HashMap<String, TargetShape> = HashMap::new();
        let mut moved: HashSet<String> = HashSet::new();
        fn matches(
            a: Option<usize>,
            b: usize,
            ctx: &mut (
                &Objects<'_>,
                &Objects<'_>,
                &HashMap<&str, &TargetShape>,
                &HashMap<&str, &TargetShape>,
                i64,
                i64,
                &mut HashMap<String, TargetShape>,
                &mut HashSet<String>,
            ),
        ) -> bool {
            let Some(a) = a else {
                return false;
            };
            let (old_objects, new_objects, old_shapes, new_shapes, dx, dy, _, _) = *ctx;
            if old_objects.children(Some(a)).count() != new_objects.children(Some(b)).count() {
                return false;
            }
            let (Some(x), Some(y)) = (
                old_shapes.get(old_objects.abs(a)),
                new_shapes.get(new_objects.abs(b)),
            ) else {
                return false;
            };
            if x.width != y.width
                || x.height != y.height
                || y.pos.x - x.pos.x != dx
                || y.pos.y - x.pos.y != dy
                || x.label_position != y.label_position
            {
                return false;
            }
            ctx.6.insert(y.id.clone(), (*x).clone());
            ctx.7.insert(y.id.clone());
            let children: Vec<usize> = new_objects.children(Some(b)).collect();
            for child in children {
                let key = go_to_lower(&new_objects.graph.objects[child].id);
                let peer = old_objects
                    .children(Some(a))
                    .find(|&c| go_to_lower(&old_objects.graph.objects[c].id) == key);
                if !matches(peer, child, ctx) {
                    return false;
                }
            }
            true
        }
        {
            let mut ctx = (
                &old_objects,
                &new_objects,
                &old_shapes,
                &new_shapes,
                dx,
                dy,
                &mut shapes,
                &mut moved,
            );
            if !matches(Some(prior), root, &mut ctx) {
                return None;
            }
        }
        let mut caption_ids = HashMap::new();
        let mut max_travel = 0f64;
        for b in next_shapes {
            let a = match shapes.get(&b.id) {
                Some(a) => a.clone(),
                None => (*old_shapes.get(b.id.as_str())?).clone(),
            };
            if a.shape_type != "rectangle"
                || a.icon.is_some()
                || a.shadow
                || a.three_dee
                || a.multiple
                || !a.link.is_empty()
                || !a.tooltip.is_empty()
                || !a.classes.is_empty()
                || !a.language.is_empty()
            {
                return None;
            }
            let mut s = a.clone();
            s.id.clone_from(&b.id);
            s.pos = b.pos.clone();
            s.width = b.width;
            s.height = b.height;
            s.label_position.clone_from(&b.label_position);
            if s != *b {
                return None;
            }
            max_travel = max_travel
                .max((b.pos.x - a.pos.x).abs() as f64)
                .max((b.pos.y - a.pos.y).abs() as f64)
                .max((b.width - a.width).abs() as f64)
                .max((b.height - a.height).abs() as f64);
            if a.label_position_str() != b.label_position_str() && !b.label.is_empty() {
                let mut id = format!("{}.__handoff_title", b.id);
                while old_shapes.contains_key(id.as_str()) || new_shapes.contains_key(id.as_str()) {
                    id.push('_');
                }
                caption_ids.insert(b.id.clone(), id);
            }
            shapes.insert(b.id.clone(), a);
        }
        // A service cannot travel through another service. Test overlapping
        // interiors over the whole linear trajectory; easing changes only time.
        let mut hosts: HashSet<&str> = HashSet::new();
        for (objects, child) in [(&old_objects, prior), (&new_objects, root)] {
            let mut n = objects.graph.objects[child].parent;
            while let Some(p) = n {
                hosts.insert(objects.abs(p));
                n = objects.graph.objects[p].parent;
            }
        }
        for (i, a) in next_shapes.iter().enumerate() {
            let (Some(oa), Some(na)) = (old_objects.get(&shapes[&a.id].id), new_objects.get(&a.id))
            else {
                return None;
            };
            for b in &next_shapes[..i] {
                let (Some(ob), Some(nb)) =
                    (old_objects.get(&shapes[&b.id].id), new_objects.get(&b.id))
                else {
                    return None;
                };
                // The receiving and departing frames can pass each other as they
                // resize. Their contents stay above both backgrounds.
                if hosts.contains(a.id.as_str()) && hosts.contains(b.id.as_str())
                    || old_objects.descends(oa, ob)
                    || old_objects.descends(ob, oa)
                    || new_objects.descends(na, nb)
                    || new_objects.descends(nb, na)
                {
                    continue;
                }
                if motion_boxes_cross(&shapes[&a.id], a, &shapes[&b.id], b) {
                    return None;
                }
            }
        }
        let edges_by_id: HashMap<&str, &TargetConnection> =
            prev_edges.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut old_edges: HashMap<(&str, &str, bool, bool, i64), Option<&TargetConnection>> =
            HashMap::new();
        for e in &old_graph.edges {
            let dst = e.dst.map_or("", |d| old_objects.abs(d));
            old_edges.insert(
                (
                    old_objects.abs(e.src),
                    dst,
                    e.src_arrow,
                    e.dst_arrow,
                    e.index,
                ),
                edges_by_id.get(e.abs_id.as_str()).copied(),
            );
        }
        let new_edges: HashMap<&str, &TargetConnection> =
            next_edges.iter().map(|e| (e.id.as_str(), e)).collect();
        let mut stays = HashMap::new();
        let mut old_stays = HashSet::new();
        for g in &new_graph.edges {
            let b = *new_edges.get(g.abs_id.as_str())?;
            let (Some(src_old), Some(dst_old)) = (shapes.get(&b.src), shapes.get(&b.dst)) else {
                return None;
            };
            let a = (*old_edges.get(&(
                src_old.id.as_str(),
                dst_old.id.as_str(),
                g.src_arrow,
                g.dst_arrow,
                g.index,
            ))?)?;
            let mut s = a.clone();
            s.id.clone_from(&b.id);
            s.src.clone_from(&b.src);
            s.dst.clone_from(&b.dst);
            s.route.clone_from(&b.route);
            if s != *b {
                return None;
            }
            let (new_src, new_dst) = (
                new_shapes.get(b.src.as_str())?,
                new_shapes.get(b.dst.as_str())?,
            );
            let mut rigid = route_len(a) == route_len(b) && route_len(a) >= 2;
            let x = (new_src.pos.x - src_old.pos.x) as f64;
            let y = (new_src.pos.y - src_old.pos.y) as f64;
            rigid = rigid
                && new_src.width == src_old.width
                && new_src.height == src_old.height
                && new_dst.width == dst_old.width
                && new_dst.height == dst_old.height
                && new_dst.pos.x - dst_old.pos.x == x as i64
                && new_dst.pos.y - dst_old.pos.y == y as i64;
            if rigid {
                let (ar, br) = (
                    a.route.as_deref().unwrap_or_default(),
                    b.route.as_deref().unwrap_or_default(),
                );
                for (point, old) in br.iter().zip(ar) {
                    match (point, old) {
                        (Some(p), Some(o))
                            if (p.x.0 - o.x.0 - x).abs() <= 1e-6
                                && (p.y.0 - o.y.0 - y).abs() <= 1e-6 => {}
                        _ => {
                            rigid = false;
                            break;
                        }
                    }
                }
            }
            if rigid {
                let (gsrc, gdst) = (g.src, g.dst);
                let (asrc, adst) = (old_objects.get(&a.src), old_objects.get(&a.dst));
                for n in next_shapes {
                    let old = &shapes[&n.id];
                    let (o1, o2) = (old_objects.get(&old.id), new_objects.get(&n.id));
                    let below_new = |e: Option<usize>| {
                        e.zip(o2).is_some_and(|(e, o)| new_objects.descends(e, o))
                    };
                    let below_old = |e: Option<usize>| {
                        e.zip(o1).is_some_and(|(e, o)| old_objects.descends(e, o))
                    };
                    if below_new(Some(gsrc))
                        || below_new(gdst)
                        || below_old(asrc)
                        || below_old(adst)
                    {
                        continue;
                    }
                    if transfer_wire_crosses(a, x as i64, y as i64, old, n) {
                        rigid = false;
                        break;
                    }
                }
            }
            if rigid {
                stays.insert(b.id.clone(), a.clone());
                old_stays.insert(a.id.clone());
            } else if moved.contains(&b.src) && moved.contains(&b.dst) {
                return None;
            }
        }
        // Bodies and their rigid wires round to whole-pixel displacements.
        // Fade attachments back as soon as even the longest move rounds home.
        const TICKS: i64 = 1024;
        let landed = (0..TICKS)
            .find(|&i| (1.0 - board_glide(i as f64 / TICKS as f64)) * max_travel < 0.5)
            .unwrap_or(TICKS);
        // board_transfer.go:232: (arrive-depart)*landed, fused with /ticks.
        let reconnect = go_fmadd(0.7 * landed as f64, 1.0 / TICKS as f64, TRANSFER_DEPART);
        Some(BoardTransfer {
            before: prev.detached_sample(),
            shapes,
            stays,
            old_stays,
            caption_ids,
            reconnect,
        })
    }

    /// boardTransfer.sample.
    pub(super) fn sample(&self, base: &TargetDiagram, t: f64) -> TargetDiagram {
        // Leave and reconnect at rest. A wire never points at a vacated port.
        let board = if t < TRANSFER_DEPART {
            &self.before
        } else {
            base
        };
        let mut frame = board.detached_sample();
        // Give the body most of the clock. Its slower approach to the receiving
        // host is shared by its outline, contents, and internal connectors.
        let travel = board_glide(grid_phase(t, TRANSFER_DEPART, TRANSFER_ARRIVE));
        let mut attachment = board_glide(grid_phase(t, self.reconnect, 1.0));
        if t < TRANSFER_DEPART {
            attachment = 1.0 - board_glide(t / TRANSFER_DEPART);
        }
        let mut shapes: Vec<TargetShape> = frame.shape_slice().to_vec();
        if t >= TRANSFER_DEPART {
            for s in &mut shapes {
                let old = &self.shapes[&s.id];
                // Round the common displacement, so every member, even one on the
                // opposite side of world zero, travels by the same pixel.
                s.pos = HashIntPoint {
                    x: old.pos.x + ((s.pos.x - old.pos.x) as f64 * travel).round() as i64,
                    y: old.pos.y + ((s.pos.y - old.pos.y) as f64 * travel).round() as i64,
                };
                s.width = grid_lerp_int(old.width, s.width, travel);
                s.height = grid_lerp_int(old.height, s.height, travel);
            }
        }
        // A host title can switch from its bottom to its top as it grows.
        // Dissolve that caption at rest instead of moving text over the children.
        if t > 0.0 && t < 1.0 {
            for i in 0..shapes.len() {
                let Some(id) = self.caption_ids.get(&shapes[i].id) else {
                    continue;
                };
                let mut caption = shapes[i].clone();
                let s = &mut shapes[i];
                s.label = String::new();
                s.label_width = 0;
                s.label_height = 0;
                if attachment > 0.0 {
                    caption.id.clone_from(id);
                    caption.fill = "transparent".to_owned();
                    caption.stroke = "transparent".to_owned();
                    caption.fill_pattern = None;
                    caption.double_border = false;
                    caption.opacity = GoFloat(caption.opacity.0 * attachment);
                    shapes.push(caption);
                }
            }
        }
        frame.shapes = Some(GoSlice::from(shapes));
        let mut connections = Vec::with_capacity(board.connection_slice().len());
        for e in board.connection_slice() {
            let mut e = e.clone();
            if t < TRANSFER_DEPART {
                if !self.old_stays.contains(&e.id) {
                    e.opacity = GoFloat(e.opacity.0 * attachment);
                }
            } else if let Some(before) = self.stays.get(&e.id) {
                let (b0, e0) = (route_point(before, 0), route_point(&e, 0));
                if travel < 1.0 && (b0.x != e0.x || b0.y != e0.y) {
                    let dx = ((e0.x - b0.x) * travel).round();
                    let dy = ((e0.y - b0.y) * travel).round();
                    let route: Vec<Option<HashPoint>> = before
                        .route
                        .as_deref()
                        .unwrap_or_default()
                        .iter()
                        .map(|p| {
                            let p = p.as_ref().unwrap();
                            Some(HashPoint {
                                x: GoFloat(p.x.0 + dx),
                                y: GoFloat(p.y.0 + dy),
                            })
                        })
                        .collect();
                    e.route = Some(GoSlice::from(route));
                }
            } else {
                e.opacity = GoFloat(e.opacity.0 * attachment);
            }
            if e.opacity.0 > 0.0 {
                connections.push(e);
            }
        }
        frame.connections = Some(GoSlice::from(connections));
        frame
    }
}

/// transferWireCrosses: in the wire's moving coordinate system the route is
/// fixed. Check the obstacle's projections at the same instant, including
/// between samples.
fn transfer_wire_crosses(
    wire: &TargetConnection,
    dx: i64,
    dy: i64,
    old: &TargetShape,
    next: &TargetShape,
) -> bool {
    if wire.opacity.0 == 0.0 || old.opacity.0 == 0.0 && next.opacity.0 == 0.0 {
        return false;
    }
    let (end_x, end_y) = (next.pos.x - dx, next.pos.y - dy);
    if old.pos.x == end_x
        && old.pos.y == end_y
        && old.width == next.width
        && old.height == next.height
    {
        return false;
    }
    let n_route = route_len(wire);
    if wire.is_curve && (n_route as i64 - 1) % 3 != 0 {
        return true;
    }
    // The wire, the obstacle's position, and its size round independently.
    let pad = go_fmadd(
        wire.rendered_stroke_width() + old.rendered_stroke_width(),
        0.5,
        1.5,
    );
    let route = wire.route_points();
    let path = ConnectionPath {
        point: |i: usize| route[i],
        len: route.len(),
        is_curve: wire.is_curve,
        border_radius: wire.border_radius.0,
        stroke_width: wire.rendered_stroke_width(),
        src_arrow: &wire.src_arrow,
        dst_arrow: &wire.dst_arrow,
        src_width: 0.0,
        dst_width: 0.0,
        motion_tip: &wire.motion_tip,
    };
    let mut last = geo::Point::default();
    let mut crosses = false;
    path.visit((geo::Point::default(), geo::Point::default()), |cmd| {
        let start = last;
        let (end, controls, line) = match cmd {
            PathCommand::Move(end) => {
                last = end;
                return true;
            }
            PathCommand::Line(end) => (end, None, true),
            PathCommand::Cubic(c1, c2, end) => (end, Some((c1, c2)), false),
            PathCommand::SmoothCubic(c2, end) => (end, Some((start, c2)), false),
        };
        last = end;
        let mut points = vec![start, end];
        let mut axes = vec![geo::Point::new(1.0, 0.0), geo::Point::new(0.0, 1.0)];
        if let Some((c1, c2)) = controls {
            // A cubic stays inside the bounds of its control points.
            points.push(c1);
            points.push(c2);
        } else if line && start.x != end.x && start.y != end.y {
            // A slanted line and a box may also separate along the line normal.
            axes.push(geo::Point::new(start.y - end.y, end.x - start.x));
        }
        let (mut enter, mut leave) = (0f64, 1f64);
        // Intersect the time window with the interval when a linearly
        // interpolated distance is nonnegative. Keep stroke contact.
        let mut clip = |a: f64, b: f64| -> bool {
            if a < 0.0 && b < 0.0 {
                return false;
            }
            if a < 0.0 {
                enter = go_max(enter, a / (a - b));
            } else if b < 0.0 {
                leave = go_min(leave, a / (a - b));
            }
            enter <= leave
        };
        let mut overlaps = true;
        for n in &axes {
            let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
            for pt in &points {
                let proj = go_fmadd(n.y, pt.y, n.x * pt.x);
                low = go_min(low, proj);
                high = go_max(high, proj);
            }
            let bx = |x: i64, y: i64, width: i64, height: i64| -> (f64, f64) {
                let origin = go_fmadd(n.x, x as f64, n.y * y as f64);
                let (w, h) = (n.x * width as f64, n.y * height as f64);
                let abs = n.x.abs() + n.y.abs();
                (
                    go_fmsub(abs, pad, origin + go_min(0.0, w) + go_min(0.0, h)),
                    go_fmadd(abs, pad, origin + go_max(0.0, w) + go_max(0.0, h)),
                )
            };
            let (old_low, old_high) = bx(old.pos.x, old.pos.y, old.width, old.height);
            let (new_low, new_high) = bx(end_x, end_y, next.width, next.height);
            if !clip(old_high - low, new_high - low) || !clip(high - old_low, high - new_low) {
                overlaps = false;
                break;
            }
        }
        if overlaps {
            crosses = true;
            return false;
        }
        true
    });
    crosses
}

/// motionBoxesCross: both box edges move linearly, so intersection of the
/// four open half-planes gives the exact time interval of overlap.
fn motion_boxes_cross(a: &TargetShape, b: &TargetShape, c: &TargetShape, d: &TargetShape) -> bool {
    let (mut lo, mut hi) = (0f64, 1f64);
    for s in [
        (a.pos.x + a.width - c.pos.x, b.pos.x + b.width - d.pos.x),
        (c.pos.x + c.width - a.pos.x, d.pos.x + d.width - b.pos.x),
        (a.pos.y + a.height - c.pos.y, b.pos.y + b.height - d.pos.y),
        (c.pos.y + c.height - a.pos.y, d.pos.y + d.height - b.pos.y),
    ] {
        if s.0 <= 0 && s.1 <= 0 {
            return false;
        }
        if s.0 <= 0 {
            lo = go_max(lo, s.0 as f64 / (s.0 - s.1) as f64);
        } else if s.1 <= 0 {
            hi = go_min(hi, s.0 as f64 / (s.0 - s.1) as f64);
        }
    }
    lo < hi
}

/// strings.ToLower for identifier comparison.
fn go_to_lower(s: &str) -> String {
    s.to_lowercase()
}

/// strings.EqualFold.
fn go_equal_fold(a: &str, b: &str) -> bool {
    d2_rs_core::ir::equal_fold(a.as_bytes(), b.as_bytes())
}

// ---- board_outline.go ----

const BOARD_GATHER_END: f64 = 0.56;
const BOARD_TRACE_PICKUP: f64 = 0.29;

/// boardOutline: panel IDs map to their stagger within the incoming step.
pub(super) struct BoardOutline {
    start: HashMap<String, f64>,
    /// New leaves or wires also need their own entrance.
    needs_reveal: bool,
    /// Matched old leaves gathered into a frame.
    positions: HashMap<String, HashIntPoint>,
    edges: Option<GridMotionEdges>,
}

/// planBoardOutline.
fn plan_board_outline(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    previous_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
) -> Option<BoardOutline> {
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
    if !next.layout_continuity
        || previous_graph.objects.len() > 256
        || next_graph.objects.len() > 256
        || prev_shapes.len() > 256
        || next_shapes.len() > 256
        || prev_edges.len() > 256
        || next_edges.len() > 256
    {
        return None;
    }
    let (before, after) = (shape_map(prev_shapes), shape_map(next_shapes));
    let old_objects = Objects::new(previous_graph);
    let new_objects = Objects::new(next_graph);
    let mut old_by_name: HashMap<String, Option<usize>> = HashMap::new();
    for (i, n) in previous_graph.objects.iter().enumerate() {
        let id = go_to_lower(&n.id);
        // A repeated local name is ambiguous.
        old_by_name
            .entry(id)
            .and_modify(|peer| *peer = None)
            .or_insert(Some(i));
    }
    let mut by_name: HashMap<String, usize> = HashMap::new();
    for n in &next_graph.objects {
        *by_name.entry(go_to_lower(&n.id)).or_default() += 1;
    }
    let mut old_for_new: HashMap<String, String> = HashMap::new();
    let mut plan = BoardOutline {
        start: HashMap::new(),
        needs_reveal: false,
        positions: HashMap::new(),
        edges: None,
    };
    let mut panels: Vec<usize> = Vec::new();
    let mut is_panel = vec![false; next_graph.objects.len()];
    let mut wrapped: Vec<(usize, usize)> = Vec::new();
    for (i, n) in next_graph.objects.iter().enumerate() {
        let id = n.abs_id.as_str();
        let s = *after.get(id)?;
        let mut o = before.get(id).copied();
        if o.is_none() && new_objects.containers[i] {
            if !s.can_draw_outline() {
                return None;
            }
            panels.push(i);
            is_panel[i] = true;
            continue;
        }
        if o.is_none() {
            let key = go_to_lower(&n.id);
            // A changed scoped ID is a wrapped survivor only if the local name
            // is unique on both sides and its visible identity still matches.
            if let Some(Some(peer)) = old_by_name.get(&key).copied()
                && !old_objects.containers[peer]
                && by_name.get(&key) == Some(&1)
                && !after.contains_key(old_objects.abs(peer))
                && let Some(candidate) = before.get(old_objects.abs(peer))
                && candidate.label == s.label
                && candidate.shape_type == s.shape_type
            {
                o = Some(candidate);
                wrapped.push((i, peer));
            }
        }
        let Some(o) = o else {
            plan.needs_reveal = true;
            continue;
        };
        if o.width != s.width || o.height != s.height || o.shape_type != s.shape_type {
            return None;
        }
        if o.pos != s.pos {
            // Only the contents entering the new boundary travel. Leave incidental
            // reflows to the regular board change.
            if o.id == s.id || !s.can_draw_outline() || s.icon.is_some() || !s.language.is_empty() {
                return None;
            }
            plan.positions.insert(id.to_owned(), o.pos.clone());
        }
        old_for_new.insert(id.to_owned(), o.id.clone());
    }
    // Every old drawable object must survive. Removing or transferring an old
    // container would give a scope change the appearance of a newly drawn box.
    if panels.is_empty() || old_for_new.len() != before.len() {
        return None;
    }
    // The new path must insert a boundary around this node in its original
    // scope. A separate service transfer is a different edit.
    for &(node, prior) in &wrapped {
        let mut parent = next_graph.objects[node].parent;
        if !parent.is_some_and(|p| is_panel[p]) {
            return None;
        }
        while let Some(p) = parent
            && is_panel[p]
        {
            parent = next_graph.objects[p].parent;
        }
        // Go's nil parent is above the root; the root itself has AbsID "".
        let parent_abs = parent.map_or("", |p| new_objects.abs(p));
        let prior_abs = previous_graph.objects[prior]
            .parent
            .map_or("", |p| old_objects.abs(p));
        if parent_abs != prior_abs {
            return None;
        }
    }
    if !plan.positions.is_empty() {
        // The leaf starts outside the new boundary. Make sure its straight
        // journey is clear of other bodies before introducing the frame.
        for (i, a) in next_shapes.iter().enumerate() {
            let Some(oa) = old_for_new.get(&a.id) else {
                continue;
            };
            for b in &next_shapes[..i] {
                let Some(ob) = old_for_new.get(&b.id) else {
                    continue;
                };
                if !plan.positions.contains_key(&a.id) && !plan.positions.contains_key(&b.id) {
                    continue;
                }
                if motion_boxes_cross(before[oa.as_str()], a, before[ob.as_str()], b) {
                    return None;
                }
            }
        }
    }
    // Full edge IDs include their scope. Compare endpoints through the same
    // identity mapping for a wrap, preserving the order of parallel edges.
    let mut old_wires: HashMap<(&str, &str, &str, &str), Vec<&TargetConnection>> = HashMap::new();
    for e in prev_edges {
        old_wires
            .entry((&e.src, &e.dst, &e.src_arrow, &e.dst_arrow))
            .or_default()
            .push(e);
    }
    let mut matched = 0;
    for e in next_edges {
        let key = (
            old_for_new.get(&e.src).map_or("", String::as_str),
            old_for_new.get(&e.dst).map_or("", String::as_str),
            e.src_arrow.as_str(),
            e.dst_arrow.as_str(),
        );
        let Some(edges) = old_wires.get_mut(&key).filter(|edges| !edges.is_empty()) else {
            plan.needs_reveal = true;
            continue;
        };
        let old = edges[0];
        if old.is_curve != e.is_curve || old.label != e.label {
            return None;
        }
        if !same_points(old, e) {
            if plan.positions.is_empty()
                || e.is_curve
                || e.icon.is_some()
                || !e.language.is_empty()
                || route_has_nil(old)
                || route_has_nil(e)
            {
                return None;
            }
            let edges_plan = plan.edges.get_or_insert_with(GridMotionEdges::default);
            if !edges_plan.insert_outline_pair(old, e, &before, &after) {
                return None;
            }
        }
        edges.remove(0);
        matched += 1;
    }
    if matched != prev_edges.len() || !wrapped.is_empty() && plan.needs_reveal {
        return None;
    }
    // Start the pen as the contents settle only when their remaining paths
    // already clear every new frame. Nested borders still follow the outer one.
    let mut gather = 0.0;
    if !plan.positions.is_empty() {
        gather = BOARD_TRACE_PICKUP;
        for &n in &panels {
            if !plan.can_trace_during_gather(n, &new_objects, &wrapped, &after) {
                gather = BOARD_GATHER_END;
                break;
            }
        }
    }
    for &n in &panels {
        let mut depth = 0;
        let mut parent = next_graph.objects[n].parent;
        while let Some(p) = parent {
            if is_panel[p] {
                depth += 1;
            }
            parent = next_graph.objects[p].parent;
        }
        let mut stagger = 0.24f64.min(f64::from(depth) * 0.12);
        if !plan.positions.is_empty() {
            stagger /= 2.0;
        }
        plan.start
            .insert(new_objects.abs(n).to_owned(), gather + stagger);
    }
    Some(plan)
}

impl BoardOutline {
    /// canTraceDuringGather: keep the pickup-to-final rectangle of every
    /// travelling leaf clear of the new border and its title.
    fn can_trace_during_gather(
        &self,
        panel: usize,
        objects: &Objects<'_>,
        wrapped: &[(usize, usize)],
        shapes: &HashMap<&str, &TargetShape>,
    ) -> bool {
        let s = shapes[objects.abs(panel)];
        let border = Rect::of(s);
        let pad = (s.rendered_stroke_width() / 2.0).ceil() as i64 + 1;
        let (mut inside, outside) = (border.inset(pad), border.inset(-pad));
        let mut title = Rect::default();
        if !s.label.is_empty() {
            match Position::from_string(s.label_position_str()) {
                Position::InsideTopLeft | Position::InsideTopCenter | Position::InsideTopRight => {
                    inside.y0 += s.label_height + label::PADDING as i64;
                    title = Rect::new(outside.x0, outside.y0, outside.x1, inside.y0);
                }
                Position::InsideBottomLeft
                | Position::InsideBottomCenter
                | Position::InsideBottomRight => {
                    inside.y1 -= s.label_height + label::PADDING as i64;
                    title = Rect::new(outside.x0, inside.y1, outside.x1, outside.y1);
                }
                _ => return false,
            }
        }
        // boardGlide(boardTracePickup / boardGatherEnd): Go folds the exact
        // constant 29/56 and then each operation, unfused.
        let travel = {
            let t = 0.517_857_142_857_142_9_f64;
            let r = 1.0 - t;
            let tail = r * r * r * r * r;
            0f64.max(1.0 - tail * (1.0 + 5.0 * t + 15.0 * t * t))
        };
        let pickup = |child: &TargetShape| -> (i64, i64) {
            if let Some(from) = self.positions.get(&child.id) {
                return (
                    grid_lerp_int(from.x, child.pos.x, travel),
                    grid_lerp_int(from.y, child.pos.y, travel),
                );
            }
            (child.pos.x, child.pos.y)
        };
        let mut members: HashMap<&str, bool> = HashMap::with_capacity(wrapped.len());
        for &(n, _) in wrapped {
            let id = objects.abs(n);
            members.insert(id, objects.descends(n, panel));
            if !self.positions.contains_key(id) {
                continue;
            }
            let child = shapes[id];
            let pos = Position::from_string(child.label_position_str());
            if !child.label.is_empty() && (pos.is_outside() || pos.is_border()) {
                return false;
            }
            let (sx, sy) = pickup(child);
            let sweep = Rect::of(child)
                .union(&Rect::new(0, 0, child.width, child.height).add(sx, sy))
                .inset(-((child.rendered_stroke_width() / 2.0).ceil() as i64));
            if members[id] {
                if !sweep.within(&inside) {
                    return false;
                }
            } else if sweep.overlaps(&outside) {
                return false;
            }
        }
        if let Some(edges) = &self.edges {
            for (src, dst, e) in edges.outline_wires() {
                if !e.label.is_empty() || e.src_label.is_some() || e.dst_label.is_some() {
                    return false;
                }
                let sweep = gather_wire_sweep(e, src, dst, &pickup);
                let (ms, md) = (
                    members.get(e.src.as_str()).copied().unwrap_or(false),
                    members.get(e.dst.as_str()).copied().unwrap_or(false),
                );
                if sweep.overlaps(&title)
                    || ms && md && !sweep.within(&inside)
                    || !ms && !md && sweep.overlaps(&outside)
                {
                    return false;
                }
            }
        }
        true
    }

    /// boardOutline.apply.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, progress: f64) {
        let travel = board_glide(grid_phase(progress, 0.0, BOARD_GATHER_END));
        if let Some(shapes) = frame.shapes.as_deref_mut() {
            for s in shapes {
                if let Some(previous) = self.positions.get(&s.id)
                    && travel < 1.0
                {
                    s.pos.x = grid_lerp_int(previous.x, s.pos.x, travel);
                    s.pos.y = grid_lerp_int(previous.y, s.pos.y, travel);
                }
                let Some(&start) = self.start.get(&s.id) else {
                    continue;
                };
                if !s.can_draw_outline() {
                    continue;
                }
                let phase = grid_phase(progress, start, 0.94);
                if phase == 1.0 {
                    continue;
                }
                let traced = board_outline_stroke(phase, s.width as f64, s.height as f64);
                s.outline_progress = Some(GoFloat(traced));
                // The tint and title enter with the stroke while the child objects
                // retain their own independent visibility.
                s.opacity = GoFloat(s.opacity.0 * board_glide(grid_phase(phase, 0.0, 0.52)));
            }
        }
        if let Some(edges) = &self.edges
            && travel < 1.0
        {
            let connections = edges.sample(
                frame.connection_slice(),
                frame.shape_slice(),
                travel,
                1.0,
                0.0,
                None,
            );
            frame.connections = Some(GoSlice::from(connections));
        }
    }
}

/// gatherWireSweep: direct ports clip the center line. Its swept bounds
/// contain every intermediate shaft even when both endpoints move.
fn gather_wire_sweep(
    e: &TargetConnection,
    src: &TargetShape,
    dst: &TargetShape,
    pickup: &dyn Fn(&TargetShape) -> (i64, i64),
) -> Rect {
    let mut sweep = Rect::default();
    for end in [src, dst] {
        let (sx, sy) = pickup(end);
        let center = Rect::new(
            end.width / 2,
            end.height / 2,
            end.width / 2 + 1,
            end.height / 2 + 1,
        );
        sweep = sweep
            .union(&center.add(sx, sy))
            .union(&center.add(end.pos.x, end.pos.y));
    }
    let reach = go_fmadd(e.rendered_stroke_width(), 0.5, board_arrow_reach(e)) + 1.0;
    sweep.inset(-(reach.ceil() as i64))
}

/// boardOutlineStroke: both pen tips cover w+h. Let the stroke gather speed
/// early and pass each sharp turn more slowly.
fn board_outline_stroke(t: f64, w: f64, h: f64) -> f64 {
    let corner = w / (2.0 * (w + h));
    let radius = 0.10f64.min(corner).min(0.5 - corner);
    let distance = board_corner(board_stroke(t), corner, radius);
    board_corner(distance, 1.0 - corner, radius)
}

// ---- sequence_trace.go ----

/// sequenceTrace: trace newly sent messages when the prior exchange still
/// fits at its authored positions.
pub(super) struct SequenceTrace {
    /// Original x for a horizontally displaced actor.
    actors: HashMap<String, i64>,
    /// Original height for a growing activation.
    spans: HashMap<String, i64>,
    /// Previous vertical lifelines.
    lines: HashMap<String, TargetConnection>,
    messages: HashMap<String, SequenceMessage>,
    prepare: f64,
    /// Stroke widths of stationary sequence actors, from planning.
    shape_widths: std::cell::RefCell<TraceShapeWidths>,
}

struct SequenceMessage {
    target: TargetConnection,
    wire: BoardTrace,
    caption: Option<(i64, i64)>,
}

/// sequenceTraceMessage: v2 exports the role independently of paint order.
fn sequence_trace_message(e: &TargetConnection) -> bool {
    e.sequence_role == "message" || e.sequence_role.is_empty() && e.z_index == MESSAGE_Z_INDEX
}

/// planSequenceTrace.
fn plan_sequence_trace(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
) -> Option<SequenceTrace> {
    let objects = Objects::new(next_graph);
    let next_shapes = next.shape_slice();
    let next_edges = next.connection_slice();
    if prev_graph.root_sequence != next_graph.root_sequence
        || !next_edges.iter().any(sequence_trace_message)
    {
        return None;
    }
    // An unrelated style or structural change should use its own transition.
    if !same_board_canvas(prev, next) {
        return None;
    }
    let mut m = SequenceTrace {
        actors: HashMap::new(),
        spans: HashMap::new(),
        lines: HashMap::new(),
        messages: HashMap::new(),
        prepare: 0.0,
        shape_widths: Default::default(),
    };
    let mut before_shapes = shape_map(prev.shape_slice());
    for s in next_shapes {
        let old = before_shapes.remove(s.id.as_str());
        if old.is_some_and(|old| old == s) {
            continue;
        }
        let o = objects.get(&s.id)?;
        next_graph.objects[o].outer_sequence?;
        // A bar can be introduced by the first message to that activation.
        let is_span = s.sequence_role == "span"
            || s.sequence_role.is_empty()
                && s.z_index == SPAN_Z_INDEX
                && s.shape_type == "rectangle";
        if is_span && s.label.is_empty() {
            let Some(old) = old else {
                m.spans.insert(s.id.clone(), 0);
                continue;
            };
            let mut a = old.clone();
            a.height = s.height;
            if s.height >= old.height && a == *s {
                m.spans.insert(s.id.clone(), old.height);
                continue;
            }
        }
        // A long first request can widen the gap before a previously idle
        // participant. Its lifeline travels with it before the message leaves.
        let is_actor = s.sequence_role == "actor"
            || s.sequence_role.is_empty() && next_graph.objects[o].parent_sequence;
        if let Some(old) = old
            && is_actor
        {
            let mut a = old.clone();
            a.pos.x = s.pos.x;
            if a == *s {
                m.actors.insert(s.id.clone(), old.pos.x);
                continue;
            }
        }
        return None;
    }
    if !before_shapes.is_empty() {
        return None;
    }
    let mut old_edges: HashMap<&str, &TargetConnection> = prev
        .connection_slice()
        .iter()
        .map(|e| (e.id.as_str(), e))
        .collect();
    let graph_edges: HashMap<&str, &super::TransitionEdge> = next_graph
        .edges
        .iter()
        .map(|e| (e.abs_id.as_str(), e))
        .collect();
    let next_map = shape_map(next_shapes);
    let mut ordered = Vec::new();
    for e in next_edges {
        let old = old_edges.remove(e.id.as_str());
        if old.is_some_and(|old| old == e) {
            continue;
        }
        // d2sequence lifelines are graph edges in Go; here they are known by
        // their synthetic destination.
        let lifeline = is_lifeline(e, &next_map);
        let src = match graph_edges.get(e.id.as_str()) {
            Some(g) => Some(g.src),
            None if lifeline => objects.get(&e.src),
            None => None,
        }?;
        let sequence = next_graph.objects[src].outer_sequence?;
        if lifeline {
            let old = old?;
            if route_len(old) != 2 || route_len(e) != 2 {
                return None;
            }
            let mut a = old.clone();
            a.route.clone_from(&e.route);
            let (o0, o1, e0, e1) = (
                route_point(old, 0),
                route_point(old, 1),
                route_point(e, 0),
                route_point(e, 1),
            );
            if a != *e || o0.x != o1.x || e0.x != e1.x || o0.y != e0.y || o1.y > e1.y {
                return None;
            }
            m.lines.insert(e.id.clone(), old.clone());
            continue;
        }
        let g = graph_edges[e.id.as_str()];
        let dst_outer = g.dst.and_then(|d| next_graph.objects[d].outer_sequence);
        if !sequence_trace_message(e) || dst_outer != Some(sequence) || e.opacity.0 <= 0.0 {
            return None;
        }
        if let Some(old) = old {
            let mut a = old.clone();
            a.opacity = e.opacity;
            if old.opacity.0 != 0.0 || a != *e {
                return None;
            }
        }
        ordered.push((sequence, new_sequence_message(e)?));
    }
    if !old_edges.is_empty() || ordered.is_empty() {
        return None;
    }
    if !m.spans.is_empty() || !m.lines.is_empty() || !m.actors.is_empty() {
        m.prepare = 0.42;
    }
    m.schedule(ordered, next_shapes);
    Some(m)
}

/// newSequenceMessage.
fn new_sequence_message(e: &TargetConnection) -> Option<SequenceMessage> {
    // End labels and icons are positioned on the moving path. Keep their
    // authored appearance when there is no unambiguous moving arrowhead.
    if (e.src_arrow == "none") == (e.dst_arrow == "none")
        || e.src_label.is_some()
        || e.dst_label.is_some()
        || e.has_static_icon()
        || e.icon_animation.is_some()
        || !e.tooltip.is_empty()
        || !e.link.is_empty()
        || e.is_curve
        || route_len(e) < 2
        || route_has_nil(e)
    {
        return None;
    }
    let wire = BoardTrace::new(e, e.src_arrow != "none", 0.0, 1.0)?;
    let caption = if !e.label.is_empty() || e.sequence_number > 0 {
        let at = e.try_get_label_top_left(&e.route_points())?;
        Some((at.x.round() as i64, at.y.round() as i64))
    } else {
        None
    };
    Some(SequenceMessage {
        target: e.clone(),
        wire,
        caption,
    })
}

impl SequenceTrace {
    /// V2 messages on the same row depart together. For a self-call, use
    /// the row at the start of its route, before it returns on a later row.
    fn schedule(&mut self, mut messages: Vec<(usize, SequenceMessage)>, shapes: &[TargetShape]) {
        messages.sort_by(|(_, a), (_, b)| {
            route_point(&a.target, 0)
                .y
                .partial_cmp(&route_point(&b.target, 0).y)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let mut row_slots = HashMap::new();
        let mut slots = Vec::with_capacity(messages.len());
        let mut slot_count = 0;
        for (sequence, msg) in &messages {
            if msg.target.sequence_role == "message" {
                let y = route_point(&msg.target, 0).y;
                let y_bits = if y == 0.0 { 0 } else { y.to_bits() };
                if let Some(&slot) = row_slots.get(&(*sequence, y_bits)) {
                    slots.push(slot);
                    continue;
                }
                row_slots.insert((*sequence, y_bits), slot_count);
            }
            slots.push(slot_count);
            slot_count += 1;
        }
        let widths = self.shape_widths.get_mut();
        for ((_, mut msg), slot) in messages.into_iter().zip(slots) {
            msg.wire.measure(&msg.target, shapes, widths);
            msg.wire.start = self.prepare + (1.0 - self.prepare) * slot as f64 / slot_count as f64;
            msg.wire.end =
                self.prepare + (1.0 - self.prepare) * (slot + 1) as f64 / slot_count as f64;
            self.messages.insert(msg.target.id.clone(), msg);
        }
    }

    /// sequenceTrace.apply.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, t: f64) {
        let mut growth = 1.0;
        if self.prepare > 0.0 {
            growth = ease_in_out(grid_phase(t, 0.0, self.prepare));
        }
        if let Some(shapes) = frame.shapes.as_deref_mut() {
            for s in shapes {
                if let Some(&x) = self.actors.get(&s.id) {
                    s.pos.x = grid_lerp_int(x, s.pos.x, growth);
                }
                if let Some(&h) = self.spans.get(&s.id) {
                    s.height = grid_lerp_int(h, s.height, growth);
                    if s.height == 0 {
                        s.opacity = GoFloat(0.0);
                    }
                }
            }
        }
        let Some(connections) = frame.connections.take() else {
            return;
        };
        let shapes = frame.shape_slice();
        let mut widths = self.shape_widths.borrow_mut();
        let mut result = Vec::with_capacity(connections.len());
        for e in connections.iter() {
            let mut e = e.clone();
            if let Some(line) = self.lines.get(&e.id)
                && growth < 1.0
            {
                let route = [
                    route_point(line, 0).interpolate(&route_point(&e, 0), growth),
                    route_point(line, 1).interpolate(&route_point(&e, 1), growth),
                ];
                set_route(&mut e, &route);
            }
            if let Some(msg) = self.messages.get(&e.id) {
                let w = &msg.wire;
                let u = grid_phase(t, w.start, w.end);
                // A predeclared message may also carry a generic opacity tween.
                // Its shaft paints at the authored opacity as it traverses the route.
                e = msg.target.clone();
                if u < 1.0 {
                    let fraction = w.travel(u);
                    if fraction * w.total() < w.min_draw {
                        continue;
                    }
                    if !w.apply_prefix(&mut e, fraction) {
                        continue;
                    }
                    w.pin_dashes(&mut e, shapes, &mut widths);
                    if let Some((x, y)) = msg.caption {
                        e.motion_label = Some(TargetMotionLabel {
                            x,
                            y,
                            opacity: GoFloat(grid_phase(u, 0.45, 0.92)),
                        });
                    }
                }
            }
            result.push(e);
        }
        frame.connections = Some(GoSlice::from(result));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequence_messages_share_the_start_row_within_their_diagram() {
        // Go's TestSequenceV2TracesSharedRowsTogether starts a straight
        // message and a self-call together, ahead of the reply.
        let message = |id: &str, role: &str, route: &[(f64, f64)]| {
            let mut edge = TargetConnection {
                id: id.into(),
                sequence_role: role.into(),
                z_index: if role.is_empty() { MESSAGE_Z_INDEX } else { 5 },
                src_arrow: "none".into(),
                dst_arrow: "triangle".into(),
                stroke_width: 2,
                ..Default::default()
            };
            let points: Vec<_> = route.iter().map(|&(x, y)| geo::Point::new(x, y)).collect();
            set_route(&mut edge, &points);
            assert!(sequence_trace_message(&edge));
            new_sequence_message(&edge).unwrap()
        };
        let row = &[(0.0, 10.0), (80.0, 10.0)];
        let messages = vec![
            (0, message("send", "message", row)),
            (
                0,
                message(
                    "self",
                    "message",
                    &[(0.0, 10.0), (40.0, 10.0), (40.0, 30.0), (0.0, 30.0)],
                ),
            ),
            (1, message("other sequence", "message", row)),
            (0, message("legacy", "", row)),
            (0, message("reply", "message", &[(80.0, 30.0), (0.0, 30.0)])),
        ];
        let mut trace = SequenceTrace {
            actors: HashMap::new(),
            spans: HashMap::new(),
            lines: HashMap::new(),
            messages: HashMap::new(),
            prepare: 0.0,
            shape_widths: Default::default(),
        };
        trace.schedule(messages, &[]);
        for (id, start, end) in [
            ("send", 0.0, 0.25),
            ("self", 0.0, 0.25),
            ("other sequence", 0.25, 0.5),
            ("legacy", 0.5, 0.75),
            ("reply", 0.75, 1.0),
        ] {
            let wire = &trace.messages[id].wire;
            assert_eq!((wire.start, wire.end), (start, end), "{id}");
        }
    }

    #[test]
    fn arriving_leaf_opens_one_third_at_wire_contact() {
        let birth = BoardBirth {
            start: 0.4,
            contact: 0.5,
            end: 1.0,
            ..BoardBirth::default()
        };
        assert_eq!(birth.progress(birth.contact), 1.0 / 3.0);
        let (scale, alpha) = birth.pop(0.16);
        assert_eq!(alpha, 0.5);
        assert_eq!(scale, go_fmadd(0.68, 4.0 * 0.16 * 0.16 * 0.16, 0.32));
    }

    #[test]
    fn board_stroke_starts_and_lands_at_rest() {
        // d2lib/board_easing.go: derivative 12t(1-t)^2, so the stroke is
        // monotone from 0 to 1 and passes 0.6875 at the midpoint.
        assert_eq!(board_stroke(0.0), 0.0);
        assert_eq!(board_stroke(0.5), 0.6875);
        assert_eq!(board_stroke(1.0), 1.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let value = board_stroke(f64::from(i) / 100.0);
            assert!(value >= last);
            last = value;
        }
        // A corner only slows the pen within its radius.
        assert_eq!(board_corner(0.2, 0.5, 0.1), 0.2);
        assert!(board_corner(0.45, 0.5, 0.1) > 0.45);
    }

    #[test]
    fn board_glide_moves_from_rest_to_the_target() {
        assert_eq!(board_glide(0.0), 0.0);
        assert_eq!(board_glide(1.0), 1.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let value = board_glide(f64::from(i) / 100.0);
            assert!(value >= last);
            last = value;
        }
    }

    #[test]
    fn rectangles_follow_go_image_semantics() {
        // image.Rectangle.Inset collapses a narrow side to its center, and an
        // empty rectangle is inside everything and overlaps nothing.
        let r = Rect::new(0, 0, 4, 10).inset(3);
        assert_eq!((r.x0, r.x1, r.y0, r.y1), (2, 2, 3, 7));
        assert!(r.empty());
        assert!(r.within(&Rect::new(100, 100, 101, 101)));
        assert!(!r.overlaps(&Rect::new(0, 0, 10, 10)));
        assert_eq!(r.union(&Rect::new(1, 1, 2, 2)), Rect::new(1, 1, 2, 2));
        assert_eq!(Rect::new(5, 5, 0, 0), Rect::new(0, 0, 5, 5));
    }

    #[test]
    fn crossing_boxes_overlap_only_during_their_shared_interval() {
        let shape = |x: i64, y: i64| TargetShape {
            pos: HashIntPoint { x, y },
            width: 10,
            height: 10,
            ..TargetShape::default()
        };
        // a moves right through c's column while c stays put.
        assert!(motion_boxes_cross(
            &shape(0, 0),
            &shape(40, 0),
            &shape(20, 0),
            &shape(20, 0)
        ));
        // Moving apart never overlaps.
        assert!(!motion_boxes_cross(
            &shape(0, 0),
            &shape(0, 40),
            &shape(20, 0),
            &shape(40, 0)
        ));
    }
}
