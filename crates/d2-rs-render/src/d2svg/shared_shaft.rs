// Port of d2target SharedShaftGroups and SharedShaftPath (shared_shafts.go)
// and of the d2svg sharedShaftPaths/drawSharedShaft painter
// (d2renderers/d2svg/shared_shafts.go). Overlapping connections with the same
// paint are drawn once as a `shared-shaft` group; each member keeps its own
// path with a hidden stroke for markers and interaction.

use std::collections::{BTreeMap, HashMap};

use d2_rs_core::stable_sort::StableSort;
use num_rational::BigRational;
use num_traits::ToPrimitive;

use super::connection::{ConnectionPath, PathCommand};
use super::element::{ThemableElement, Theme};
use super::geo::Point;
use super::markup::{attr, trusted_fragment};
use super::svgtext::format_float;
use crate::target::TargetConnection;

/// d2target.ConnectionPathCommand. `S` stores the preceding line end as `c1`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShaftCmd {
    pub(crate) kind: u8,
    pub(crate) c1: Point,
    pub(crate) c2: Point,
    pub(crate) end: Point,
}

impl ShaftCmd {
    pub(crate) fn to(kind: u8, end: Point) -> Self {
        Self {
            kind,
            c1: Point::default(),
            c2: Point::default(),
            end,
        }
    }
}

/// d2target.Connection.PathCommands with the arrowhead adjustments applied.
pub(crate) fn path_commands<P: Fn(usize) -> Point>(path: &ConnectionPath<'_, P>) -> Vec<ShaftCmd> {
    let mut out = Vec::new();
    let mut from = Point::default();
    path.visit(path.adjustments(), |command| {
        let cmd = match command {
            PathCommand::Move(p) => ShaftCmd::to(b'M', p),
            PathCommand::Line(p) => ShaftCmd::to(b'L', p),
            PathCommand::Cubic(c1, c2, end) => ShaftCmd {
                kind: b'C',
                c1,
                c2,
                end,
            },
            PathCommand::SmoothCubic(c2, end) => ShaftCmd {
                kind: b'S',
                c1: from,
                c2,
                end,
            },
        };
        from = cmd.end;
        out.push(cmd);
        true
    });
    out
}

/// d2svg.sharedShaft: only the first member paints the shared geometry.
#[derive(Clone, Debug, Default)]
pub(crate) struct SharedShaft {
    pub(crate) path: Vec<ShaftCmd>,
    pub(crate) last: bool,
}

/// d2svg.sharedShaftPaths. `eligible` is Go's veto: not border-owned, no
/// crossing effect, shareable classes and an opaque stroke in every theme.
pub(crate) fn shared_shaft_paths(
    connections: &[TargetConnection],
    commands: &[Vec<ShaftCmd>],
    eligible: impl Fn(usize) -> bool,
) -> HashMap<usize, SharedShaft> {
    let groups = shared_shaft_groups(connections, commands, eligible);
    let mut shafts = HashMap::new();
    for (first, members) in groups {
        for &i in &members[1..] {
            shafts.insert(i, SharedShaft::default());
        }
        let path = shared_shaft_path(commands, &members);
        shafts.insert(first, SharedShaft { path, last: false });
        shafts.entry(members[members.len() - 1]).or_default().last = true;
    }
    shafts
}

/// d2target.Connection.canShareShaft.
pub(crate) fn can_share_shaft(c: &TargetConnection) -> bool {
    c.opacity.0 == 1.0
        && c.rendered_stroke_width() > 0.0
        && c.stroke_dash.0 == 0.0
        && !c.animated
        && c.label.is_empty()
        && c.src_label.is_none()
        && c.dst_label.is_none()
        && c.tooltip.is_empty()
        && !c.has_static_icon()
        && c.icon_animation.is_none()
        && c.annotation.is_none()
        && c.motion_clip.is_none()
        && c.motion_label.is_none()
        && c.motion_tip.is_empty()
        && c.motion_dash_offset.0 == 0.0
}

/// d2target.solidMarker.
pub(crate) fn solid_marker(arrow: &str) -> bool {
    matches!(
        arrow,
        "none" | "arrow" | "triangle" | "line" | "filled-circle" | "filled-diamond" | "filled-box"
    )
}

