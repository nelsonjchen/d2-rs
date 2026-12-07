// SPDX-License-Identifier: MPL-2.0
//! d2lint.Motion (d2lint/motion.go, d2lint/labels.go): advisory review of a
//! sampled playback timeline against the source graph of each board.

use super::{TargetConnection, TargetDiagram, TargetShape};
use std::collections::{BTreeMap, HashMap, HashSet};

/// A one-based source position (d2ast.Range start).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct SourcePosition {
    pub path: String,
    pub line: i64,
    pub column: i64,
}

/// d2graph.Object facts: AbsID, parent, Label.MapKey and Style.Opacity.MapKey.
#[derive(Clone, Debug, Default)]
pub struct SourceObject {
    pub abs_id: String,
    /// Index into the board's objects; None for a child of the root.
    pub parent: Option<usize>,
    pub label_key: Option<SourcePosition>,
    pub opacity_key: Option<SourcePosition>,
}

/// d2graph.Edge facts.
#[derive(Clone, Debug, Default)]
pub struct SourceEdge {
    pub abs_id: String,
    pub label_key: Option<SourcePosition>,
    pub opacity_key: Option<SourcePosition>,
}

/// A literal null in a board's own AST (d2lint indexRemovals). `chain` holds
/// the lowercased AbsID of every enclosing key; the last one is removed.
#[derive(Clone, Debug, Default)]
pub struct SourceRemoval {
    pub chain: Vec<String>,
    pub key: SourcePosition,
}

/// One compiled board's d2graph.Graph, as far as the review consults it.
#[derive(Clone, Debug, Default)]
pub struct SourceBoard {
    /// Board path components, for example `["steps", "1"]`.
    pub parts: Vec<String>,
    /// d2format board path, `root` for the root.
    pub label: String,
    /// Graph.BoardRange.
    pub range: SourcePosition,
    pub objects: Vec<SourceObject>,
    pub edges: Vec<SourceEdge>,
    /// Root.Annotation, with its Label.MapKey.
    pub annotation: Option<Option<SourcePosition>>,
    pub removals: Vec<SourceRemoval>,
}

/// d2lint.Diagnostic.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Diagnostic {
    pub path: String,
    pub line: i64,
    pub column: i64,
    pub board: String,
    pub code: String,
    pub object: String,
    pub message: String,
}

struct Board<'a> {
    diagram: &'a TargetDiagram,
    source: &'a SourceBoard,
    layer: String,
    base: Option<usize>,
}

impl Board<'_> {
    fn diagnostic(
        &self,
        code: &str,
        object: &str,
        message: String,
        key: Option<&SourcePosition>,
    ) -> Diagnostic {
        let position = key.unwrap_or(&self.source.range);
        Diagnostic {
            path: position.path.clone(),
            line: position.line,
            column: position.column,
            board: self.source.label.clone(),
            code: code.to_owned(),
            object: object.to_owned(),
            message,
        }
    }
}

type Shapes<'a> = HashMap<&'a str, &'a TargetShape>;

fn shape_index(diagram: &TargetDiagram) -> Shapes<'_> {
    diagram
        .shapes_slice()
        .iter()
        .map(|shape| (shape.id.as_str(), shape))
        .collect()
}

fn rendered_position(shape: &TargetShape) -> (f64, f64) {
    let mut position = (shape.pos.x as f64, shape.pos.y as f64);
    if let Some(offset) = &shape.motion_offset {
        position.0 += offset.x.0;
        position.1 += offset.y.0;
    }
    position
}

fn visible(shape: Option<&TargetShape>) -> bool {
    let Some(shape) = shape else { return false };
    if shape.opacity.0 <= 0.0 {
        return false;
    }
    if let Some(clip) = &shape.motion_clip {
        let (x, y) = rendered_position(shape);
        return clip.width > 0
            && clip.height > 0
            && x < clip.x as f64 + clip.width as f64
            && (clip.x as f64) < x + shape.width as f64
            && y < clip.y as f64 + clip.height as f64
            && (clip.y as f64) < y + shape.height as f64;
    }
    true
}

fn edge_label_visible(connection: &TargetConnection) -> bool {
    connection.opacity.0 > 0.0
        && connection
            .motion_label
            .as_ref()
            .is_none_or(|label| label.opacity.0 > 0.0)
}

