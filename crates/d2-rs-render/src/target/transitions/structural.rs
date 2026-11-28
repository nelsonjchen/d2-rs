// SPDX-License-Identifier: MPL-2.0
//! Structural step transitions for boards that TALA continued or that keep
//! their geometry. Port of d2lib/board_easing.go, sql_row_reveal.go, the wire
//! half of board_reveal.go and planStructuralStep (grid_steps.go) at D2
//! v0.10.0.
//!
//! Only part of planStructuralStep is ported: trailing SQL rows and new
//! connections traced between surviving shapes. A step that any other
//! planner (sequence traces, board transfers, outlines, node births and
//! departures) could claim gets no structural plan, as before this port.
//!
//! Multiply-adds follow the arm64 FMADDD/FMSUBD/FNMSUBD sites of the v0.10.0
//! d2lib disassembly through d2_rs_core's go_fmadd family.

use std::collections::{HashMap, HashSet};

use d2_rs_core::{go_fmadd, go_fmsub, go_fnmsub};
use d2_rs_math::gomath::hypot;

use super::super::d2svg::connection::ConnectionPath;
use super::super::d2svg::geo;
use super::super::d2svg::target_methods::arrowhead_dimensions;
use super::super::{GoSlice, TargetConnection, TargetDiagram, TargetShape, TargetSqlRowReveal};
use super::grid::{route_points, same_slot, set_route};
use super::{TransitionGraph, frame_elements};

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

/// gridPhase where Go's inlined `t` is the product `a*b` (FNMSUBD).
fn fused_phase(a: f64, b: f64, start: f64, end: f64) -> f64 {
    0f64.max(1f64.min(go_fnmsub(a, b, start) / (end - start)))
}

fn shape_map(shapes: &[TargetShape]) -> HashMap<&str, &TargetShape> {
    shapes.iter().map(|s| (s.id.as_str(), s)).collect()
}

/// sameBoardCanvas: the root label stores the board name and is never
/// painted on the canvas.
pub(super) fn same_board_canvas(prev: &TargetDiagram, next: &TargetDiagram) -> bool {
    let mut root = prev.root.clone();
    root.label.clone_from(&next.root.label);
    root == next.root
        && prev.legend == next.legend
        && prev.font_family == next.font_family
        && prev.mono_font_family == next.mono_font_family
}

/// A step's structural plan (the reveal and SQL row parts of
/// boardTransitionPlan).
pub(super) struct StructuralPlan {
    pub(super) reveal: Option<BoardReveal>,
    pub(super) sql_rows: Option<SqlRowReveal>,
    pub(super) cost: i64,
}

/// planStructuralStep, restricted to the ported planners. `None` is both
/// Go's empty plan and a step that an unported planner could claim.
pub(super) fn plan_structural_step(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
    sketch: bool,
) -> Option<StructuralPlan> {
    // planSequenceTrace (not ported) only plans steps with sequence messages.
    if !sketch && (prev_graph.any_sequence || next_graph.any_sequence) {
        return None;
    }
    let no_tweens = next.tween_frame_slice().is_empty();
    let sql_rows = no_tweens.then(|| plan_sql_row_reveal(prev, next)).flatten();
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
    let deletion = prev_shapes.len() > next_shapes.len() || prev_edges.len() > next_edges.len();
    let mut reveal = None;
    if prev_shapes.is_empty()
        && !next_shapes.is_empty()
        && no_tweens
        && !next_graph.root_grid
        && !next_graph.root_sequence
        && same_board_canvas(prev, next)
    {
        // planBoardReveal(...).ordinaryLeaves: every new leaf is a birth.
        return None;
    } else if deletion && no_tweens && sql_rows.is_none() {
        // planBoardDeparture is not ported.
        return None;
    } else if next.layout_continuity && no_tweens && sql_rows.is_none() {
        if may_transfer(prev, next, prev_graph, next_graph) {
            return None;
        }
        reveal = match build_board_reveal(prev, next, next_graph) {
            Reveal::Plan(plan) => Some(plan),
            Reveal::None => None,
            Reveal::Unported => return None,
        };
        if !sketch && may_outline(prev, next_graph) {
            return None;
        }
    }
    (reveal.is_some() || sql_rows.is_some()).then(|| StructuralPlan {
        reveal,
        sql_rows,
        cost: frame_elements(prev) + frame_elements(next),
    })
}

fn is_container(graph: &TransitionGraph) -> Vec<bool> {
    let mut containers = vec![false; graph.objects.len()];
    for object in &graph.objects {
        if let Some(parent) = object.parent {
            containers[parent] = true;
        }
    }
    containers
}