fn opaque_paint(stroke: &str) -> bool {
    super::color::is_theme_color(stroke) || super::shared_stroke::is_opaque_literal(stroke)
}

/// d2target.SharedShaftGroups. Keys are the first paint position of each group.
fn shared_shaft_groups(
    connections: &[TargetConnection],
    commands: &[Vec<ShaftCmd>],
    eligible: impl Fn(usize) -> bool,
) -> BTreeMap<usize, Vec<usize>> {
    let mut groups = BTreeMap::new();
    if connections.len() < 2 {
        return groups;
    }
    let mut runs: HashMap<i64, Vec<usize>> = HashMap::new();
    let mut paints: HashMap<&str, bool> = HashMap::new();
    let flush =
        |runs: &mut HashMap<i64, Vec<usize>>, z: i64, groups: &mut BTreeMap<usize, Vec<usize>>| {
            if let Some(run) = runs.get_mut(&z) {
                if run.len() > 1 {
                    group_shaft_run(commands, run, groups);
                }
                run.clear();
            }
        };
    for (i, c) in connections.iter().enumerate() {
        if !can_share_shaft(c) || !eligible(i) {
            flush(&mut runs, c.z_index, &mut groups);
            continue;
        }
        let opaque = *paints
            .entry(c.stroke.as_str())
            .or_insert_with(|| opaque_paint(&c.stroke));
        if !opaque {
            flush(&mut runs, c.z_index, &mut groups);
            continue;
        }
        if let Some(&prev) = runs.get(&c.z_index).and_then(|run| run.last()) {
            let prev = &connections[prev];
            if c.stroke != prev.stroke
                || c.rendered_stroke_width() != prev.rendered_stroke_width()
                || !c.classes.iter().eq(prev.classes.iter())
            {
                flush(&mut runs, c.z_index, &mut groups);
            }
        }
        runs.entry(c.z_index).or_default().push(i);
        // Keep subsequent shafts in front of markers with a background fill.
        if !solid_marker(&c.src_arrow) || !solid_marker(&c.dst_arrow) {
            flush(&mut runs, c.z_index, &mut groups);
        }
    }
    let zs: Vec<i64> = runs.keys().copied().collect();
    for z in zs {
        flush(&mut runs, z, &mut groups);
    }
    groups
}

/// d2target.groupShaftRun: connected components by sweeping each line.
fn group_shaft_run(
    commands: &[Vec<ShaftCmd>],
    run: &[usize],
    groups: &mut BTreeMap<usize, Vec<usize>>,
) {
    let mut lines = ShaftLines::default();
    let mut curves = ShaftCurves::default();
    let mut parent: Vec<usize> = (0..run.len()).collect();
    fn root(parent: &mut [usize], mut i: usize) -> usize {
        while i != parent[i] {
            parent[i] = parent[parent[i]];
            i = parent[i];
        }
        i
    }
    let mut shared = false;
    let mut join = |parent: &mut Vec<usize>, a: usize, b: usize| {
        if a == b {
            return;
        }
        shared = true;
        let (i, j) = (root(parent, a), root(parent, b));
        parent[i.max(j)] = i.min(j);
    };
    for (i, &index) in run.iter().enumerate() {
        let mut start = Point::default();
        for cmd in &commands[index] {
            if cmd.kind != b'M' && !lines.add(start, cmd, i) {
                let (owner, is_shared) = curves.claim(start, cmd, i);
                if is_shared {
                    join(&mut parent, owner, i);
                }
            }
            start = cmd.end;
        }
    }
    lines.overlaps(|_, a, b| join(&mut parent, a.index, b.index));
    if !shared {
        return;
    }
    // A renderer can share its mask only when the component is contiguous
    // in paint order. Leave interleaved components on their original paths.
    let mut counts = vec![0usize; run.len()];
    for i in 0..run.len() {
        counts[root(&mut parent, i)] += 1;
    }
    let mut i = 0;
    while i < run.len() {
        let first = root(&mut parent, i);
        let mut end = i + 1;
        while end < run.len() && root(&mut parent, end) == first {
            end += 1;
        }
        if end - i > 1 && end - i == counts[first] {
            groups.insert(run[i], run[i..end].to_vec());
        }
        i = end;
    }
}

fn bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

fn point_key(p: Point) -> (u64, u64) {
    (bits(p.x), bits(p.y))
}