/// d2lint findStarts: each shape's first visible change, counted once.
fn find_starts<'a>(
    before: &Shapes<'a>,
    after: &Shapes<'a>,
    ms: i64,
    starts: &mut HashMap<&'a str, i64>,
) {
    for (id, shape) in after {
        if starts.contains_key(id) {
            continue;
        }
        let old = before.get(id).copied();
        let (was, now) = (visible(old), visible(Some(shape)));
        let changed = was != now
            || was
                && old.is_some_and(|old| {
                    rendered_position(old) != rendered_position(shape)
                        || old.width != shape.width
                        || old.height != shape.height
                        || old.opacity != shape.opacity
                        || old.fill != shape.fill
                        || old.stroke != shape.stroke
                        || old.animated != shape.animated
                        || old.rendered_stroke_width() != shape.rendered_stroke_width()
                        || old.stroke_dash != shape.stroke_dash
                        || old.border_radius != shape.border_radius
                        || old.label != shape.label
                        || !shape.label.is_empty()
                            && (old.font_size != shape.font_size || old.color != shape.color)
                });
        if changed {
            starts.insert(id, ms);
        }
    }
    for (id, shape) in before {
        if !starts.contains_key(id) && !after.contains_key(id) && visible(Some(shape)) {
            starts.insert(id, ms);
        }
    }
}

fn crowded(starts: &HashMap<&str, i64>) -> usize {
    let mut times: Vec<i64> = starts.values().copied().collect();
    times.sort_unstable();
    let (mut maximum, mut first) = (0, 0);
    for (i, t) in times.iter().enumerate() {
        while t - times[first] > 200 {
            first += 1;
        }
        maximum = maximum.max(i - first + 1);
    }
    maximum
}

fn child_counts(source: &SourceBoard) -> (usize, Vec<usize>) {
    let mut counts = vec![0; source.objects.len()];
    let mut root = 0;
    for object in &source.objects {
        match object.parent {
            Some(parent) if parent < counts.len() => counts[parent] += 1,
            _ => root += 1,
        }
    }
    (root, counts)
}