/// newBoardTransfer (not ported) needs equal shape and connection counts
/// and exactly one new subtree root.
fn may_transfer(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
) -> bool {
    if prev.shape_slice().len() != next.shape_slice().len()
        || next.shape_slice().len() > 40
        || prev.connection_slice().len() != next.connection_slice().len()
        || next.connection_slice().len() > 48
    {
        return false;
    }
    let old: HashSet<&str> = prev_graph
        .objects
        .iter()
        .map(|o| o.abs_id.as_str())
        .collect();
    next_graph.objects.iter().any(|n| {
        !old.contains(n.abs_id.as_str())
            && n.parent
                .is_none_or(|parent| old.contains(next_graph.objects[parent].abs_id.as_str()))
    })
}

/// planBoardOutline (not ported) needs a new container.
fn may_outline(prev: &TargetDiagram, next_graph: &TransitionGraph) -> bool {
    let before = shape_map(prev.shape_slice());
    let containers = is_container(next_graph);
    next_graph
        .objects
        .iter()
        .zip(containers)
        .any(|(n, container)| container && !before.contains_key(n.abs_id.as_str()))
}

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
        if to.shape_type != "sql_table" || columns(to).len() == columns(from).len() {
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

/// boardReveal, restricted to new connections between surviving shapes.
pub(super) struct BoardReveal {
    wires: HashMap<String, BoardTrace>,
    end: f64,
}

/// boardTrace.
struct BoardTrace {
    start: f64,
    end: f64,
    backwards: bool,
    points: Vec<geo::Point>,
    lengths: Vec<f64>,
    min_draw: f64,
}

enum Reveal {
    Plan(BoardReveal),
    None,
    Unported,
}

fn same_route(a: &TargetConnection, b: &TargetConnection) -> bool {
    let (a, b) = (
        a.route.as_deref().unwrap_or_default(),
        b.route.as_deref().unwrap_or_default(),
    );
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.is_some() && b.is_some() && a == b)
}