/// A cubic's four points describe its complete geometry in either direction.
/// Keep the first paint, including any original retraces within that same path.
#[derive(Default)]
struct ShaftCurves(HashMap<[(u64, u64); 4], usize>);

impl ShaftCurves {
    fn claim(&mut self, start: Point, cmd: &ShaftCmd, index: usize) -> (usize, bool) {
        if cmd.kind == b'L' || (start == cmd.end && start == cmd.c1 && start == cmd.c2) {
            return (0, false);
        }
        let key = cubic_key(start, cmd.c1, cmd.c2, cmd.end);
        if let Some(&owner) = self.0.get(&key) {
            return (owner, owner != index);
        }
        self.0.insert(key, index);
        (index, false)
    }
}

fn cubic_key(a: Point, b: Point, c: Point, d: Point) -> [(u64, u64); 4] {
    if a.compare(&d) > 0 || (a == d && b.compare(&c) > 0) {
        [point_key(d), point_key(c), point_key(b), point_key(a)]
    } else {
        [point_key(a), point_key(b), point_key(c), point_key(d)]
    }
}

/// d2target.shaftLine: h, v, or d. Diagonals are binned by rounded slope.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ShaftLine {
    axis: u8,
    at: u64,
}

impl ShaftLine {
    pub(crate) fn coord(self, p: Point) -> f64 {
        if self.axis == b'v' { p.y } else { p.x }
    }
}

fn rat(v: f64) -> BigRational {
    BigRational::from_float(v).expect("finite route coordinate")
}

/// d2target.exactDiagonal: the exact slope and intercept through a and b.
fn exact_diagonal(a: Point, b: Point) -> (BigRational, BigRational) {
    let ax = rat(a.x);
    let slope = (rat(b.y) - rat(a.y)) / (rat(b.x) - &ax);
    let intercept = rat(a.y) - &ax * &slope;
    (slope, intercept)
}

