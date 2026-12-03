// SPDX-License-Identifier: MPL-2.0
//! Post-layout board transitions sampled into render targets.
//! Port of d2lib/grid_steps.go: the board walk that plans each transition
//! from its predecessor after layout, the sample schedule
//! shared by every planner, and the per-sample composition.

use std::collections::HashMap;

use d2_rs_language::compiler::TweenSampling;

use super::{GoFloat, GoSlice, TargetDiagram};

mod annotation;
mod grid;
mod ink;
mod step_opacity;
mod structural;

/// d2lib.maxBoardSampleElements.
const MAX_BOARD_SAMPLE_ELEMENTS: i64 = 1_000_000;
/// d2target.MaxRenderTargetBoards.
pub const MAX_RENDER_TARGET_BOARDS: i64 = 16_384;
/// d2target.MaxTweenDurationMS.
const MAX_TWEEN_DURATION_MS: i64 = 600_000;

#[derive(Clone, Copy)]
pub(crate) struct TransitionTiming {
    pub duration: i64,
    pub board_limit: i64,
    pub sampling: TweenSampling,
}

/// The facts of one compiled board's d2graph.Graph that the transition
/// planners consult, in the same board tree shape as the render target.
#[derive(Clone, Debug, Default)]
pub struct TransitionGraph {
    pub root_grid: bool,
    pub root_sequence: bool,
    /// The board contains a sequence diagram, at the root or nested.
    pub any_sequence: bool,
    /// TALA continued the predecessor's layout (d2target LayoutContinuity).
    pub layout_continuity: bool,
    /// A GIF board and its predecessor honor absolute pins in all layouts.
    pub pinned_gif_continuity: bool,
    /// Graph.Objects order.
    pub objects: Vec<TransitionObject>,
    /// Graph.Edges order.
    pub edges: Vec<TransitionEdge>,
    /// Edges by target ID whose source or destination is a table row
    /// (SrcTableColumnIndex, DstTableColumnIndex).
    pub row_edges: HashMap<String, (bool, bool)>,
    pub layers: Vec<TransitionGraph>,
    pub scenarios: Vec<TransitionGraph>,
    pub steps: Vec<TransitionGraph>,
}

#[derive(Clone, Debug, Default)]
pub struct TransitionObject {
    pub abs_id: String,
    pub id: String,
    /// Index into `objects`; None for a child of the root.
    pub parent: Option<usize>,
    pub grid: bool,
    pub constant_near: bool,
    /// OuterSequenceDiagram: the enclosing sequence diagram object, or
    /// `usize::MAX` for the root.
    pub outer_sequence: Option<usize>,
    /// The parent (or the root) is a sequence diagram.
    pub parent_sequence: bool,
}

/// One d2graph.Edge consulted by the structural planners.
#[derive(Clone, Debug, Default)]
pub struct TransitionEdge {
    /// Edge.AbsID, the target connection ID.
    pub abs_id: String,
    /// Index into `objects`.
    pub src: usize,
    pub dst: Option<usize>,
    pub src_arrow: bool,
    pub dst_arrow: bool,
    pub index: i64,
}

impl TransitionGraph {
    fn group(&self, group: u8) -> &[TransitionGraph] {
        match group {
            0 => &self.layers,
            1 => &self.scenarios,
            _ => &self.steps,
        }
    }

    /// Place boards by their target path, as the animated target tree does.
    pub fn tree(
        root_parts: &[String],
        boards: Vec<(Vec<String>, TransitionGraph)>,
    ) -> Option<TransitionGraph> {
        let mut nodes: Vec<(Vec<String>, Option<TransitionGraph>)> = boards
            .into_iter()
            .filter(|(parts, _)| parts.starts_with(root_parts))
            .map(|(parts, graph)| (parts[root_parts.len()..].to_vec(), Some(graph)))
            .collect();
        fn build(
            nodes: &mut [(Vec<String>, Option<TransitionGraph>)],
            index: usize,
        ) -> TransitionGraph {
            let parts = nodes[index].0.clone();
            let mut graph = nodes[index].1.take().unwrap_or_default();
            for (kind, slot) in ["layers", "scenarios", "steps"].into_iter().zip(0u8..) {
                let children: Vec<usize> = (0..nodes.len())
                    .filter(|&i| {
                        let child = &nodes[i].0;
                        child.len() == parts.len() + 2
                            && child[..parts.len()] == parts[..]
                            && child[parts.len()] == kind
                    })
                    .collect();
                let built = children.into_iter().map(|i| build(nodes, i)).collect();
                match slot {
                    0 => graph.layers = built,
                    1 => graph.scenarios = built,
                    _ => graph.steps = built,
                }
            }
            graph
        }
        let root = nodes.iter().position(|(parts, _)| parts.is_empty())?;
        Some(build(&mut nodes, root))
    }
}

/// A board's position in the target tree: (group, index) from the root, with
/// groups 0 layers, 1 scenarios and 2 steps.
type BoardPath = Vec<(u8, usize)>;

impl TargetDiagram {
    fn group_slice(&self, group: u8) -> &[Option<TargetDiagram>] {
        match group {
            0 => self.layers.as_deref(),
            1 => self.scenarios.as_deref(),
            _ => self.steps.as_deref(),
        }
        .unwrap_or_default()
    }

    fn group_slice_mut(&mut self, group: u8) -> &mut [Option<TargetDiagram>] {
        match group {
            0 => self.layers.as_deref_mut(),
            1 => self.scenarios.as_deref_mut(),
            _ => self.steps.as_deref_mut(),
        }
        .unwrap_or_default()
    }