/// d2lint replacements: one removed and one added leaf in a container.
fn replacements(
    board: &Board<'_>,
    base: &Board<'_>,
    old: &Shapes<'_>,
    now: &Shapes<'_>,
) -> Vec<Diagnostic> {
    let base_counts = child_counts(base.source);
    let counts = child_counts(board.source);
    let mut groups: BTreeMap<(String, String), (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    for (source, children, shapes, other, added) in [
        (base.source, &base_counts.1, old, now, false),
        (board.source, &counts.1, now, old, true),
    ] {
        for (index, object) in source.objects.iter().enumerate() {
            let shape = shapes.get(object.abs_id.as_str()).copied();
            if !visible(shape) || other.contains_key(object.abs_id.as_str()) || children[index] != 0
            {
                continue;
            }
            let parent = object
                .parent
                .and_then(|parent| source.objects.get(parent))
                .map(|parent| parent.abs_id.clone())
                .unwrap_or_default();
            let pair = groups
                .entry((parent, shape.unwrap().shape_type.clone()))
                .or_default();
            if added {
                pair.0.push(index);
            } else {
                pair.1.push(index);
            }
        }
    }
    let mut out = Vec::new();
    let mut removals: Option<HashMap<String, &SourcePosition>> = None;
    for (added, removed) in groups.values() {
        if added.len() != 1 || removed.len() != 1 {
            continue;
        }
        let (removed_index, added_index) = (removed[0], added[0]);
        let (removed, added) = (
            &base.source.objects[removed_index],
            &board.source.objects[added_index],
        );
        let (from, to) = (removed.abs_id.as_str(), added.abs_id.as_str());
        let (a, z) = (old[from], now[to]);
        let same_label = !a.label.is_empty() && a.label == z.label;
        let same_box = rendered_position(a) == rendered_position(z)
            && a.width == z.width
            && a.height == z.height;
        let siblings = |parent: Option<usize>, counts: &(usize, Vec<usize>)| match parent {
            Some(parent) => counts.1[parent],
            None => counts.0,
        };
        let only_child = removed.parent.is_some()
            && siblings(removed.parent, &base_counts) == 1
            && siblings(added.parent, &counts) == 1;
        if !same_label && !same_box && !only_child {
            continue;
        }
        let removals = removals.get_or_insert_with(|| {
            let known: HashSet<String> = base
                .source
                .objects
                .iter()
                .map(|object| object.abs_id.to_lowercase())
                .collect();
            let mut index = HashMap::new();
            for removal in &board.source.removals {
                if removal.chain.iter().all(|id| known.contains(id))
                    && let Some(id) = removal.chain.last()
                {
                    index.insert(id.clone(), &removal.key);
                }
            }
            index
        });
        let (object, key) = match removals.get(&from.to_lowercase()) {
            Some(key) => (from, Some(*key)),
            None => (to, added.label_key.as_ref()),
        };
        out.push(board.diagnostic(
            "replaced-id",
            object,
            format!(
                "{from} disappears as {to} takes its place. If they represent the same object, keep one ID across boards."
            ),
            key,
        ));
    }
    out
}

#[derive(Clone)]
struct AuthoredLabel {
    text: String,
    markdown: bool,
    key: Option<SourcePosition>,
}

type LabelId = (String, bool);

/// d2lint labelSources.
fn label_sources(board: &Board<'_>, base: Option<&Board<'_>>) -> HashMap<LabelId, AuthoredLabel> {
    let mut labels = HashMap::new();
    for shape in board.diagram.shapes_slice() {
        if !shape.label.is_empty() {
            labels.insert(
                (shape.id.clone(), false),
                AuthoredLabel {
                    text: shape.label.clone(),
                    markdown: shape.language == "markdown",
                    key: None,
                },
            );
        }
    }
    for connection in board.diagram.connections_slice() {
        if !connection.label.is_empty() {
            labels.insert(
                (connection.id.clone(), true),
                AuthoredLabel {
                    text: connection.label.clone(),
                    markdown: connection.language == "markdown",
                    key: None,
                },
            );
        }
    }
    // A previously hidden label can flash even if its text never changes.
    let mut hidden: HashMap<LabelId, &str> = HashMap::new();
    if let Some(base) = base {
        for shape in base.diagram.shapes_slice() {
            if !shape.label.is_empty() && !visible(Some(shape)) {
                hidden.insert((shape.id.clone(), false), &shape.label);
            }
        }
        for connection in base.diagram.connections_slice() {
            if !connection.label.is_empty() && !edge_label_visible(connection) {
                hidden.insert((connection.id.clone(), true), &connection.label);
            }
        }
    }
    let mut locate =
        |id: LabelId, label_key: &Option<SourcePosition>, opacity_key: &Option<SourcePosition>| {
            let Some(label) = labels.get_mut(&id) else {
                return;
            };
            label.key.clone_from(label_key);
            if hidden.get(&id).copied() == Some(label.text.as_str()) {
                label.key.clone_from(opacity_key);
            }
        };
    for object in &board.source.objects {
        locate(
            (object.abs_id.clone(), false),
            &object.label_key,
            &object.opacity_key,
        );
    }
    for edge in &board.source.edges {
        locate(
            (edge.abs_id.clone(), true),
            &edge.label_key,
            &edge.opacity_key,
        );
    }
    labels
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ScreenLabel {
    id: LabelId,
    layer: String,
    text: String,
}

struct LabelRun {
    board: usize,
    source: AuthoredLabel,
    start: i64,
    last_seen: i64,
}

#[derive(Default)]
struct LabelTracker {
    active: HashMap<ScreenLabel, LabelRun>,
    opening: HashMap<ScreenLabel, LabelRun>,
}

fn readable_length(markdown: &str) -> i64 {
    let runes: Vec<char> = markdown.chars().collect();
    let (mut n, mut in_destination) = (0, false);
    for (i, r) in runes.iter().enumerate() {
        if in_destination {
            in_destination = *r != ')';
        } else if *r == ']' && runes.get(i + 1) == Some(&'(') {
            in_destination = true;
        } else if !matches!(r, '*' | '_' | '`' | '[' | '#' | '~') {
            n += 1;
        }
    }
    n
}

/// d2target.LabelReadingMS.
fn label_reading_ms(text: &str, markdown: bool) -> i64 {
    const SETTLE_MS: i64 = 700;
    const PER_CHAR_MS: i64 = 58;
    const MAX_MS: i64 = 20_000;
    let chars = if markdown {
        readable_length(text)
    } else {
        text.chars().count() as i64
    };
    if chars == 0 {
        return 0;
    }
    MAX_MS.min(SETTLE_MS + PER_CHAR_MS * chars.min(MAX_MS / PER_CHAR_MS))
}

/// Go `%.2g`.
fn format_g2(value: f64) -> String {
    if value == 0.0 {
        return "0".to_owned();
    }
    let scientific = format!("{value:.1e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let exponent: i32 = exponent.parse().unwrap_or(0);
    if !(-4..2).contains(&exponent) {
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let sign = if exponent < 0 { '-' } else { '+' };
        return format!("{mantissa}e{sign}{:02}", exponent.abs());
    }
    let decimals = (1 - exponent).max(0) as usize;
    let fixed = format!("{value:.decimals$}");
    if fixed.contains('.') {
        fixed.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        fixed
    }
}

impl LabelTracker {
    fn observe(
        &mut self,
        boards: &[Board<'_>],
        board: usize,
        diagram: &TargetDiagram,
        authored: &HashMap<LabelId, AuthoredLabel>,
        t: i64,
        findings: &mut Vec<Diagnostic>,
    ) {
        let layer = &boards[board].layer;
        let mut see = |id: LabelId, text: &str| {
            if text.is_empty() {
                return;
            }
            let key = ScreenLabel {
                id,
                layer: layer.clone(),
                text: text.to_owned(),
            };
            if let Some(run) = self.active.get_mut(&key) {
                run.last_seen = t;
            } else if let Some(source) = authored.get(&key.id)
                && source.text == text
            {
                // Tween samples may contain generated intermediate text.
                self.active.insert(
                    key,
                    LabelRun {
                        board,
                        source: source.clone(),
                        start: t,
                        last_seen: t,
                    },
                );
            }
        };
        for shape in diagram.shapes_slice() {
            if visible(Some(shape)) {
                see((shape.id.clone(), false), &shape.label);
            }
        }
        for connection in diagram.connections_slice() {
            if edge_label_visible(connection) {
                see((connection.id.clone(), true), &connection.label);
            }
        }
        let ended: Vec<ScreenLabel> = self
            .active
            .iter()
            .filter(|(_, run)| run.last_seen != t)
            .map(|(key, _)| key.clone())
            .collect();
        for key in ended {
            let mut run = self.active.remove(&key).unwrap();
            if run.start == 0 {
                run.last_seen = t; // end of the opening run
                self.opening.insert(key, run);
            } else {
                report(boards, &run, &key, t - run.start, findings);
            }
        }
    }

    fn finish(mut self, boards: &[Board<'_>], t: i64, findings: &mut Vec<Diagnostic>) {
        for (key, run) in &self.active {
            if run.start == 0 {
                continue; // visible for the entire animation
            }
            let mut length = t - run.start;
            if let Some(opening) = self.opening.remove(key) {
                length += opening.last_seen;
            }
            report(boards, run, key, length, findings);
        }
        for (key, run) in &self.opening {
            report(boards, run, key, run.last_seen, findings);
        }
    }
}

fn report(
    boards: &[Board<'_>],
    run: &LabelRun,
    label: &ScreenLabel,
    ms: i64,
    findings: &mut Vec<Diagnostic>,
) {
    let want = label_reading_ms(&label.text, run.source.markdown);
    if ms >= want {
        return;
    }
    let mut text = label.text.clone();
    if text.len() > 80 && text.chars().count() > 80 {
        text = text.chars().take(79).collect::<String>() + "…";
    }
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    findings.push(boards[run.board].diagnostic(
        "short-label",
        &label.id.0,
        format!(
            "{} is visible for {} s. Allow about {} s to read it.",
            d2_rs_core::quote_go_bytes(text.as_bytes()),
            format_g2(ms as f64 / 1000.0),
            format_g2(want as f64 / 1000.0)
        ),
        run.source.key.as_ref(),
    ));
}

/// d2target.Diagram.ScenarioPredecessors, as the set of boards that follow
/// the previous drawable board.
fn scenario_followers(root: &TargetDiagram) -> HashSet<*const TargetDiagram> {
    struct State {
        bases: HashSet<*const TargetDiagram>,
        last: Option<*const TargetDiagram>,
        last_scenario_parent: Option<*const TargetDiagram>,
    }
    fn visit(
        board: &TargetDiagram,
        scenario_parent: Option<*const TargetDiagram>,
        state: &mut State,
    ) {
        if !board.is_folder_only {
            if scenario_parent.is_some()
                && (state.last == scenario_parent || state.last_scenario_parent == scenario_parent)
                && state.last.is_some()
            {
                state.bases.insert(board);
            }
            state.last = Some(board);
            state.last_scenario_parent = scenario_parent;
        }
        for layer in board.layers() {
            visit(layer, None, state);
        }
        for scenario in board.scenarios() {
            visit(scenario, Some(board), state);
        }
        for step in board.steps() {
            visit(step, None, state);
        }
    }
    let mut state = State {
        bases: HashSet::new(),
        last: None,
        last_scenario_parent: None,
    };
    visit(root, None, &mut state);
    state.bases
}

struct Collector<'a> {
    sources: HashMap<&'a [String], &'a SourceBoard>,
    followers: HashSet<*const TargetDiagram>,
    boards: Vec<Board<'a>>,
}

impl<'a> Collector<'a> {
    /// d2lint board.collect. Returns the board's index when it is drawable.
    fn collect(
        &mut self,
        diagram: &'a TargetDiagram,
        parts: &[String],
        path: &str,
        layer: &str,
        base: Option<usize>,
    ) -> Result<Option<usize>, String> {
        let mismatch = || format!("motion review requires a matching source graph at {path}");
        let source = *self.sources.get(parts).ok_or_else(mismatch)?;
        let mut index = None;
        if !diagram.is_folder_only {
            index = Some(self.boards.len());
            self.boards.push(Board {
                diagram,
                source,
                layer: layer.to_owned(),
                base,
            });
        }
        let groups: [(&str, Vec<&'a TargetDiagram>); 3] = [
            ("layers", diagram.layers().collect()),
            ("scenarios", diagram.scenarios().collect()),
            ("steps", diagram.steps().collect()),
        ];
        for (group, children) in groups {
            let mut previous = index;
            for child in children {
                let mut child_parts = parts.to_vec();
                child_parts.push(group.to_owned());
                child_parts.push(child.name.clone());
                let child_source = *self
                    .sources
                    .get(child_parts.as_slice())
                    .ok_or_else(mismatch)?;
                let child_path = child_source.label.as_str();
                let child_layer = if group == "layers" { child_path } else { layer };
                let mut base = None;
                if group == "steps" {
                    base = previous;
                }
                if self.followers.contains(&(child as *const TargetDiagram)) {
                    base = self.boards.len().checked_sub(1);
                }
                previous = self.collect(child, &child_parts, child_path, child_layer, base)?;
            }
        }
        Ok(index)
    }
}

/// d2lint.Motion. `sources` holds one entry per board of the tree.
pub fn motion(
    diagram: &TargetDiagram,
    sources: &[SourceBoard],
    interval_ms: i64,
) -> Result<Vec<Diagnostic>, String> {
    if interval_ms <= 0 {
        return Err("motion review requires a positive board interval".to_owned());
    }
    diagram.validate_render_target()?;
    let mut collector = Collector {
        sources: sources
            .iter()
            .map(|source| (source.parts.as_slice(), source))
            .collect(),
        followers: scenario_followers(diagram),
        boards: Vec::new(),
    };
    collector.collect(diagram, &[], "root", "root", None)?;
    let boards = collector.boards;

    let mut findings = Vec::new();
    let mut labels = LabelTracker::default();
    let mut elapsed: i64 = 0;
    for (index, board) in boards.iter().enumerate() {
        let base = board.base.map(|base| &boards[base]);
        let first: Shapes<'_> = base
            .map(|base| shape_index(base.diagram))
            .unwrap_or_default();
        let mut previous = first.clone();
        let sources = label_sources(board, base);
        let mut starts = HashMap::new();
        let mut seen_cue: HashSet<&str> = HashSet::new();
        let frames: Vec<_> = board.diagram.playback_frames(interval_ms).collect();
        let authored_caption = board.diagram.root.annotation.as_ref();
        for frame in &frames {
            let next = elapsed
                .checked_add(frame.duration_ms)
                .ok_or("motion review timeline is too long")?;
            let current = shape_index(frame.diagram);
            if base.is_some() {
                find_starts(&previous, &current, frame.elapsed_ms, &mut starts);
            }
            if let (Some(caption), Some(authored)) =
                (frame.diagram.root.annotation.as_ref(), authored_caption)
                && caption.label == authored.label
            {
                let (from, to) = caption
                    .drawn
                    .as_ref()
                    .map_or((0.0, 1.0), |range| (range[0].0, range[1].0));
                if to.clamp(0.0, 1.0) * (1.0 - from.clamp(0.0, 1.0)) > 0.0 {
                    for id in authored.cues.iter() {
                        // Cues of the authored caption equal the sample's.
                        if visible(current.get(id.as_str()).copied()) {
                            seen_cue.insert(id.as_str());
                        }
                    }
                }
            }
            labels.observe(
                &boards,
                index,
                frame.diagram,
                &sources,
                elapsed,
                &mut findings,
            );
            previous = current;
            elapsed = next;
        }
        // The final frame is the authored endpoint.
        if let Some(base) = base {
            findings.extend(replacements(board, base, &first, &previous));
            starts.retain(|id, _| first.contains_key(id) || previous.contains_key(id));
        }
        let n = crowded(&starts);
        if n >= 6 {
            findings.push(board.diagnostic(
                "crowded-step",
                "",
                format!("{n} objects start changing within 200 ms. Stagger them across boards."),
                None,
            ));
        }
        if let (Some(caption), Some(key)) = (authored_caption, &board.source.annotation) {
            for id in caption.cues.iter() {
                let message = if !seen_cue.contains(id.as_str()) {
                    format!(
                        "The caption names {id} while it is hidden. Reveal it while the caption is on screen."
                    )
                } else if !visible(previous.get(id.as_str()).copied())
                    && frames.last().is_some_and(|frame| frame.duration_ms >= 200)
                {
                    format!(
                        "The caption names {id}, but it is hidden once the board settles. Keep it visible while the caption is on screen."
                    )
                } else {
                    continue;
                };
                findings.push(board.diagnostic("hidden-cue", id, message, key.as_ref()));
            }
        }
    }
    labels.finish(&boards, elapsed, &mut findings);
    // Several labels can disappear on the same frame.
    findings.sort();
    Ok(findings)
}

/// d2cli planStoryboard: a storyboard shows 1 to 64 drawable boards.
pub fn storyboard_board_limits(diagram: Option<&TargetDiagram>) -> Result<(), String> {
    const MAX_FRAMES: usize = 64;
    fn count(diagram: &TargetDiagram) -> usize {
        usize::from(!diagram.is_folder_only)
            + diagram
                .layers()
                .chain(diagram.scenarios())
                .chain(diagram.steps())
                .map(count)
                .sum::<usize>()
    }
    match diagram.map_or(0, count) {
        0 => Err("storyboard requires at least one renderable board".to_owned()),
        boards if boards > MAX_FRAMES => Err(format!(
            "storyboard supports up to {MAX_FRAMES} renderable boards"
        )),
        _ => Ok(()),
    }
}

/// Whether any board holds an object, which is when d2lib compileBoard
/// resolves the layout engine.
pub fn has_objects(diagram: &TargetDiagram) -> bool {
    !diagram.shapes_slice().is_empty()
        || diagram
            .layers()
            .chain(diagram.scenarios())
            .chain(diagram.steps())
            .any(has_objects)
}

#[cfg(test)]
mod tests {
    use super::format_g2;

    #[test]
    fn two_significant_digits_follow_go() {
        for (value, want) in [
            (0.25, "0.25"),
            (0.5, "0.5"),
            (0.986, "0.99"),
            (4.06, "4.1"),
            (4.0, "4"),
            (12.0, "12"),
            (20.0, "20"),
            (120.0, "1.2e+02"),
            (0.058, "0.058"),
            (0.00001, "1e-05"),
        ] {
            assert_eq!(format_g2(value), want);
        }
    }
}