fn line_through(a: Point, b: Point) -> ShaftLine {
    if a.x == b.x {
        return ShaftLine {
            axis: b'v',
            at: bits(a.x),
        };
    }
    if a.y == b.y {
        return ShaftLine {
            axis: b'h',
            at: bits(a.y),
        };
    }
    // Sterbenz's lemma guarantees exact subtraction for nearby magnitudes.
    fn exact_difference(mut x: f64, mut y: f64) -> bool {
        if x < 0.0 {
            (x, y) = (-x, -y);
        }
        x == 0.0 || y == 0.0 || (x / 2.0 <= y && y / 2.0 <= x)
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if exact_difference(a.x, b.x) && exact_difference(a.y, b.y) {
        return ShaftLine {
            axis: b'd',
            at: bits(dy / dx),
        };
    }
    let (slope, _) = exact_diagonal(a, b);
    ShaftLine {
        axis: b'd',
        at: bits(slope.to_f64().unwrap_or(f64::NAN)),
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ShaftSpan {
    pub(crate) lo: Point,
    pub(crate) hi: Point,
    pub(crate) index: usize,
}

#[derive(Default)]
pub(crate) struct ShaftLines {
    lines: HashMap<ShaftLine, Vec<ShaftSpan>>,
}

impl ShaftLines {
    /// d2target.shaftLines.add. Cubics with collinear controls inside their
    /// chord cover the same segment as a line.
    pub(crate) fn add(&mut self, start: Point, cmd: &ShaftCmd, index: usize) -> bool {
        let end = cmd.end;
        if start == end {
            return false;
        }
        let line = line_through(start, end);
        let (mut lo, mut hi) = (start, end);
        if line.coord(lo) > line.coord(hi) {
            std::mem::swap(&mut lo, &mut hi);
        }
        if cmd.kind != b'L' {
            for p in [cmd.c1, cmd.c2] {
                if p == start || p == end {
                    continue;
                }
                if line_through(start, p) != line
                    || line.coord(p) < line.coord(lo)
                    || line.coord(p) > line.coord(hi)
                    || (line.axis == b'd' && exact_diagonal(start, p) != exact_diagonal(start, end))
                {
                    return false;
                }
            }
        }
        self.lines
            .entry(line)
            .or_default()
            .push(ShaftSpan { lo, hi, index });
        true
    }

    /// d2target.shaftLines.eachRepeatedLine. Spans keep their paint order.
    pub(crate) fn each_repeated_line(&self, mut visit: impl FnMut(ShaftLine, &[ShaftSpan])) {
        for (&line, spans) in self.lines.iter() {
            if spans.len() < 2 {
                continue;
            }
            if line.axis != b'd' {
                visit(line, spans);
                continue;
            }
            // A shared rounded slope alone cannot prove collinearity.
            let mut exact: Vec<((BigRational, BigRational), Vec<ShaftSpan>)> = Vec::new();
            for s in spans.iter() {
                let key = exact_diagonal(s.lo, s.hi);
                match exact.iter_mut().find(|(k, _)| *k == key) {
                    Some((_, same)) => same.push(*s),
                    None => exact.push((key, vec![*s])),
                }
            }
            for (_, same) in exact {
                if same.len() > 1 {
                    visit(line, &same);
                }
            }
        }
    }

    /// Each set of overlapping intervals has one owner. Touching at a single
    /// point does not qualify. Stable ties keep the first coincident segment.
    fn overlaps(&mut self, mut visit: impl FnMut(ShaftLine, ShaftSpan, ShaftSpan)) {
        self.each_repeated_line(|line, spans| {
            let mut spans = spans.to_vec();
            sweep_shaft_line(line, &mut spans, &mut visit);
        });
    }
}

fn sweep_shaft_line(
    line: ShaftLine,
    spans: &mut [ShaftSpan],
    visit: &mut impl FnMut(ShaftLine, ShaftSpan, ShaftSpan),
) {
    spans.stable_sort_by(|a, b| {
        line.coord(a.lo)
            .partial_cmp(&line.coord(b.lo))
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                line.coord(b.hi)
                    .partial_cmp(&line.coord(a.hi))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let mut owner = spans[0];
    let mut end = line.coord(owner.hi);
    for &next in &spans[1..] {
        if line.coord(next.lo) < end {
            visit(line, owner, next);
            end = end.max(line.coord(next.hi));
        } else {
            owner = next;
            end = line.coord(next.hi);
        }
    }
}

/// d2target.SharedShaftPath: shared straight spans and identical cubic bends
/// painted once, as absolute M, L and C commands.
fn shared_shaft_path(commands: &[Vec<ShaftCmd>], indices: &[usize]) -> Vec<ShaftCmd> {
    struct Step {
        start: Point,
        cmd: ShaftCmd,
        skip: bool,
    }
    let mut steps: Vec<Step> = Vec::new();
    let mut lines = ShaftLines::default();
    let mut curves = ShaftCurves::default();
    for &i in indices {
        let mut start = Point::default();
        for &cmd in &commands[i] {
            let mut s = Step {
                start,
                cmd,
                skip: false,
            };
            if cmd.kind != b'M' {
                if lines.add(start, &cmd, steps.len()) {
                    s.cmd = ShaftCmd::to(b'L', cmd.end);
                } else if start == cmd.end
                    && (cmd.kind == b'L' || (start == cmd.c1 && start == cmd.c2))
                {
                    s.skip = true;
                } else {
                    s.cmd.kind = b'C';
                    s.skip = curves.claim(start, &cmd, i).1;
                }
            }
            steps.push(s);
            start = cmd.end;
        }
    }
    // Extend the owner's shaft over the entire interval. Splitting it into
    // abutting subpaths would introduce two round caps inside a straight line.
    lines.overlaps(|line, owner, next| {
        steps[next.index].skip = true;
        let wire = &mut steps[owner.index];
        let end = if line.coord(wire.start) > line.coord(wire.cmd.end) {
            &mut wire.start
        } else {
            &mut wire.cmd.end
        };
        if line.coord(next.hi) > line.coord(*end) {
            *end = next.hi;
        }
    });
    let mut out = Vec::new();
    let mut pen = Point::default();
    let mut moved = true;
    for s in &steps {
        if s.cmd.kind == b'M' {
            moved = true;
            continue;
        }
        if s.skip {
            continue;
        }
        if moved || pen != s.start {
            out.push(ShaftCmd::to(b'M', s.start));
        }
        out.push(s.cmd);
        moved = false;
        pen = s.cmd.end;
    }
    out
}

/// d2svg.serializePath.
fn serialize_path(commands: &[ShaftCmd]) -> String {
    let mut path = String::new();
    let point = |path: &mut String, p: Point| {
        path.push(' ');
        path.push_str(&format_float(p.x));
        path.push(' ');
        path.push_str(&format_float(p.y));
    };
    for cmd in commands {
        if !path.is_empty() {
            path.push(' ');
        }
        path.push(cmd.kind as char);
        if cmd.kind == b'C' {
            point(&mut path, cmd.c1);
        }
        if cmd.kind == b'C' || cmd.kind == b'S' {
            point(&mut path, cmd.c2);
        }
        point(&mut path, cmd.end);
    }
    path
}

/// d2svg.drawSharedShaft.
pub(crate) fn draw_shared_shaft(
    w: &mut String,
    c: &TargetConnection,
    commands: &[ShaftCmd],
    theme: Option<&Theme>,
) {
    // Preserve the authored parent classes and the standard stroke caps and
    // joins. Only the original interactive edges are exposed as path.connection.
    if !c.classes.is_empty() {
        let classes: Vec<&str> = c.classes.iter().map(String::as_str).collect();
        w.push_str(&format!(
            r#"<g class="{}">"#,
            super::markup::escape_attribute(classes.join(" "))
        ));
    }
    let mut group = ThemableElement::new("g", theme);
    group.class_name = "shared-shaft connection".into();
    group.stroke = c.stroke.clone();
    group.fill = "none".into();
    group.style = c.css_style();
    group.add_attributes([attr("pointer-events", "none")]);
    // Browsers can antialias an isolated straight line differently from
    // a compound path. Paint each remaining contour separately.
    let mut paths = String::new();
    let mut start = 0;
    for i in 1..=commands.len() {
        if i == commands.len() || commands[i].kind == b'M' {
            let d = serialize_path(&commands[start..i]);
            paths.push_str(&format!(
                r#"<path d="{}"/>"#,
                super::markup::escape_attribute(d)
            ));
            start = i;
        }
    }
    group.set_inner_svg(trusted_fragment(paths));
    w.push_str(&group.render());
    if !c.classes.is_empty() {
        w.push_str("</g>");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(points: &[(f64, f64)]) -> Vec<ShaftCmd> {
        let mut out = vec![ShaftCmd::to(b'M', Point::new(points[0].0, points[0].1))];
        out.extend(
            points[1..]
                .iter()
                .map(|p| ShaftCmd::to(b'L', Point::new(p.0, p.1))),
        );
        out
    }

    #[test]
    fn overlapping_branches_share_one_painted_trunk() {
        // d2target.SharedShaftPath: a -> b and a -> c leave along one trunk.
        let commands = vec![
            route(&[(0.0, 0.0), (0.0, 50.0), (-30.0, 50.0), (-30.0, 90.0)]),
            route(&[(0.0, 0.0), (0.0, 50.0), (30.0, 50.0), (30.0, 90.0)]),
        ];
        let mut parent = BTreeMap::new();
        group_shaft_run(&commands, &[0, 1], &mut parent);
        assert_eq!(parent.get(&0), Some(&vec![0, 1]));
        let path = shared_shaft_path(&commands, &[0, 1]);
        let moves = path.iter().filter(|cmd| cmd.kind == b'M').count();
        // The trunk is painted once, so the second route does not restart at (0, 0).
        assert_eq!(
            path.iter()
                .filter(|cmd| cmd.end == Point::new(0.0, 50.0))
                .count(),
            2
        );
        assert!(moves >= 2);
    }

    #[test]
    fn disjoint_routes_do_not_share() {
        let commands = vec![
            route(&[(0.0, 0.0), (0.0, 50.0)]),
            route(&[(10.0, 0.0), (10.0, 50.0)]),
        ];
        let mut groups = BTreeMap::new();
        group_shaft_run(&commands, &[0, 1], &mut groups);
        assert!(groups.is_empty());
    }

    #[test]
    fn collinear_diagonals_overlap_exactly() {
        let commands = vec![
            route(&[(0.0, 0.0), (30.0, 60.0)]),
            route(&[(15.0, 30.0), (45.0, 90.0)]),
        ];
        let mut groups = BTreeMap::new();
        group_shaft_run(&commands, &[0, 1], &mut groups);
        assert_eq!(groups.get(&0), Some(&vec![0, 1]));
    }
}