    fn board_at(&self, path: &[(u8, usize)]) -> &TargetDiagram {
        path.iter().fold(self, |board, &(group, index)| {
            board.group_slice(group)[index]
                .as_ref()
                .expect("validated board")
        })
    }

    fn board_at_mut(&mut self, path: &[(u8, usize)]) -> &mut TargetDiagram {
        path.iter().fold(self, |board, &(group, index)| {
            board.group_slice_mut(group)[index]
                .as_mut()
                .expect("validated board")
        })
    }

    fn tween_frame_slice(&self) -> &[Option<TargetDiagram>] {
        self.tween_frames.as_deref().unwrap_or_default()
    }

    fn shape_slice(&self) -> &[super::TargetShape] {
        self.shapes.as_deref().unwrap_or_default()
    }

    fn connection_slice(&self) -> &[super::TargetConnection] {
        self.connections.as_deref().unwrap_or_default()
    }

    /// A shallow copy of the board without its child boards or samples, as
    /// grid_steps.go writes `sample := *base` and clears those fields.
    fn detached_sample(&self) -> TargetDiagram {
        TargetDiagram {
            name: self.name.clone(),
            config: self.config.clone(),
            is_folder_only: self.is_folder_only,
            description: self.description.clone(),
            font_family: self.font_family.clone(),
            mono_font_family: self.mono_font_family.clone(),
            shapes: self.shapes.clone(),
            connections: self.connections.clone(),
            explicit_default_stroke_widths: self.explicit_default_stroke_widths.clone(),
            root: self.root.clone(),
            canvas: self.canvas.clone(),
            legend: self.legend.clone(),
            layers: None,
            scenarios: None,
            steps: None,
            tween_frames: None,
            tween_duration_ms: 0,
            tween_frame_ends_ms: None,
            grid_motion: false,
            layout_continuity: self.layout_continuity,
        }
    }
}

/// Carry the compiled layout or the post-sampling pin relationship into
/// the target tree.
pub(crate) fn mark_board_continuity(
    board: &mut TargetDiagram,
    graph: &TransitionGraph,
    continuous: fn(&TransitionGraph) -> bool,
) {
    board.layout_continuity |= continuous(graph);
    for group in 0..3u8 {
        for (child, child_graph) in board
            .group_slice_mut(group)
            .iter_mut()
            .zip(graph.group(group))
        {
            if let Some(child) = child {
                mark_board_continuity(child, child_graph, continuous);
            }
        }
    }
}

#[derive(Default)]
struct Plan {
    board: BoardPath,
    /// An explicitly emptied board is drawable after this board.
    empty_after: Option<BoardPath>,
    motion: Option<grid::GridMotion>,
    ink: Option<ink::BoardInk>,
    opacity: Option<step_opacity::StepOpacity>,
    /// Logical predecessor required for structural effects.
    from: Option<BoardPath>,
    structural: Option<structural::StructuralPlan>,
    bounds: Vec<i64>,
    /// Geometry elements per sample.
    cost: i64,
}

/// d2lib.sampleBoardTransitions: compare successive drawable boards after
/// layout and sample their transitions into each later board's TweenFrames.
pub fn sample_board_transitions(
    root: &mut TargetDiagram,
    graph: &TransitionGraph,
    duration: i64,
    board_limit: i64,
    sketch: bool,
    structural: bool,
) -> Result<(), String> {
    sample_board_transitions_with_fonts(
        root,
        graph,
        duration,
        board_limit,
        sketch,
        structural,
        &d2_rs_text::d2fonts::CustomFonts::default(),
    )
}