/// buildBoardReveal (not departing).
fn build_board_reveal(prev: &TargetDiagram, next: &TargetDiagram, g: &TransitionGraph) -> Reveal {
    let (prev_shapes, next_shapes) = (prev.shape_slice(), next.shape_slice());
    let (prev_edges, next_edges) = (prev.connection_slice(), next.connection_slice());
    if next_shapes.len() > 256
        || next_edges.len() > 256
        || prev_shapes.len() > next_shapes.len()
        || prev_edges.len() > next_edges.len()
    {
        return Reveal::None;
    }
    let shapes = shape_map(next_shapes);
    let mut depth: HashMap<&str, i64> = HashMap::with_capacity(shapes.len());
    let mut queue: Vec<&str> = Vec::new();
    for s in prev_shapes {
        match shapes.get(s.id.as_str()) {
            Some(n) if n.shape_type == s.shape_type && same_slot(s, n) => {}
            _ => return Reveal::None,
        }
        depth.insert(&s.id, 0);
        queue.push(&s.id);
    }
    let old_edges: HashMap<&str, &TargetConnection> =
        prev_edges.iter().map(|e| (e.id.as_str(), e)).collect();
    let mut added: Vec<&TargetConnection> = Vec::new();
    let mut links: HashMap<&str, Vec<&TargetConnection>> = HashMap::new();
    let mut common = 0;
    for e in next_edges {
        if let Some(old) = old_edges.get(e.id.as_str()) {
            if e.src != old.src
                || e.dst != old.dst
                || e.is_curve != old.is_curve
                || !same_route(e, old)
            {
                return Reveal::None;
            }
            common += 1;
            continue;
        }
        if e.opacity.0 == 0.0 {
            continue;
        }
        let route = e.route.as_deref().unwrap_or_default();
        if e.is_curve
            || route.len() < 2
            || route.iter().any(Option::is_none)
            || !shapes.contains_key(e.src.as_str())
            || !shapes.contains_key(e.dst.as_str())
        {
            return Reveal::None;
        }
        added.push(e);
        links.entry(&e.src).or_default().push(e);
        links.entry(&e.dst).or_default().push(e);
    }
    if common != old_edges.len() {
        return Reveal::None;
    }
    let mut arrival: HashMap<&str, &TargetConnection> = HashMap::new();
    let mut i = 0;
    while i < queue.len() {
        let id = queue[i];
        for &e in links.get(id).map_or(&[][..], Vec::as_slice) {
            let to = if id == e.dst {
                e.src.as_str()
            } else {
                e.dst.as_str()
            };
            if depth.contains_key(to) {
                continue;
            }
            depth.insert(to, depth[id] + 1);
            arrival.insert(to, e);
            queue.push(to);
        }
        i += 1;
    }
    let containers = is_container(g);
    for (n, container) in g.objects.iter().zip(containers) {
        if container {
            continue;
        }
        let Some(s) = shapes.get(n.abs_id.as_str()) else {
            continue;
        };
        if s.opacity.0 == 0.0 || depth.get(n.abs_id.as_str()) == Some(&0) {
            continue;
        }
        // A new leaf's birth (boardBirth and popClearance) is not ported.
        return Reveal::Unported;
    }
    let mut reveal = BoardReveal {
        wires: HashMap::new(),
        end: 0.0,
    };
    let widths: HashMap<&str, f64> = next_shapes
        .iter()
        .map(|s| (s.id.as_str(), s.rendered_stroke_width()))
        .collect();
    for &e in &added {
        let mut backwards = e.dst_arrow == "none" && e.src_arrow != "none";
        // No births are planned, so both endpoint birth ends are zero.
        let mut start = 0.0;
        let mut end = start + 0.8;
        for id in [e.src.as_str(), e.dst.as_str()] {
            if arrival.get(id).is_some_and(|&a| std::ptr::eq(a, e)) {
                backwards = e.src == id;
                start = (depth[id] - 1) as f64;
                end = start + 0.50;
                break;
            }
        }
        let Some(mut wire) = BoardTrace::new(e, backwards, start, end) else {
            return Reveal::None;
        };
        if backwards && e.stroke_dash.0 > 0.0 && !e.animated {
            // Pinned dash phases (traceShapeWidths.length) are not ported.
            return Reveal::Unported;
        }
        wire.measure(e, &widths);
        reveal.wires.insert(e.id.clone(), wire);
        reveal.end = reveal.end.max(end);
    }
    if reveal.end == 0.0 {
        return Reveal::None;
    }
    Reveal::Plan(reveal)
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
            min_draw: (src_width + dst_width).max(2.0 * stroke),
        })
    }

    /// boardTrace.measure, without a pinned dash length.
    fn measure(&mut self, e: &TargetConnection, widths: &HashMap<&str, f64>) {
        let route = route_points(e).unwrap_or_default();
        let path = ConnectionPath {
            point: |i: usize| route[i],
            len: route.len(),
            is_curve: e.is_curve,
            border_radius: e.border_radius.0,
            stroke_width: e.rendered_stroke_width(),
            src_arrow: &e.src_arrow,
            dst_arrow: &e.dst_arrow,
            src_width: widths.get(e.src.as_str()).copied().unwrap_or(0.0),
            dst_width: widths.get(e.dst.as_str()).copied().unwrap_or(0.0),
            motion_tip: &e.motion_tip,
        };
        let (src, dst) = path.adjustments();
        let insets = hypot(src.x, src.y) + hypot(dst.x, dst.y);
        // The inset centerline must point forward, even between thick node borders.
        // Two markers also need room for their combined artwork inside that line.
        let mut shaft = e.rendered_stroke_width();
        if e.src_arrow != "none" && e.dst_arrow != "none" {
            shaft = self.min_draw;
        }
        self.min_draw = self.min_draw.max(insets + shaft);
    }

    fn total(&self) -> f64 {
        self.lengths[self.lengths.len() - 1]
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

impl BoardReveal {
    /// boardReveal.apply with no planned births.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, progress: f64) {
        let Some(connections) = frame.connections.take() else {
            return;
        };
        let mut result: Vec<TargetConnection> = Vec::with_capacity(connections.len());
        for mut e in connections.iter().cloned() {
            if let Some(wire) = self.wires.get(&e.id) {
                let t = fused_phase(progress, self.end, wire.start, wire.end);
                let fraction = wire.travel(t);
                if t < 1.0 && !wire.apply_prefix(&mut e, fraction) {
                    continue;
                }
                // Labels and badges use the full route for placement.
                if t < 1.0 {
                    e.label = String::new();
                    e.icon = None;
                    e.src_label = None;
                    e.dst_label = None;
                    // The click and hover regions belong to the caption's box.
                    e.link = String::new();
                    e.pretty_link = String::new();
                    e.tooltip = String::new();
                    // Do not let a full-size marker overwhelm a tiny first segment.
                    if fraction * wire.total() < wire.min_draw {
                        continue;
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
}