/// sampleBoardTransitions with the CLI's custom fonts, which measure the
/// struck words of a plain label.
pub fn sample_board_transitions_with_fonts(
    root: &mut TargetDiagram,
    graph: &TransitionGraph,
    duration: i64,
    board_limit: i64,
    sketch: bool,
    structural: bool,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Result<(), String> {
    sample_board_transitions_with_timing(
        root,
        graph,
        TransitionTiming {
            duration,
            board_limit,
            sampling: TweenSampling::Legacy,
        },
        sketch,
        structural,
        fonts,
    )
}

/// Sample compiled SDK boards at d2target.TweenFrameCount's display cadence.
pub fn sample_display_board_transitions(
    root: &mut TargetDiagram,
    graph: &TransitionGraph,
    options: &crate::BoardTransitions,
) -> Result<(), String> {
    sample_board_transitions_with_timing(
        root,
        graph,
        TransitionTiming {
            duration: options.duration_ms,
            board_limit: MAX_RENDER_TARGET_BOARDS,
            sampling: TweenSampling::Display,
        },
        options.sketch,
        options.structural,
        &options.custom_fonts,
    )
}

pub(crate) fn sample_board_transitions_with_timing(
    root: &mut TargetDiagram,
    graph: &TransitionGraph,
    timing: TransitionTiming,
    sketch: bool,
    structural: bool,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Result<(), String> {
    // d2lib compileBoard records TALA's continued layouts on the targets
    // before any transition is planned.
    mark_board_continuity(root, graph, |graph| graph.layout_continuity);
    // d2lib compileInput attaches the root Config only after sampling
    // (d2.go:133-148), so a sample copied from the root board has none.
    let config = root.config.take();
    let annotations = annotation::lift(root);
    let result = sample_board_transitions_inner(root, graph, timing, sketch, structural, fonts);
    annotation::sample(
        root,
        &annotations,
        if result.is_ok() { timing.duration } else { 0 },
        timing.board_limit,
    );
    root.config = config;
    result
}

fn sample_board_transitions_inner(
    root: &mut TargetDiagram,
    graph: &TransitionGraph,
    timing: TransitionTiming,
    sketch: bool,
    structural: bool,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Result<(), String> {
    let mut planner = BoardTransitionPlanner {
        plans: HashMap::new(),
        last: None,
        sketch,
        structural,
    };
    planner.visit(root, &Vec::new(), graph);
    sample_planned_transitions(root, timing, sketch, false, planner.plans, fonts)
}

/// PrepareSketchTransitions adds pencil samples when a caller enables sketch
/// at render time. It modifies the supplied board tree.
/// d2lib/grid_steps.go PrepareSketchTransitions.
pub fn prepare_sketch_transitions(root: &mut TargetDiagram, duration: i64) -> Result<(), String> {
    if !(0..=MAX_TWEEN_DURATION_MS).contains(&duration) {
        return Err(format!("unsupported animation duration {duration}"));
    }
    if duration == 0 {
        return Ok(());
    }
    root.validate_render_target()?;
    sample_planned_transitions(
        root,
        TransitionTiming {
            duration,
            board_limit: MAX_RENDER_TARGET_BOARDS,
            sampling: TweenSampling::Legacy,
        },
        true,
        true,
        HashMap::new(),
        &d2_rs_text::d2fonts::CustomFonts::default(),
    )
}

struct BoardTransitionPlanner {
    plans: HashMap<BoardPath, Plan>,
    last: Option<BoardPath>,
    sketch: bool,
    structural: bool,
}

impl BoardTransitionPlanner {
    fn visit(&mut self, root: &mut TargetDiagram, path: &BoardPath, graph: &TransitionGraph) {
        let empty_graph = TransitionGraph::default();
        let step_count = root.board_at(path).group_slice(2).len();
        let mut prev = path.clone();
        let mut prev_graph = graph;
        for i in 0..step_count {
            let mut next = path.clone();
            next.push((2, i));
            let next_graph = graph.steps.get(i).unwrap_or(&empty_graph);
            self.plan_related(root, &prev, &next, prev_graph, next_graph);
            prev = next;
            prev_graph = next_graph;
        }

        if self.last.is_some()
            && self
                .plans
                .get(path)
                .is_some_and(|p| p.empty_after == self.last)
        {
            root.board_at_mut(path).is_folder_only = false;
        }
        if !root.board_at(path).is_folder_only {
            self.last.get_or_insert_with(Vec::new).clone_from(path);
        }
        for i in 0..root.board_at(path).group_slice(0).len() {
            let mut layer = path.clone();
            layer.push((0, i));
            self.visit(root, &layer, graph.layers.get(i).unwrap_or(&empty_graph));
        }

        // Scenarios branch from the parent in layout coordinates, but play
        // from the parent or preceding sibling only while it is on screen.
        let mut prev = path.clone();
        let mut prev_graph = graph;
        let mut prev_aligned = true;
        for i in 0..root.board_at(path).group_slice(1).len() {
            let mut next = path.clone();
            next.push((1, i));
            let next_graph = graph.scenarios.get(i).unwrap_or(&empty_graph);
            let aligned_to_parent = root.board_at(&next).layout_continuity;
            let adjacent = self.last.as_ref() == Some(&prev);
            let discard_paint = !adjacent || root.board_at(&prev).shape_slice().is_empty();
            let board = root.board_at_mut(&next);
            board.layout_continuity = adjacent && aligned_to_parent && prev_aligned;
            if discard_paint {
                board.tween_frames = None;
                board.tween_duration_ms = 0;
                board.tween_frame_ends_ms = None;
            }
            if adjacent && (!board.is_folder_only || empty_leaf(board)) {
                self.plan_related(root, &prev, &next, prev_graph, next_graph);
            }
            self.visit(root, &next, next_graph);
            if !root.board_at(&next).is_folder_only {
                prev = next;
                prev_graph = next_graph;
                prev_aligned = aligned_to_parent;
            }
        }

        for i in 0..step_count {
            let mut step = path.clone();
            step.push((2, i));
            self.visit(root, &step, graph.steps.get(i).unwrap_or(&empty_graph));
        }
    }

    fn plan_related(
        &mut self,
        root: &mut TargetDiagram,
        prev: &BoardPath,
        next: &BoardPath,
        prev_graph: &TransitionGraph,
        next_graph: &TransitionGraph,
    ) {
        let previous_empty = self
            .plans
            .get(prev)
            .is_some_and(|plan| plan.empty_after.is_some());
        let prev_board = root.board_at(prev);
        let next_board = root.board_at(next);
        let empty_leaf = empty_leaf(next_board);
        let mut plan = Plan::default();
        if let Some((motion, cost)) =
            grid::plan_grid_step(prev_board, next_board, prev_graph, next_graph)
        {
            root.board_at_mut(prev).is_folder_only = false;
            root.board_at_mut(next).is_folder_only = false;
            plan.motion = Some(motion);
            plan.cost = cost;
        } else if (!prev_board.is_folder_only || previous_empty)
            && (!next_board.is_folder_only || empty_leaf)
        {
            let structural = structural::plan_structural_transition(
                prev_board,
                next_board,
                prev_graph,
                next_graph,
                self.sketch,
                self.structural,
            );
            if empty_leaf
                && (structural.departing()
                    || previous_empty && structural::same_board_canvas(prev_board, next_board))
            {
                plan.empty_after = Some(prev.clone());
            }
            if structural.has_from() {
                plan.from = Some(prev.clone());
                plan.cost = structural.cost;
                plan.structural = Some(structural);
            }
        }
        // Sequence tracing owns the visibility of newly exposed messages.
        let has_sequence = plan
            .structural
            .as_ref()
            .is_some_and(|p| p.sequence.is_some());
        let (prev_board, next_board) = (root.board_at(prev), root.board_at(next));
        if !prev_board.is_folder_only && !next_board.is_folder_only && !has_sequence {
            plan.opacity = step_opacity::plan(prev_board, next_board, prev, prev_graph, next_graph);
        }
        if plan.motion.is_some()
            || plan.from.is_some()
            || plan.empty_after.is_some()
            || plan.opacity.is_some()
        {
            self.plans.insert(next.clone(), plan);
        }
    }
}

fn empty_leaf(board: &TargetDiagram) -> bool {
    board.is_folder_only
        && board.shape_slice().is_empty()
        && (0..3).all(|group| board.group_slice(group).is_empty())
}

fn sample_planned_transitions(
    root: &mut TargetDiagram,
    timing: TransitionTiming,
    sketch: bool,
    pencil_only: bool,
    mut board_plans: HashMap<BoardPath, Plan>,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Result<(), String> {
    struct Walk<'a> {
        plans: Vec<Plan>,
        available: i64,
        previous: Option<BoardPath>,
        board_plans: &'a mut HashMap<BoardPath, Plan>,
        timing: TransitionTiming,
        sketch: bool,
        pencil_only: bool,
        fonts: &'a d2_rs_text::d2fonts::CustomFonts,
    }
    fn walk(root: &TargetDiagram, path: &BoardPath, state: &mut Walk<'_>) {
        let board = root.board_at(path);
        state.available -= 1 + board.tween_frame_slice().len() as i64;
        if !board.is_folder_only {
            let mut plan = state.board_plans.remove(path).unwrap_or_default();
            if plan.from.is_some() && plan.from != state.previous {
                // A nested layer/scenario can interrupt cumulative step playback.
                // Only draw a structural transition from the board on screen.
                plan = Plan::default();
            }
            if plan
                .opacity
                .as_ref()
                .is_some_and(|opacity| Some(&opacity.from) != state.previous.as_ref())
            {
                // A matching ID in an intervening independent board may
                // describe a different object and a different starting opacity.
                plan.opacity = None;
            }
            plan.ink = state.previous.as_ref().and_then(|previous| {
                ink::plan(
                    root.board_at(previous),
                    board,
                    state.sketch,
                    state.pencil_only,
                    state.fonts,
                )
            });
            if plan.motion.is_some()
                || plan.ink.is_some()
                || plan.opacity.is_some()
                || plan.from.is_some()
            {
                plan.board = path.clone();
                let tween_count = board.tween_frame_slice().len();
                let TransitionTiming {
                    duration, sampling, ..
                } = state.timing;
                let capacity = sampling.capacity();
                let count = if plan.from.is_some() {
                    // The older clock also runs structural changes at 60 Hz,
                    // within its original per-board limit.
                    TweenSampling::Display
                        .frame_count(duration as u64)
                        .min(capacity)
                } else if plan.ink.is_some() || plan.opacity.is_some() {
                    sampling.frame_count(duration as u64)
                } else {
                    tween_count as u64
                } as usize;
                if let Some(motion) = &plan.motion {
                    plan.bounds = motion.sample_boundaries(duration, count, sampling);
                } else {
                    plan.cost = plan.cost.max(frame_elements(board));
                    for frame in board.tween_frame_slice().iter().flatten() {
                        plan.cost = plan.cost.max(frame_elements(frame));
                    }
                    plan.bounds = ink_boundaries(board, duration, count, capacity as usize);
                }
                state.plans.push(plan);
                state.available += tween_count as i64;
            }
            state.previous = Some(path.clone());
        }
        for group in 0..3u8 {
            let count = root.board_at(path).group_slice(group).len();
            for index in 0..count {
                let mut child = path.clone();
                child.push((group, index));
                walk(root, &child, state);
            }
        }
    }
    let mut state = Walk {
        plans: Vec::new(),
        available: timing.board_limit,
        previous: None,
        board_plans: &mut board_plans,
        timing,
        sketch,
        pencil_only,
        fonts,
    };
    walk(root, &Vec::new(), &mut state);
    let Walk {
        mut plans,
        available,
        ..
    } = state;
    if plans.is_empty() {
        return Ok(());
    }
    if available < plans.len() as i64 {
        let board_limit = timing.board_limit;
        return Err(format!(
            "animation needs at least one sample per transition within the limit of {board_limit} total boards"
        ));
    }
    fit_board_samples(&mut plans, available, MAX_BOARD_SAMPLE_ELEMENTS)?;
    for plan in &plans {
        sample_plan(root, plan, timing);
    }
    Ok(())
}

/// Keep both the pencil schedule and the timing of any precompiled grid moves.
/// If their union exceeds the per-board budget, reserve half the sample slots
/// for pencil strokes across the duration and spread the rest over grid events.
fn ink_boundaries(board: &TargetDiagram, duration: i64, count: usize, capacity: usize) -> Vec<i64> {
    let uniform: Vec<i64> = (0..=count as i64)
        .map(|i| i * duration / count as i64)
        .collect();
    let ends = board.tween_frame_ends_ms.as_deref().unwrap_or_default();
    if ends.is_empty() {
        return uniform;
    }
    let mut bounds = uniform.clone();
    bounds.extend(ends.iter().copied().filter(|&end| end < duration));
    bounds.sort_unstable();
    bounds.dedup();
    if bounds.len() <= capacity + 1 {
        return bounds;
    }
    let mut anchors: Vec<i64> = uniform
        .iter()
        .enumerate()
        .filter(|&(i, _)| i % 2 == 0 || i == count)
        .map(|(_, &ms)| ms)
        .collect();
    let add_within_budget = |times: &[i64], anchors: &mut Vec<i64>| {
        let missing: Vec<i64> = times
            .iter()
            .copied()
            .filter(|&ms| ms < duration && anchors.binary_search(&ms).is_err())
            .collect();
        let keep = missing.len().min(capacity + 1 - anchors.len());
        for i in 0..keep {
            anchors.push(missing[i * missing.len() / keep]);
        }
        anchors.sort_unstable();
    };
    add_within_budget(ends, &mut anchors);
    add_within_budget(&uniform, &mut anchors);
    anchors
}

/// Reserve one starting sample per transition. Share the remaining slots in
/// proportion to the desired schedules, accounting for the geometry each
/// sample copies before allocating frames.
fn fit_board_samples(
    plans: &mut [Plan],
    available: i64,
    geometry_limit: i64,
) -> Result<(), String> {
    let mut extra_needed = 0i64;
    let mut geometry_left = geometry_limit;
    let mut extra_geometry = 0i64;
    for plan in plans.iter() {
        let extra = plan.bounds.len() as i64 - 2;
        extra_needed += extra;
        geometry_left -= plan.cost;
        extra_geometry += extra * plan.cost;
    }
    if geometry_left < 0 {
        return Err(format!(
            "animation exceeds the limit of {geometry_limit} sampled geometry elements"
        ));
    }
    let extra_available = extra_needed.min(available - plans.len() as i64);
    let mut remainder = 0i64;
    for plan in plans.iter_mut() {
        let wanted = plan.bounds.len() as i64 - 1;
        let mut count = wanted;
        if extra_available < extra_needed {
            let share = (wanted - 1) * extra_available + remainder;
            count = 1 + share / extra_needed;
            remainder = share % extra_needed;
        }
        if geometry_left < extra_geometry {
            count = count.min(1 + (wanted - 1) * geometry_left / extra_geometry);
        }
        geometry_left -= (count - 1) * plan.cost;
        extra_geometry -= (wanted - 1) * plan.cost;
        // Thin the existing nonuniform schedule so quick pops still receive
        // more samples per second than the rest of a long step.
        if count < wanted {
            for i in 1..=count {
                plan.bounds[i as usize] = plan.bounds[(i * wanted / count) as usize];
            }
            plan.bounds.truncate(count as usize + 1);
        }
    }
    Ok(())
}

/// boardTransitionPlan.sample.
fn sample_plan(root: &mut TargetDiagram, plan: &Plan, timing: TransitionTiming) {
    let duration = timing.duration;
    let board = root.board_at(&plan.board);
    let samples = board.tween_frame_slice();
    let ends = board.tween_frame_ends_ms.as_deref().unwrap_or_default();
    let count = plan.bounds.len() - 1;
    let uniform = matches!(timing.sampling, TweenSampling::Display)
        && ends.is_empty()
        && plan.bounds[0] == 0
        && plan.bounds[1..]
            .iter()
            .enumerate()
            .all(|(i, &end)| end == (i as i64 + 1) * duration / count as i64);
    let mut frames = Vec::with_capacity(count);
    for (i, &ms) in plan.bounds[..count].iter().enumerate() {
        // Reuse intermediate paint and variable values when the same step
        // also has an authored property tween.
        let mut base = board;
        if !samples.is_empty() {
            // Uniform style sample j starts at floor(j*duration/n).
            let j = if ends.is_empty() {
                (((ms + 1) * samples.len() as i64 - 1) / board.tween_duration_ms) as usize
            } else {
                ends.partition_point(|&end| end < ms + 1)
            };
            if let Some(Some(sample)) = samples.get(j) {
                base = sample;
            }
        }
        let (progress, elapsed) = if uniform {
            (
                i as f64 / count as f64,
                i as f64 * duration as f64 / count as f64,
            )
        } else {
            (ms as f64 / duration as f64, ms as f64)
        };
        if let Some(from) = &plan.from
            && ms == 0
        {
            // The first visible frame is exactly the board being left.
            frames.push(Some(root.board_at(from).detached_sample()));
            continue;
        }
        let opacity_frame = plan
            .opacity
            .as_ref()
            .map(|opacity| opacity.sample(base, progress));
        let base = opacity_frame.as_ref().unwrap_or(base);
        let mut frame = match &plan.motion {
            Some(motion) => motion.sample(base, elapsed, duration),
            None => match &plan.structural {
                Some(structural) if structural.transfer.is_some() => {
                    structural.transfer.as_ref().unwrap().sample(base, progress)
                }
                structural => {
                    // Departing bodies and their full routes belong to the board on screen.
                    let base = match (structural, &plan.from) {
                        (Some(structural), Some(from)) if structural.departing() => {
                            root.board_at(from)
                        }
                        _ => base,
                    };
                    let mut frame = base.detached_sample();
                    if let Some(structural) = structural {
                        structural.apply(&mut frame, progress);
                    }
                    frame
                }
            },
        };
        if let Some(ink) = &plan.ink {
            ink.apply(&mut frame, progress);
        }
        frames.push(Some(frame));
    }
    let layout_continuity = plan.from.is_some();
    let grid_motion = plan.motion.is_some();
    let board = root.board_at_mut(&plan.board);
    board.grid_motion |= grid_motion;
    board.tween_frames = Some(GoSlice::from(frames));
    board.tween_duration_ms = duration;
    // Explicit ends retain sparse events. A uniform display clock retains
    // its fractional sample starts by leaving the ends implicit.
    board.tween_frame_ends_ms = (!uniform).then(|| GoSlice::from(plan.bounds[1..].to_vec()));
    // A structural plan also proves the two authored boards share world
    // coordinates. Keep that camera when a raster export fits its frames.
    board.layout_continuity |= layout_continuity;
}

/// d2sequence.IsLifelineEnd on a connection's destination. The synthetic
/// lifeline end has no rendered shape and an ID ending in
/// `-lifeline-end-<hash>`.
fn is_lifeline(e: &super::TargetConnection, shapes: &HashMap<&str, &super::TargetShape>) -> bool {
    !shapes.contains_key(e.dst.as_str())
        && e.dst
            .rfind("-lifeline-end-")
            .is_some_and(|at| !e.dst[at + "-lifeline-end-".len()..].is_empty())
}

/// gridFrameElements.
fn frame_elements(board: &TargetDiagram) -> i64 {
    let shapes = board.shape_slice();
    let connections = board.connection_slice();
    let mut n = (shapes.len() + connections.len()) as i64;
    for shape in shapes {
        n += shape.columns.as_deref().map_or(0, <[_]>::len) as i64;
    }
    for connection in connections {
        n += connection.route.as_deref().map_or(0, <[_]>::len) as i64;
    }
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(id: &str, x: i64, opacity: f64, underline: bool) -> serde_json::Value {
        serde_json::json!({
            "id": id, "type": "rectangle", "pos": {"x": x, "y": 0}, "width": 50, "height": 40,
            "opacity": opacity, "strokeWidth": 2, "fill": "#ffffff", "stroke": "#000000",
            "label": id, "fontSize": 16, "labelWidth": 10, "labelHeight": 20,
            "underline": underline, "labelPosition": "INSIDE_MIDDLE_CENTER"
        })
    }

    fn tree(root: Vec<serde_json::Value>, step: Vec<serde_json::Value>) -> TargetDiagram {
        let json = serde_json::json!({
            "name": "", "shapes": root, "connections": [], "root": {"id": "", "type": ""},
            "steps": [{"name": "s", "shapes": step, "connections": [], "root": {"id": "", "type": ""}}]
        });
        TargetDiagram::decode_json(&serde_json::to_vec(&json).unwrap())
            .unwrap()
            .unwrap()
    }

    fn step(root: &TargetDiagram) -> &TargetDiagram {
        root.board_at(&[(2, 0)])
    }

    #[test]
    fn a_new_wire_is_traced_from_its_source_on_a_continued_layout() {
        // d2lib planStructuralTransition -> planBoardReveal: a connection added
        // between two stationary shapes grows from its tail, without its
        // caption, after a first frame that shows the board being left.
        let edge = serde_json::json!({
            "id": "(a -> b)[0]", "src": "a", "dst": "b", "srcArrow": "none",
            "dstArrow": "triangle", "route": [{"x": 50, "y": 20}, {"x": 250, "y": 20}],
            "opacity": 1, "strokeWidth": 2, "stroke": "#000000", "label": "go",
            "fontSize": 16, "labelWidth": 10, "labelHeight": 20
        });
        let shapes = vec![shape("a", 0, 1.0, false), shape("b", 250, 1.0, false)];
        let json = serde_json::json!({
            "name": "", "shapes": shapes.clone(), "connections": [], "root": {"id": "", "type": ""},
            "steps": [{"name": "s", "shapes": shapes, "connections": [edge],
                "root": {"id": "", "type": ""}, "layoutContinuity": true}]
        });
        let mut root = TargetDiagram::decode_json(&serde_json::to_vec(&json).unwrap())
            .unwrap()
            .unwrap();
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            true,
        )
        .unwrap();
        let entering = step(&root);
        let frames: Vec<&TargetDiagram> = entering
            .tween_frame_slice()
            .iter()
            .map(|frame| frame.as_ref().unwrap())
            .collect();
        // min(MaxTweenFrames, ceil(60 fps * 300 ms)) samples.
        assert_eq!(frames.len(), 18);
        assert!(frames[0].connection_slice().is_empty());
        let middle = &frames[9].connection_slice()[0];
        let route = middle.route.as_deref().unwrap();
        assert_eq!(route.len(), 2);
        let tip = route[1].as_ref().unwrap();
        assert!(tip.x.0 > 50.0 && tip.x.0 < 250.0, "{tip:?}");
        assert_eq!(middle.motion_tip, "destination");
        assert!(middle.label.is_empty());
        assert!(entering.layout_continuity);
        // Go's stable-leaf fallback can trace the same wire on an
        // independently laid-out board when its endpoints stay fixed.
        let mut root = TargetDiagram::decode_json(&serde_json::to_vec(&json).unwrap())
            .unwrap()
            .unwrap();
        root.board_at_mut(&[(2, 0)]).layout_continuity = false;
        let mut moved = root.clone();
        moved.board_at_mut(&[(2, 0)]).shapes.as_mut().unwrap()[0]
            .pos
            .x = 1;
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        assert_eq!(step(&root).tween_frame_slice().len(), 18);
        sample_board_transitions(
            &mut moved,
            &TransitionGraph::default(),
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        assert!(step(&moved).tween_frame_slice().is_empty());
    }

    #[test]
    fn independent_scenarios_animate_stable_insertion_and_removal() {
        let mut build = shape("build", 0, 1.0, false);
        build["fill"] = "linear-gradient(red, blue)".into();
        let mut audit_build = build.clone();
        audit_build["fill"] = "linear-gradient(to bottom, #ff0000 0%, blue 100%)".into();
        let board = |name: &str, shapes: Vec<serde_json::Value>| serde_json::json!({"name": name, "shapes": shapes, "connections": [], "root": {}});
        let mut source = board("", vec![build.clone()]);
        source["scenarios"] = serde_json::json!([
            board("audit", vec![audit_build, shape("review", 100, 1.0, false)]),
            board("normal", vec![build]),
        ]);
        let mut root = TargetDiagram::decode_json(&serde_json::to_vec(&source).unwrap())
            .unwrap()
            .unwrap();
        let graph = TransitionGraph {
            scenarios: vec![objects(&["build", "review"]), objects(&["build"])],
            ..Default::default()
        };
        sample_display_board_transitions(
            &mut root,
            &graph,
            &crate::BoardTransitions {
                duration_ms: 200,
                sketch: false,
                structural: false,
                custom_fonts: Default::default(),
            },
        )
        .unwrap();

        // Go's planStableLeafChange keeps visually identical gradient
        // spellings eligible and starts each transition at its predecessor.
        let audit = root.board_at(&[(1, 0)]);
        let normal = root.board_at(&[(1, 1)]);
        for (prev, next) in [(&root, audit), (audit, normal)] {
            let frames = next.tween_frame_slice();
            assert_eq!(frames.len(), 12);
            assert_eq!(
                frames[0].as_ref().unwrap().shape_slice(),
                prev.shape_slice()
            );
            assert!(next.layout_continuity);
        }
        assert_eq!(normal.shape_slice().len(), 1);
    }

    #[test]
    fn opacity_change_is_sampled_on_the_step_clock() {
        let mut root = tree(
            vec![shape("a", 0, 1.0, false)],
            vec![shape("a", 0, 0.5, false)],
        );
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            100,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        let step = step(&root);
        assert_eq!(step.tween_duration_ms, 100);
        assert_eq!(step.tween_frame_ends_ms.as_deref().unwrap(), &[33, 66, 100]);
        let frames: Vec<f64> = step
            .tween_frame_slice()
            .iter()
            .map(|frame| frame.as_ref().unwrap().shape_slice()[0].opacity.0)
            .collect();
        assert_eq!(frames[0], 1.0);
        assert!((frames[1] - 0.835).abs() < 1e-12);
        assert!(!step.grid_motion && !step.layout_continuity);
    }

    #[test]
    fn visibility_fade_replaces_authored_linear_samples() {
        let mut root = tree(
            vec![shape("a", 0, 0.0, false)],
            vec![shape("a", 0, 1.0, false)],
        );
        let mut first = step(&root).detached_sample();
        first.shapes.as_mut().unwrap()[0].opacity = GoFloat(0.0);
        let entering = root.board_at_mut(&[(2, 0)]);
        entering.tween_frames = Some(GoSlice::from(vec![Some(first)]));
        entering.tween_duration_ms = 200;

        sample_display_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            &crate::BoardTransitions {
                duration_ms: 200,
                sketch: false,
                structural: false,
                custom_fonts: Default::default(),
            },
        )
        .unwrap();

        // Go's opacityRange.sample eases a zero-to-one fade, even when the
        // authored samples start at zero. At 50 ms it has reached 1/16.
        let pose = step(&root).tween_frame_slice()[3].as_ref().unwrap();
        assert_eq!(pose.shape_slice()[0].opacity.0, 0.0625);
    }

    #[test]
    fn scenarios_fade_from_the_displayed_sibling_until_a_nested_board_intervenes() {
        let board = |name: &str, opacity: f64| {
            serde_json::json!({
                "name": name, "shapes": [shape("a", 0, opacity, false)], "connections": [],
                "root": {"id": "", "type": ""}, "layoutContinuity": true
            })
        };
        let mut first = board("first", 1.0);
        first["tweenFrames"] = serde_json::json!([board("sample", 0.0)]);
        first["tweenDurationMS"] = 200.into();
        let mut second = board("second", 0.0);
        second["layers"] = serde_json::json!([board("detail", 0.0)]);
        let mut source = board("", 0.0);
        source["layers"] = serde_json::json!([board("separate", 0.0)]);
        source["scenarios"] =
            serde_json::json!([first, second, board("third", 1.0), board("fourth", 0.0)]);
        let mut root = TargetDiagram::decode_json(&serde_json::to_vec(&source).unwrap())
            .unwrap()
            .unwrap();

        sample_display_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            &crate::BoardTransitions {
                duration_ms: 200,
                sketch: false,
                structural: false,
                custom_fonts: Default::default(),
            },
        )
        .unwrap();

        // Go grid_steps.go uses the displayed predecessor and the original
        // alignment to the parent when a subsequent sibling becomes adjacent.
        for i in [0, 2] {
            let scenario = root.board_at(&[(1, i)]);
            assert!(!scenario.layout_continuity);
            assert!(scenario.tween_frame_slice().is_empty());
            assert_eq!(scenario.tween_duration_ms, 0);
        }
        for i in [1, 3] {
            let scenario = root.board_at(&[(1, i)]);
            assert!(scenario.layout_continuity);
            let frames = scenario.tween_frame_slice();
            assert_eq!(frames.len(), 12);
            assert_eq!(frames[0].as_ref().unwrap().shape_slice()[0].opacity.0, 1.0);
            assert_eq!(
                frames[3].as_ref().unwrap().shape_slice()[0].opacity.0,
                15.0 / 16.0
            );
        }
    }

    #[test]
    fn unchanged_steps_and_zero_duration_add_no_samples() {
        let mut root = tree(
            vec![shape("a", 0, 1.0, false)],
            vec![shape("a", 0, 1.0, false)],
        );
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            100,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        assert!(step(&root).tween_frames.is_none());
    }

    #[test]
    fn underline_toggle_reveals_the_underline() {
        let mut root = tree(
            vec![shape("a", 0, 1.0, false)],
            vec![shape("a", 0, 1.0, true)],
        );
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            80,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        let progress: Vec<f64> = step(&root)
            .tween_frame_slice()
            .iter()
            .map(|frame| {
                frame.as_ref().unwrap().shape_slice()[0]
                    .underline_progress
                    .unwrap()
                    .0
            })
            .collect();
        assert_eq!(progress, [0.0, 0.5]);
    }

    #[test]
    fn grid_reorder_moves_cells_between_their_slots() {
        let mut root = tree(
            vec![shape("a", 0, 1.0, false), shape("b", 100, 1.0, false)],
            vec![shape("b", 0, 1.0, false), shape("a", 100, 1.0, false)],
        );
        let object = |id: &str| TransitionObject {
            abs_id: id.into(),
            id: id.into(),
            ..Default::default()
        };
        let board = TransitionGraph {
            root_grid: true,
            objects: vec![object("a"), object("b")],
            ..Default::default()
        };
        let graph = TransitionGraph {
            steps: vec![board.clone()],
            ..board
        };
        sample_board_transitions(
            &mut root,
            &graph,
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            false,
        )
        .unwrap();
        let step = step(&root);
        assert!(step.grid_motion);
        let ends = step.tween_frame_ends_ms.as_deref().unwrap();
        assert_eq!(*ends.last().unwrap(), 300);
        assert_eq!(ends.len(), step.tween_frame_slice().len());
        // Midway, both cells travel toward each other's slot in the old paint order.
        let middle = step.tween_frame_slice()[ends.len() / 2].as_ref().unwrap();
        let ids: Vec<&str> = middle.shape_slice().iter().map(|s| s.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        let a = &middle.shape_slice()[0];
        assert!(a.pos.x > 0 && a.pos.x < 100);
    }

    fn continued(
        root: Vec<serde_json::Value>,
        step: Vec<serde_json::Value>,
        edges: Vec<serde_json::Value>,
    ) -> TargetDiagram {
        let json = serde_json::json!({
            "name": "", "config": {"animateDuration": 300, "sketch": false},
            "shapes": root, "connections": [], "root": {"id": "", "type": ""},
            "steps": [{"name": "s", "shapes": step, "connections": edges,
                "root": {"id": "", "type": ""}, "layoutContinuity": true}]
        });
        TargetDiagram::decode_json(&serde_json::to_vec(&json).unwrap())
            .unwrap()
            .unwrap()
    }

    fn objects(ids: &[&str]) -> TransitionGraph {
        TransitionGraph {
            objects: ids
                .iter()
                .map(|id| TransitionObject {
                    abs_id: (*id).to_owned(),
                    id: (*id).to_owned(),
                    ..TransitionObject::default()
                })
                .collect(),
            ..TransitionGraph::default()
        }
    }

    #[test]
    fn a_new_leaf_grows_around_its_arrival_port() {
        // d2lib buildBoardReveal: the wire is traced first, then the leaf pops
        // from the port where the wire lands and settles at its authored box.
        let edge = serde_json::json!({
            "id": "(b -> c)[0]", "src": "b", "dst": "c", "srcArrow": "none",
            "dstArrow": "triangle", "route": [{"x": 300, "y": 20}, {"x": 500, "y": 20}],
            "opacity": 1, "strokeWidth": 2, "stroke": "#000000"
        });
        let before = vec![shape("a", 0, 1.0, false), shape("b", 250, 1.0, false)];
        let mut after = before.clone();
        after.push(shape("c", 500, 1.0, false));
        let mut root = continued(before, after, vec![edge]);
        let mut graph = objects(&["a", "b"]);
        graph.steps.push(objects(&["a", "b", "c"]));
        sample_board_transitions(
            &mut root,
            &graph,
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            true,
        )
        .unwrap();
        let frames: Vec<&TargetDiagram> = step(&root)
            .tween_frame_slice()
            .iter()
            .map(|frame| frame.as_ref().unwrap())
            .collect();
        let leaf = |frame: &TargetDiagram| {
            frame
                .shape_slice()
                .iter()
                .find(|s| s.id == "c")
                .map(|s| (s.pos.x, s.width))
        };
        // The leaf is closed while its wire is drawn, opens around x=500, and lands.
        assert!(
            frames[1..4]
                .iter()
                .any(|f| leaf(f).is_some_and(|(_, w)| w < 50))
        );
        let (x, width) = leaf(frames[frames.len() / 2]).unwrap();
        assert!(x >= 500 - 1 && width <= 50 + 5, "{x} {width}");
        assert_eq!(leaf(frames[frames.len() - 1]), Some((500, 50)));
    }

    #[test]
    fn samples_of_the_root_board_carry_no_config() {
        // d2lib compileInput sets Diagram.Config after sampling (d2.go:133-148),
        // so the first frame, copied from the root, hashes without it.
        let edge = serde_json::json!({
            "id": "(a -> b)[0]", "src": "a", "dst": "b", "srcArrow": "none",
            "dstArrow": "triangle", "route": [{"x": 50, "y": 20}, {"x": 250, "y": 20}],
            "opacity": 1, "strokeWidth": 2, "stroke": "#000000"
        });
        let shapes = vec![shape("a", 0, 1.0, false), shape("b", 250, 1.0, false)];
        let mut root = continued(shapes.clone(), shapes, vec![edge]);
        sample_board_transitions(
            &mut root,
            &TransitionGraph::default(),
            300,
            MAX_RENDER_TARGET_BOARDS,
            false,
            true,
        )
        .unwrap();
        assert!(root.config.is_some());
        let first = step(&root).tween_frame_slice()[0].as_ref().unwrap();
        assert!(first.config.is_none());
    }
}
