// SPDX-License-Identifier: MPL-2.0
//! Grid cell motion between two laid-out steps. Port of d2lib/grid_motion.go,
//! grid_motion_edges.go, grid_handoff.go, grid_fold.go and grid_band.go at
//! D2 v0.10.0.
//!
//! The arithmetic follows Go's evaluation order. Where the arm64 Go compiler
//! contracts a multiply-add (FMADDD, FMSUBD, FNMSUBD in the v0.10.0 d2lib
//! disassembly), the port uses d2_rs_core's go_fmadd family, which fuses on
//! aarch64 only. Division by two compiles to a multiply by 0.5 and fuses too.

use std::collections::{HashMap, HashSet};

use d2_rs_core::{go_fmadd, go_fmsub, go_fnmsub};

use super::super::d2svg::{geo, label, shape};
use super::super::{
    GoFloat, GoSlice, HashIntPoint, HashPoint, TargetConnection, TargetDiagram, TargetMotionBox,
    TargetShape, ease_in_out, rendered_xy,
};
use super::{TransitionGraph, frame_elements};

const GRID_HANDOFF_MS: i64 = 420;
const GRID_POP_MS: i64 = 360;
/// Fraction of a step reserved for revealing or hiding details.
const GRID_FOLD_FADE: f64 = 0.28;

pub(super) fn grid_phase(t: f64, start: f64, end: f64) -> f64 {
    0f64.max(1f64.min((t - start) / (end - start)))
}

pub(super) fn grid_ease(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

pub(super) fn grid_lerp_int(a: i64, b: i64, t: f64) -> i64 {
    go_fmadd(b as f64 - a as f64, t, a as f64).round() as i64
}

/// 1 - gridEase(t): the inlined product t*t*(3-2t) fuses into FMSUBD.
pub(super) fn grid_ease_complement(t: f64) -> f64 {
    go_fmsub(t * t, 3.0 - 2.0 * t, 1.0)
}

/// Sample the same gesture forward for entry and backward for exit.
fn grid_pop(visible: f64) -> (f64, f64) {
    (
        go_fmadd(0.65, ease_in_out(visible), 0.35),
        ease_in_out(1.0_f64.min(2.0 * visible)),
    )
}

pub(super) fn same_slot(a: &TargetShape, b: &TargetShape) -> bool {
    rendered_xy(a) == rendered_xy(b) && a.width == b.width && a.height == b.height
}

#[derive(Clone)]
struct GridNode {
    shape: TargetShape,
    parent: Option<usize>,
    children: Vec<usize>,
    in_grid: bool,
    grid_cell: bool,
    is_grid: bool,
    contains_grid: bool,
}

/// The nodes of one board, keyed by shape ID (the last shape with an ID wins).
struct GridNodes {
    nodes: Vec<GridNode>,
    by_id: HashMap<String, usize>,
}

impl GridNodes {
    fn get(&self, id: &str) -> Option<&GridNode> {
        self.by_id.get(id).map(|&i| &self.nodes[i])
    }

    fn contains(&self, id: &str) -> bool {
        self.by_id.contains_key(id)
    }

    fn parent_id(&self, n: &GridNode) -> &str {
        n.parent.map_or("", |p| self.nodes[p].shape.id.as_str())
    }

    /// Nodes reachable through the ID map, in board order. Go ranges over
    /// the map; every caller here is independent of that order.
    fn live(&self) -> impl Iterator<Item = (usize, &GridNode)> {
        self.nodes
            .iter()
            .enumerate()
            .filter(|(i, n)| self.by_id.get(&n.shape.id) == Some(i))
    }
}

/// gridShapeNodes.
fn grid_shape_nodes(board: &TargetDiagram) -> GridNodes {
    let shapes = board.shape_slice();
    let mut nodes = GridNodes {
        nodes: Vec::with_capacity(shapes.len()),
        by_id: HashMap::with_capacity(shapes.len()),
    };
    for s in shapes {
        nodes.by_id.insert(s.id.clone(), nodes.nodes.len());
        nodes.nodes.push(GridNode {
            shape: s.clone(),
            parent: None,
            children: Vec::new(),
            in_grid: false,
            grid_cell: false,
            is_grid: false,
            contains_grid: false,
        });
    }
    nodes
}

/// gridNodes.
fn grid_nodes(board: &TargetDiagram, graph: &TransitionGraph) -> Option<GridNodes> {
    if !graph.root_grid && !graph.objects.iter().any(|o| o.grid) {
        return None;
    }
    let mut nodes = grid_shape_nodes(board);
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); graph.objects.len()];
    let mut root_children = Vec::new();
    for (i, o) in graph.objects.iter().enumerate() {
        match o.parent {
            Some(parent) => children[parent].push(i),
            None => root_children.push(i),
        }
    }
    struct Walk<'a> {
        graph: &'a TransitionGraph,
        children: &'a [Vec<usize>],
        nodes: &'a mut GridNodes,
    }
    fn walk(
        w: &mut Walk<'_>,
        object: Option<usize>,
        kids: &[usize],
        parent: Option<usize>,
        in_grid: bool,
    ) {
        let object_grid = object.map_or(w.graph.root_grid, |o| w.graph.objects[o].grid);
        for &child in kids {
            let o = &w.graph.objects[child];
            let Some(&node) = w.nodes.by_id.get(&o.abs_id) else {
                continue;
            };
            let is_grid = o.grid;
            // Constant-near objects are laid out separately from the root grid.
            let detached = object.is_none() && o.constant_near;
            let n = &mut w.nodes.nodes[node];
            n.parent = parent;
            n.is_grid = is_grid;
            n.grid_cell = object_grid && !detached;
            n.in_grid = is_grid || (in_grid && !detached);
            let node_in_grid = n.in_grid;
            if let Some(parent) = parent {
                w.nodes.nodes[parent].children.push(node);
            }
            let grandchildren = w.children[child].clone();
            walk(w, Some(child), &grandchildren, Some(node), node_in_grid);
            let n = &w.nodes.nodes[node];
            if let Some(parent) = parent
                && (n.is_grid || n.contains_grid)
            {
                w.nodes.nodes[parent].contains_grid = true;
            }
        }
    }
    let mut w = Walk {
        graph,
        children: &children,
        nodes: &mut nodes,
    };
    walk(&mut w, None, &root_children, None, graph.root_grid);
    Some(nodes)
}

struct Item {
    from: Option<TargetShape>,
    to: Option<TargetShape>,
    /// A whole entering or leaving subtree scales around its outermost new
    /// cell, following the nearest surviving parent as the grid rearranges.
    pivot: Option<TargetShape>,
    /// The ID of the parent's item.
    parent: Option<String>,
}

impl Item {
    /// gridMotionItem.position.
    fn position(&self, t: f64) -> (f64, f64) {
        let (ax, ay) = rendered_xy(self.from.as_ref().unwrap());
        let (bx, by) = rendered_xy(self.to.as_ref().unwrap());
        (go_fmadd(bx - ax, t, ax), go_fmadd(by - ay, t, ay))
    }
}

/// Preserve the integer layout anchor and exact painted position together.
fn set_motion_position(shape: &mut TargetShape, x: f64, y: f64, moving: bool) {
    let (rx, ry) = (x.round(), y.round());
    shape.pos = HashIntPoint {
        x: rx as i64,
        y: ry as i64,
    };
    shape.motion_offset = (moving || x != rx || y != ry).then_some(HashPoint {
        x: GoFloat(x - rx),
        y: GoFloat(y - ry),
    });
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum GridBand {
    #[default]
    None,
    Open,
    Close,
}

pub(super) struct GridMotion {
    items: HashMap<String, Item>,
    removed: Vec<TargetShape>,
    paint_order: Option<HashMap<String, usize>>,
    has_enter: bool,
    has_exit: bool,
    moves: bool,
    edges: GridMotionEdges,
    bands: HashMap<String, GridBand>,
    folds: HashMap<String, GridFold>,
    fold_start: f64,
    fold_end: f64,
    details: HashMap<String, GridFoldDetail>,
    handoffs: Option<GridHandoffs>,
}

/// planGridStep.
pub(super) fn plan_grid_step(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_graph: &TransitionGraph,
    next_graph: &TransitionGraph,
) -> Option<(GridMotion, i64)> {
    // A folder contributes no playback slot. An explicitly empty grid, or a
    // step removing the last cell, does have an observable animation state.
    if prev.is_folder_only && (!prev.shape_slice().is_empty() || !prev_graph.root_grid) {
        return None;
    }
    if next.is_folder_only && !next.shape_slice().is_empty() {
        return None;
    }
    let motion = GridMotion::new(prev, next, prev_graph, next_graph)?;
    let mut cost = frame_elements(prev) + frame_elements(next);
    if let Some(handoffs) = &motion.handoffs {
        cost += 3 * handoffs.pairs.len() as i64;
    }
    Some((motion, cost))
}

impl GridMotion {
    /// newGridMotion.
    fn new(
        from: &TargetDiagram,
        to: &TargetDiagram,
        from_graph: &TransitionGraph,
        to_graph: &TransitionGraph,
    ) -> Option<GridMotion> {
        let (old, next) = (grid_nodes(from, from_graph), grid_nodes(to, to_graph));
        if old.is_none() && next.is_none() {
            return None;
        }
        // A step can turn the first grid on or the last grid off. Its existing
        // shapes still have identities on the side with no grid.
        let old = old.unwrap_or_else(|| grid_shape_nodes(from));
        let next = next.unwrap_or_else(|| grid_shape_nodes(to));
        let mut m = GridMotion {
            items: HashMap::new(),
            removed: Vec::new(),
            paint_order: None,
            has_enter: false,
            has_exit: false,
            moves: false,
            edges: GridMotionEdges::default(),
            bands: HashMap::new(),
            folds: HashMap::new(),
            fold_start: 0.0,
            fold_end: 0.0,
            details: HashMap::new(),
            handoffs: None,
        };
        for s in to.shape_slice() {
            let (a, b) = (old.get(&s.id), next.get(&s.id));
            let b = b.expect("next node for every target shape");
            if !b.in_grid && a.is_none_or(|a| !a.in_grid) {
                continue;
            }
            let mut item = Item {
                from: None,
                to: Some(b.shape.clone()),
                pivot: None,
                parent: None,
            };
            match a {
                None => m.has_enter = true,
                Some(a) => {
                    item.from = Some(a.shape.clone());
                    if !same_slot(&a.shape, &b.shape) {
                        m.moves = true;
                    } else if to.tween_frame_slice().is_empty() {
                        // A paint sample can reflow an intermediate label and displace
                        // a stationary neighbor. Pin it only when paint frames exist.
                        continue;
                    }
                }
            }
            m.items.insert(s.id.clone(), item);
        }
        for s in from.shape_slice() {
            if !next.contains(&s.id) && old.get(&s.id).is_some_and(|n| n.in_grid) {
                m.items.insert(
                    s.id.clone(),
                    Item {
                        from: Some(s.clone()),
                        to: None,
                        pivot: None,
                        parent: None,
                    },
                );
                m.removed.push(s.clone());
                m.has_exit = true;
            }
        }
        if !m.moves && !m.has_enter && !m.has_exit && !m.paint_reflows_slots(from, to, &next) {
            return None;
        }
        m.bands = plan_grid_bands(&old, &next);
        m.add_grid_surroundings(&old, &next);
        m.plan_grid_folds(&old, &next);
        m.handoffs = detect_grid_handoffs(&old, &next);
        // During a pure reorder, retain the original stacking order while cells
        // cross. The renderer still applies explicit z-indices and container depth.
        let (from_shapes, to_shapes) = (from.shape_slice(), to.shape_slice());
        if m.moves
            && !m.has_enter
            && !m.has_exit
            && from_shapes.len() == to_shapes.len()
            && !from_shapes.iter().zip(to_shapes).all(|(a, b)| a.id == b.id)
        {
            let mut order = HashMap::with_capacity(from_shapes.len());
            let mut complete = true;
            for (i, s) in from_shapes.iter().enumerate() {
                if !next.contains(&s.id) {
                    // An unrelated edit also changed membership.
                    complete = false;
                    break;
                }
                order.insert(s.id.clone(), i);
            }
            if complete {
                m.paint_order = Some(order);
            }
        }
        let ids: Vec<String> = m.items.keys().cloned().collect();
        for id in &ids {
            let item = &m.items[id];
            let origin = match (&item.from, &item.to) {
                (None, _) => next
                    .get(id)
                    .map(|n| bubble_origin(&next, n, &old, &m.items)),
                (_, None) => old.get(id).map(|n| bubble_origin(&old, n, &next, &m.items)),
                _ => None,
            };
            if let Some((pivot, parent)) = origin {
                let item = m.items.get_mut(id).unwrap();
                item.pivot = Some(pivot);
                item.parent = parent;
            }
        }
        let moving: HashSet<String> = m.items.keys().cloned().collect();
        m.edges = GridMotionEdges::new(from, to, [from_graph, to_graph], &moving);
        Some(m)
    }

    /// paintReflowsSlots: an intermediate counter or label can shrink briefly,
    /// even when both endpoint grids occupy identical slots. Keep those slots
    /// only if each sampled shape still fits.
    fn paint_reflows_slots(
        &self,
        from: &TargetDiagram,
        to: &TargetDiagram,
        next: &GridNodes,
    ) -> bool {
        let (from_shapes, to_shapes) = (from.shape_slice(), to.shape_slice());
        if to.tween_frame_slice().is_empty()
            || from_shapes.len() != to_shapes.len()
            || from.connection_slice().len() != to.connection_slice().len()
        {
            return false;
        }
        // Leave independent membership or layout edits to their own planner.
        for s in from_shapes {
            if next.get(&s.id).is_none_or(|n| !same_slot(s, &n.shape)) {
                return false;
            }
        }
        for (a, b) in from.connection_slice().iter().zip(to.connection_slice()) {
            if a.id != b.id {
                return false;
            }
        }
        let mut drift = false;
        for frame in to.tween_frame_slice().iter().flatten() {
            for s in frame.shape_slice() {
                let Some(item) = self.items.get(&s.id) else {
                    if next.get(&s.id).is_none_or(|n| !same_slot(s, &n.shape)) {
                        return false;
                    }
                    continue;
                };
                let item_to = item.to.as_ref().expect("paint items have a destination");
                if s.width > item_to.width || s.height > item_to.height {
                    return false;
                }
                if !same_slot(s, item_to) {
                    drift = true;
                }
            }
        }
        drift
    }

    /// addGridSurroundings: a reflow can resize containers enclosing a grid
    /// and displace their neighbors.
    fn add_grid_surroundings(&mut self, old: &GridNodes, next: &GridNodes) {
        // External shapes follow the grid clock, including the earlier slide
        // during a band insertion when all the changing cells share that timing.
        let mut layout_band = GridBand::None;
        for (id, item) in &self.items {
            if let (Some(from), Some(to)) = (&item.from, &item.to)
                && same_slot(from, to)
            {
                continue;
            }
            let band = self.bands.get(id).copied().unwrap_or_default();
            if band == GridBand::None || (layout_band != GridBand::None && layout_band != band) {
                layout_band = GridBand::None;
                break;
            }
            layout_band = band;
        }
        for (_, b) in next.live() {
            let Some(a) = old.get(&b.shape.id) else {
                continue;
            };
            if b.in_grid || a.in_grid || same_slot(&a.shape, &b.shape) {
                continue;
            }
            if !a.contains_grid
                && !b.contains_grid
                && (a.shape.width != b.shape.width || a.shape.height != b.shape.height)
            {
                continue;
            }
            self.items.insert(
                b.shape.id.clone(),
                Item {
                    from: Some(a.shape.clone()),
                    to: Some(b.shape.clone()),
                    pivot: None,
                    parent: None,
                },
            );
            self.moves = true;
            if layout_band != GridBand::None {
                self.bands.insert(b.shape.id.clone(), layout_band);
            }
        }
    }

    /// popWindows gives membership changes their own short gestures within the step.
    fn pop_windows(&self, duration_ms: i64) -> (i64, i64, i64) {
        let (mut enter_start, mut enter_end, mut exit_end) = (0, 0, 0);
        if self.has_exit {
            exit_end = GRID_POP_MS.min(duration_ms);
            if self.has_enter {
                exit_end = exit_end.min((duration_ms + 1) / 2);
            }
        }
        if self.has_enter {
            if self.moves {
                // Let the old occupants move out of the incoming cells.
                enter_start = duration_ms / 2;
            } else if self.has_exit {
                // A direct replacement overlaps only the tail of the exit.
                enter_start = 3 * exit_end / 4;
            }
            enter_end = duration_ms.min(enter_start + GRID_POP_MS);
        }
        (enter_start, enter_end, exit_end)
    }

    /// Sample quick membership changes about every display frame, even on long
    /// steps. Reserve the remaining frame budget for full-step paint and
    /// position changes.
    pub(super) fn sample_boundaries(
        &self,
        duration: i64,
        paint_count: usize,
        sampling: super::TweenSampling,
    ) -> Vec<i64> {
        let frame_limit = sampling.capacity() as i64;
        let gap_frames = |gap: i64, extra_ms: i64| match sampling {
            super::TweenSampling::Legacy => {
                let spacing = 17 + extra_ms;
                (gap + spacing - 1) / spacing
            }
            // A 60 Hz interval can span 17 whole milliseconds after rounding.
            super::TweenSampling::Display => 1 + (gap - 1) * 60 / (1000 + extra_ms * 60),
        };
        let (enter_start, enter_end, exit_end) = self.pop_windows(duration);
        let mut end_ms = duration;
        if !self.moves && paint_count == 0 {
            // Once a pure pop settles, return playback to the board so its own
            // independent animations can continue during the remaining hold.
            end_ms = enter_end.max(exit_end);
        }
        // Preserve the fast label roll and each synchronized band pop on long steps.
        let mut windows = vec![(0, exit_end), (enter_start, enter_end)];
        if self.handoffs.is_some() {
            let end = GRID_HANDOFF_MS.min(duration);
            end_ms = end_ms.max(end);
            windows.push((0, end));
        }
        let mut seen_bands = [false; 3];
        for band in self.bands.values() {
            let index = *band as usize;
            if !seen_bands[index] {
                windows.push(band.window(duration));
                seen_bands[index] = true;
            }
        }
        let mut events = vec![0, end_ms];
        for &(start, end) in &windows {
            events.push(start);
            events.push(end);
        }
        events.sort_unstable();
        events.dedup();
        let mut times = Vec::new();
        for pair in events.windows(2) {
            let (start, end) = (pair[0], pair[1]);
            let mut count = 1;
            for &(w0, w1) in &windows {
                if start >= w0 && start < w1 {
                    count = gap_frames(end - start, 0);
                    break;
                }
            }
            for j in 0..count {
                times.push(start + j * (end - start) / count);
            }
        }

        // Retain the original paint boundaries where possible. On long transitions
        // spread the available samples over the entire paint tween.
        let paint_count = paint_count as i64;
        let count = paint_count.min(frame_limit - times.len() as i64);
        for j in 0..count.max(0) {
            let paint_index = j * paint_count / count;
            times.push(paint_index * duration / paint_count);
        }
        times.sort_unstable();
        times.dedup();
        if !self.moves {
            times.push(end_ms);
            return times;
        }

        // Subdivide the remaining gaps evenly. Increase spacing only when needed
        // to stay within the existing per-transition limit.
        let mut anchors = times.clone();
        anchors.push(duration);
        let frame_count = |extra_ms: i64| -> i64 {
            times
                .iter()
                .enumerate()
                .map(|(i, &t)| gap_frames(anchors[i + 1] - t, extra_ms))
                .sum()
        };
        let mut extra_ms = 0;
        if frame_count(extra_ms) > frame_limit {
            // sort.Search(duration, ...): the smallest extra in [0, duration).
            let (mut lo, mut hi) = (0, duration);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if frame_count(mid) <= frame_limit {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            extra_ms = lo;
        }
        let mut samples = Vec::with_capacity(frame_count(extra_ms) as usize + 1);
        for (i, &start) in times.iter().enumerate() {
            let gap = anchors[i + 1] - start;
            let n = gap_frames(gap, extra_ms);
            for j in 0..n {
                samples.push(start + j * gap / n);
            }
        }
        samples.push(duration);
        samples
    }

    /// gridMotion.sample.
    pub(super) fn sample(
        &self,
        base: &TargetDiagram,
        elapsed_ms: f64,
        duration_ms: i64,
    ) -> TargetDiagram {
        let mut result = base.detached_sample();
        let base_shapes = base.shape_slice();
        let mut shapes: Vec<TargetShape> =
            Vec::with_capacity(base_shapes.len() + self.removed.len());
        let fraction = elapsed_ms / duration_ms as f64;
        let layout_phase = if self.folds.is_empty() {
            fraction
        } else {
            grid_phase(fraction, self.fold_start, self.fold_end)
        };
        let travel = ease_in_out(layout_phase);
        let elapsed = elapsed_ms;
        let (enter_start, enter_end, exit_end) = self.pop_windows(duration_ms);
        // A connection alone can enter or leave during a shuffle. In that case
        // its fade follows the step clock alongside the moving endpoints.
        let (mut enter_scale, mut exit_scale) = (1.0, 1.0);
        let (mut enter_opacity, mut exit_opacity) = (travel, ease_in_out(1.0 - fraction));
        if self.has_enter {
            (enter_scale, enter_opacity) =
                grid_pop(grid_phase(elapsed, enter_start as f64, enter_end as f64));
        }
        if self.has_exit {
            (exit_scale, exit_opacity) = grid_pop(1.0 - grid_phase(elapsed, 0.0, exit_end as f64));
        }
        // Edges involving a membership change follow that cell's visibility.
        let mut visibility: Option<HashMap<String, f64>> =
            (!self.edges.pairs.is_empty()).then(HashMap::new);
        let member = |shape: TargetShape,
                      item: &Item,
                      scale: f64,
                      alpha: f64,
                      visibility: &mut Option<HashMap<String, f64>>|
         -> (TargetShape, bool) {
            let id = shape.id.clone();
            let (mut shape, mut alpha, mut scale) = (shape, alpha, scale);
            if let Some(detail) = self.details.get(&id) {
                (shape, alpha) = detail.sample(&self.folds, shape, fraction, travel);
            } else {
                let mut position = travel;
                let band = self.bands.get(&id).copied().unwrap_or_default();
                if band != GridBand::None {
                    (_, scale, alpha) = band.sample(elapsed_ms, duration_ms);
                }
                if let Some(parent) = item.parent.as_ref().and_then(|p| self.items.get(p))
                    && let Some(parent_to) = &parent.to
                    && !self.folds.contains_key(&parent_to.id)
                {
                    let band = self.bands.get(&parent_to.id).copied().unwrap_or_default();
                    if band != GridBand::None {
                        (position, _, _) = band.sample(elapsed_ms, duration_ms);
                    }
                }
                if alpha > 0.0 {
                    shape = self.bubble(item, shape, scale, alpha, position);
                }
            }
            if let Some(visibility) = visibility {
                visibility.insert(id, alpha);
            }
            (shape, alpha > 0.0)
        };
        for shape in base_shapes {
            let Some(item) = self.items.get(&shape.id) else {
                shapes.push(shape.clone());
                continue;
            };
            if item.from.is_none() {
                let (shape, visible) = member(
                    shape.clone(),
                    item,
                    enter_scale,
                    enter_opacity,
                    &mut visibility,
                );
                if visible {
                    shapes.push(shape);
                }
            } else if item.to.is_some() {
                let mut shape = shape.clone();
                let mut position = travel;
                let fold = self.folds.get(&shape.id);
                if let Some(fold) = fold {
                    fold.caption(&mut shape, travel);
                } else {
                    let band = self.bands.get(&shape.id).copied().unwrap_or_default();
                    if band != GridBand::None {
                        (position, _, _) = band.sample(elapsed_ms, duration_ms);
                    }
                }
                let (from, to) = (item.from.as_ref().unwrap(), item.to.as_ref().unwrap());
                let (x, y) = item.position(position);
                if fold.is_some() {
                    // Fold captions use absolute integer clip anchors.
                    shape.pos = HashIntPoint {
                        x: x.round() as i64,
                        y: y.round() as i64,
                    };
                    shape.motion_offset = None;
                } else {
                    let moving =
                        position > 0.0 && position < 1.0 && rendered_xy(from) != rendered_xy(to);
                    set_motion_position(&mut shape, x, y, moving);
                }
                shape.width = grid_lerp_int(from.width, to.width, position);
                shape.height = grid_lerp_int(from.height, to.height, position);
                shapes.push(shape);
            }
        }
        for s in &self.removed {
            let (shape, visible) = member(
                s.clone(),
                &self.items[&s.id],
                exit_scale,
                exit_opacity,
                &mut visibility,
            );
            if visible {
                shapes.push(shape);
            }
        }
        if let Some(order) = &self.paint_order
            && fraction < 1.0
        {
            shapes.sort_by_key(|s| order.get(&s.id).copied().unwrap_or(0));
        }
        if let Some(handoffs) = &self.handoffs {
            shapes = handoffs.apply(shapes, elapsed_ms, duration_ms);
            if let Some(visibility) = &mut visibility {
                let t_phase = grid_phase(elapsed, 0.0, GRID_HANDOFF_MS.min(duration_ms) as f64);
                let t = ease_in_out(t_phase);
                for pair in &handoffs.pairs {
                    visibility.insert(pair.from.id.clone(), 1.0 - t);
                    visibility.insert(pair.to.id.clone(), t);
                }
            }
        }
        let edge_shapes = match &self.handoffs {
            Some(handoffs) => handoffs.edge_shapes(&shapes),
            None => shapes.clone(),
        };
        // gridMotionEdges.sample and gridHandoffs.bindEdges return their input
        // slice, including a nil one, when they have nothing to change.
        let mut connections = base.connections.clone();
        if !self.edges.pairs.is_empty() {
            connections = Some(GoSlice::from(self.edges.sample(
                base.connection_slice(),
                &edge_shapes,
                travel,
                enter_opacity,
                exit_opacity,
                visibility.as_ref(),
            )));
        }
        if let Some(handoffs) = &self.handoffs
            && connections
                .as_deref()
                .is_some_and(|edges| !edges.is_empty())
        {
            let edges = connections.as_deref().unwrap().to_vec();
            connections = Some(GoSlice::from(handoffs.bind_edges(
                edges,
                elapsed_ms,
                duration_ms,
            )));
        }
        result.shapes = Some(GoSlice::from(shapes));
        result.connections = connections;
        result
    }

    /// gridMotionItem.bubble.
    fn bubble(
        &self,
        item: &Item,
        mut s: TargetShape,
        scale: f64,
        opacity: f64,
        travel: f64,
    ) -> TargetShape {
        // A concurrent numeric tween can produce a separately laid-out paint
        // sample. Grow around the incoming board's slot even when that sample
        // places a neighbor at a different width. Removed cells already come
        // from the outgoing board.
        if let Some(to) = &item.to {
            s.pos = to.pos.clone();
            s.motion_offset = to.motion_offset.clone();
            s.width = to.width;
            s.height = to.height;
        }
        let p = item.pivot.as_ref().expect("membership items have a pivot");
        let (px, py) = rendered_xy(p);
        let (cx, cy) = (
            go_fmadd(p.width as f64, 0.5, px),
            go_fmadd(p.height as f64, 0.5, py),
        );
        let (ox, oy) = rendered_xy(&s);
        let mut x = go_fmadd(ox - cx, scale, cx);
        let mut y = go_fmadd(oy - cy, scale, cy);
        if let Some(parent) = item.parent.as_ref().and_then(|p| self.items.get(p))
            && let (Some(parent_from), Some(parent_to)) = (&parent.from, &parent.to)
        {
            let (offset_x, offset_y) = if item.to.is_some() {
                rendered_xy(parent_to)
            } else {
                rendered_xy(parent_from)
            };
            let (parent_x, parent_y) = parent.position(travel);
            x += parent_x - offset_x;
            y += parent_y - offset_y;
        }
        let mut s = scale_motion_shape(s, x, y, scale, opacity);
        set_motion_position(&mut s, x, y, x != ox || y != oy);
        s
    }
}

/// gridMotionItem.bubbleOrigin: the pivot and the parent item's ID.
fn bubble_origin(
    nodes: &GridNodes,
    n: &GridNode,
    other: &GridNodes,
    items: &HashMap<String, Item>,
) -> (TargetShape, Option<String>) {
    let mut n = n;
    while let Some(parent) = n.parent.map(|p| &nodes.nodes[p])
        && parent.in_grid
        && !other.contains(&parent.shape.id)
    {
        n = parent;
    }
    let parent = n
        .parent
        .map(|p| nodes.nodes[p].shape.id.clone())
        .filter(|id| items.contains_key(id));
    (n.shape.clone(), parent)
}

/// scaleMotionShape: scale the body, text and decorations together at a
/// sampled top-left point.
pub(super) fn scale_motion_shape(
    mut s: TargetShape,
    x: f64,
    y: f64,
    scale: f64,
    opacity: f64,
) -> TargetShape {
    s.pos = HashIntPoint {
        x: x.round() as i64,
        y: y.round() as i64,
    };
    let scaled = |v: i64| -> i64 {
        if v == 0 {
            0
        } else {
            1.max((v as f64 * scale).round() as i64)
        }
    };
    s.width = scaled(s.width);
    s.height = scaled(s.height);
    s.font_size = scaled(s.font_size);
    s.label_width = scaled(s.label_width);
    s.label_height = scaled(s.label_height);
    if s.language == "latex" && scale != 1.0 {
        s.motion_scale = GoFloat(scale);
    }
    if scale != 1.0 {
        let rendered = s.stroke_width as f64 + s.stroke_width_offset.0;
        s.stroke_width = scaled(s.stroke_width);
        // grid_motion.go:428 FNMSUBD: rendered*scale - width in one rounding.
        s.stroke_width_offset = GoFloat(go_fnmsub(rendered, scale, s.stroke_width as f64));
    }
    s.border_radius = scaled(s.border_radius);
    s.icon_border_radius = scaled(s.icon_border_radius);
    if scale != 1.0
        && let Some(columns) = s.columns.as_deref_mut()
        && !columns.is_empty()
    {
        for c in columns {
            c.name.label_width = scaled(c.name.label_width);
            c.type_text.label_width = scaled(c.type_text.label_width);
        }
    }
    s.opacity = GoFloat(s.opacity.0 * opacity);
    s
}

// ---- grid_band.go ----

impl GridBand {
    /// On insertion, make room before growing the cells. Removal plays the
    /// same gesture backwards.
    fn window(self, duration: i64) -> (i64, i64) {
        let pop = GRID_POP_MS.min((duration + 1) / 2);
        if self == GridBand::Close {
            return (0, pop);
        }
        (duration - pop, duration)
    }

    fn sample(self, elapsed: f64, duration: i64) -> (f64, f64, f64) {
        let elapsed = if self == GridBand::Close {
            duration as f64 - elapsed
        } else {
            elapsed
        };
        let (start, end) = GridBand::Open.window(duration);
        // Overlap the end of the slide with the beginning of the pop.
        let settled = 1.max(start + (end - start + 3) / 4);
        let travel_phase = grid_phase(elapsed, 0.0, settled as f64);
        let mut travel = ease_in_out(travel_phase);
        let (scale, opacity) = grid_pop(grid_phase(elapsed, start as f64, end as f64));
        if self == GridBand::Close {
            travel = 1.0 - travel;
        }
        (travel, scale, opacity)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BandSlot {
    row: i64,
    col: i64,
}

struct BandMatrix {
    rows: i64,
    cols: i64,
    slots: HashMap<String, BandSlot>,
}

fn grid_band_axis(nodes: &[&GridNode], vertical: bool) -> Option<(HashMap<String, i64>, i64)> {
    let mut spans = Vec::with_capacity(nodes.len());
    for n in nodes {
        let s = &n.shape;
        let (start, size) = if vertical {
            (s.pos.y, s.height)
        } else {
            (s.pos.x, s.width)
        };
        if size <= 0 {
            return None;
        }
        spans.push((s.id.as_str(), start, start + size));
    }
    spans.sort_by_key(|span| span.1);
    let mut index = HashMap::with_capacity(nodes.len());
    let (mut count, mut end, mut shared_end) = (0i64, 0i64, 0i64);
    for (id, start, span_end) in spans {
        if count == 0 || start >= end {
            count += 1;
            end = span_end;
            shared_end = span_end;
        } else {
            // A track needs a common cross-section through every cell.
            if start >= shared_end {
                return None;
            }
            end = end.max(span_end);
            shared_end = shared_end.min(span_end);
        }
        index.insert(id.to_owned(), count - 1);
    }
    Some((index, count))
}

fn grid_band_layout(nodes: &[&GridNode]) -> Option<BandMatrix> {
    let (x, cols) = grid_band_axis(nodes, false).unwrap_or_default();
    let (y, rows) = grid_band_axis(nodes, true).unwrap_or_default();
    if rows == 0 || cols == 0 || nodes.len() as i64 % cols != 0 || nodes.len() as i64 / cols != rows
    {
        return None;
    }
    let mut slots = HashMap::with_capacity(nodes.len());
    let mut occupied = HashSet::with_capacity(nodes.len());
    for n in nodes {
        let id = &n.shape.id;
        let slot = BandSlot {
            row: y[id],
            col: x[id],
        };
        if !occupied.insert(slot) {
            return None;
        }
        slots.insert(id.clone(), slot);
    }
    Some(BandMatrix { rows, cols, slots })
}

/// hasGridBand: every new ID must fill the same complete stripe. Dropping it
/// must restore the exact former matrix, including the IDs on either side.
fn has_grid_band(compact: &[&GridNode], expanded: &[&GridNode], compact_board: &GridNodes) -> bool {
    let (Some(a), Some(b)) = (grid_band_layout(compact), grid_band_layout(expanded)) else {
        return false;
    };
    let row = b.rows == a.rows + 1 && b.cols == a.cols && b.cols > 1;
    let column = b.cols == a.cols + 1 && b.rows == a.rows && b.rows > 1;
    if !row && !column {
        return false;
    }
    let axis = |s: BandSlot| if row { s.row } else { s.col };
    let mut stripe = -1;
    for (id, s) in &b.slots {
        if a.slots.contains_key(id) {
            continue;
        }
        if compact_board.contains(id) || (stripe != -1 && stripe != axis(*s)) {
            return false;
        }
        stripe = axis(*s);
    }
    if stripe == -1 {
        return false;
    }
    for (id, old) in &a.slots {
        let Some(&new_slot) = b.slots.get(id) else {
            return false;
        };
        if axis(new_slot) == stripe {
            return false;
        }
        let mut new_slot = new_slot;
        if axis(new_slot) > stripe {
            if row {
                new_slot.row -= 1;
            } else {
                new_slot.col -= 1;
            }
        }
        if *old != new_slot {
            return false;
        }
    }
    // A simple append with stationary neighbors can pop immediately.
    expanded.iter().any(|n| {
        compact_board
            .get(&n.shape.id)
            .is_some_and(|prev| !same_slot(&n.shape, &prev.shape))
    })
}

fn grid_band_groups(nodes: &GridNodes) -> HashMap<String, Vec<&GridNode>> {
    let mut groups: HashMap<String, Vec<&GridNode>> = HashMap::new();
    for (_, n) in nodes.live() {
        if !n.grid_cell {
            continue;
        }
        groups
            .entry(nodes.parent_id(n).to_owned())
            .or_default()
            .push(n);
    }
    groups
}

fn plan_grid_bands(old: &GridNodes, next: &GridNodes) -> HashMap<String, GridBand> {
    let (before, after) = (grid_band_groups(old), grid_band_groups(next));
    let mut rules = HashMap::new();
    for (id, a) in &before {
        let b = after.get(id).map_or(&[][..], Vec::as_slice);
        if b.len() >= a.len() + 2 && has_grid_band(a, b, old) {
            rules.insert(id.clone(), GridBand::Open);
        } else if a.len() >= b.len() + 2 && has_grid_band(b, a, next) {
            rules.insert(id.clone(), GridBand::Close);
        }
    }
    if rules.is_empty() {
        return HashMap::new();
    }
    let mut plans = HashMap::new();
    // The larger board contains the band and its surviving neighbors. Only
    // descendants of an actual entering/leaving cell join its pop.
    let mut mark = |nodes: &GridNodes, other: &GridNodes, direction: GridBand| {
        fn visit(
            nodes: &GridNodes,
            other: &GridNodes,
            rules: &HashMap<String, GridBand>,
            plans: &mut HashMap<String, GridBand>,
            direction: GridBand,
            n: usize,
            inherited: GridBand,
            in_stripe: bool,
        ) {
            let node = &nodes.nodes[n];
            let id = &node.shape.id;
            let own = rules.get(id).copied();
            let band = own.unwrap_or(inherited);
            let prev = other.get(id);
            if band == direction
                && ((prev.is_none() && in_stripe)
                    || prev.is_some_and(|prev| !same_slot(&node.shape, &prev.shape)))
            {
                plans.insert(id.clone(), direction);
            }
            for &child in &node.children {
                let mut inside = in_stripe;
                if own.is_some() {
                    inside = !other.contains(&nodes.nodes[child].shape.id);
                }
                visit(nodes, other, rules, plans, direction, child, band, inside);
            }
        }
        for (i, n) in nodes.live() {
            if n.parent.is_none() {
                let band = if n.grid_cell {
                    rules.get("").copied().unwrap_or_default()
                } else {
                    GridBand::None
                };
                visit(
                    nodes,
                    other,
                    &rules,
                    &mut plans,
                    direction,
                    i,
                    band,
                    band != GridBand::None && !other.contains(&n.shape.id),
                );
            }
        }
    };
    mark(next, old, GridBand::Open);
    mark(old, next, GridBand::Close);
    plans
}

// ---- grid_fold.go ----

/// A rectangle that survives both boards can change from a summary cell to
/// a grid of details. Closing is exactly the same reveal played backwards.
struct GridFold {
    closed: TargetShape,
    open: TargetShape,
    opening: bool,
}

struct GridFoldDetail {
    fold: String,
    endpoint: TargetShape,
    reveal_start: f64,
}

impl GridMotion {
    fn plan_grid_folds(&mut self, old: &GridNodes, next: &GridNodes) {
        self.fold_end = 1.0;
        for (_, a) in old.live() {
            let id = &a.shape.id;
            let Some(b) = next.get(id) else {
                continue;
            };
            if !a.grid_cell
                || !b.grid_cell
                || a.shape.shape_type != "rectangle"
                || b.shape.shape_type != "rectangle"
            {
                continue;
            }
            let opening = a.children.is_empty();
            let (closed, open) = if opening { (a, b) } else { (b, a) };
            if !closed.children.is_empty()
                || !open.is_grid
                || open.children.is_empty()
                || (open.shape.width <= closed.shape.width
                    && open.shape.height <= closed.shape.height)
            {
                continue;
            }
            self.folds.insert(
                id.clone(),
                GridFold {
                    closed: closed.shape.clone(),
                    open: open.shape.clone(),
                    opening,
                },
            );
            if opening {
                self.fold_end = 1.0 - GRID_FOLD_FADE;
            } else {
                self.fold_start = GRID_FOLD_FADE;
            }
        }

        // The shell and its neighbors share one layout clock. When a step closes
        // one cell and opens another, fade the old details, reflow, then reveal.
        for (id, f) in &self.folds {
            let (mut start, mut end) = (self.fold_start, self.fold_end);
            let (nodes, open) = if f.opening {
                (next, next.get(id).unwrap())
            } else {
                (start, end) = (1.0 - end, 1.0 - start);
                (old, old.get(id).unwrap())
            };
            fn visit(
                details: &mut HashMap<String, GridFoldDetail>,
                nodes: &GridNodes,
                n: usize,
                fold: &str,
                reveal_start: f64,
            ) {
                let node = &nodes.nodes[n];
                details.insert(
                    node.shape.id.clone(),
                    GridFoldDetail {
                        fold: fold.to_owned(),
                        endpoint: node.shape.clone(),
                        reveal_start,
                    },
                );
                for &child in &node.children {
                    visit(details, nodes, child, fold, reveal_start);
                }
            }
            for &child in &open.children {
                // Use the child's actual slot, so cards in the same row appear
                // together and deeper rows wait until the shell can contain them.
                let s = &nodes.nodes[child].shape;
                let pad = (s.stroke_width + f.open.stroke_width + 2) / 2;
                let required = |closed: i64, expanded: i64, far_edge: i64| -> f64 {
                    if expanded <= closed {
                        return 0.0;
                    }
                    grid_phase((far_edge + pad) as f64, closed as f64, expanded as f64)
                };
                let fit = required(
                    f.closed.width,
                    f.open.width,
                    s.pos.x - f.open.pos.x + s.width,
                )
                .max(required(
                    f.closed.height,
                    f.open.height,
                    s.pos.y - f.open.pos.y + s.height,
                ));
                // From its midpoint onward smoothstep is at least its input.
                // At this time the entire card fits, including its stroke.
                visit(
                    &mut self.details,
                    nodes,
                    child,
                    id,
                    go_fmadd(end - start, 0.5f64.max(fit), start),
                );
            }
        }
    }
}

impl GridFold {
    fn progress(&self, fraction: f64) -> f64 {
        if !self.opening {
            return 1.0 - fraction;
        }
        fraction
    }

    /// Only interpolate plain, inside captions whose text persists.
    fn caption(&self, s: &mut TargetShape, t: f64) {
        let position = |s: &TargetShape| s.label_position.clone().unwrap_or_default();
        let (closed_position, open_position) = (position(&self.closed), position(&self.open));
        if self.open.label.is_empty()
            || self.open.label != self.closed.label
            || !self.open.language.is_empty()
            || !self.closed.language.is_empty()
            || open_position == closed_position
            || s.icon.is_some()
        {
            return;
        }
        let (a, b) = (
            label::Position::from_string(&closed_position),
            label::Position::from_string(&open_position),
        );
        if a.is_outside()
            || b.is_outside()
            || a.is_border()
            || b.is_border()
            || !a.is_shape_position()
            || !b.is_shape_position()
        {
            return;
        }
        let point = |s: &TargetShape, p: label::Position| {
            let b = geo::Box::new(
                geo::Point::new(s.pos.x as f64, s.pos.y as f64),
                s.width as f64,
                s.height as f64,
            );
            p.get_point_on_box(
                &b,
                label::PADDING,
                s.label_width as f64,
                s.label_height as f64,
            )
        };
        let (start, end) = (point(&self.closed, a), point(&self.open, b));
        let t = self.progress(t);
        if t == 0.0 {
            s.label_position = self.closed.label_position.clone();
            return;
        }
        if t == 1.0 {
            s.label_position = self.open.label_position.clone();
            return;
        }
        s.motion_label_top_left = Some(HashIntPoint {
            x: go_fmadd(end.x - start.x, t, start.x).round() as i64,
            y: go_fmadd(end.y - start.y, t, start.y).round() as i64,
        });
    }
}

impl GridFoldDetail {
    fn sample(
        &self,
        folds: &HashMap<String, GridFold>,
        mut s: TargetShape,
        fraction: f64,
        travel: f64,
    ) -> (TargetShape, f64) {
        let f = &folds[&self.fold];
        let visible = grid_ease(grid_phase(
            f.progress(fraction),
            self.reveal_start,
            self.reveal_start + GRID_FOLD_FADE,
        ));
        if visible == 0.0 {
            return (s, 0.0);
        }
        // A sampled paint frame can have its own intervening grid layout. Use its
        // paint, but register all the content to the authored open board's slots.
        let t = f.progress(travel);
        let pos = HashIntPoint {
            x: grid_lerp_int(f.closed.pos.x, f.open.pos.x, t),
            y: grid_lerp_int(f.closed.pos.y, f.open.pos.y, t),
        };
        s.pos = HashIntPoint {
            x: pos.x + (self.endpoint.pos.x - f.open.pos.x),
            y: pos.y + (self.endpoint.pos.y - f.open.pos.y),
        };
        s.width = self.endpoint.width;
        s.height = self.endpoint.height;
        s.opacity = GoFloat(s.opacity.0 * visible);
        if t < 1.0 {
            let inset = (f.closed.stroke_width.max(f.open.stroke_width) + 1) / 2;
            let w = grid_lerp_int(f.closed.width, f.open.width, t) - 2 * inset;
            let h = grid_lerp_int(f.closed.height, f.open.height, t) - 2 * inset;
            if w <= 0 || h <= 0 {
                return (s, 0.0);
            }
            s.motion_clip = Some(Box::new(TargetMotionBox {
                x: pos.x + inset,
                y: pos.y + inset,
                width: w,
                height: h,
            }));
        }
        (s, visible)
    }
}

// ---- grid_handoff.go ----

struct GridHandoffs {
    pairs: Vec<GridHandoff>,
    /// Pair index by either shape ID.
    by_id: HashMap<String, usize>,
}

struct GridHandoff {
    from: TargetShape,
    to: TargetShape,
    /// Stable IDs for the prefix, outgoing text, and incoming text.
    text_ids: [String; 3],
    prefix: usize,
}

/// detectGridHandoffs: a fixed slot is meaningful only if the rest of the
/// grid still identifies it.
fn detect_grid_handoffs(old: &GridNodes, next: &GridNodes) -> Option<GridHandoffs> {
    #[derive(Default)]
    struct Group<'a> {
        before: Vec<&'a GridNode>,
        after: Vec<&'a GridNode>,
        anchored: bool,
        moved: bool,
    }
    let mut groups: HashMap<String, Group<'_>> = HashMap::new();
    for (nodes, other, before) in [(old, next, true), (next, old, false)] {
        for (_, n) in nodes.live() {
            if !n.grid_cell {
                continue;
            }
            let parent = nodes.parent_id(n).to_owned();
            let g = groups.entry(parent.clone()).or_default();
            if let Some(peer) = other.get(&n.shape.id) {
                if !peer.grid_cell
                    || other.parent_id(peer) != parent
                    || !same_slot(&n.shape, &peer.shape)
                {
                    g.moved = true;
                } else {
                    g.anchored = true;
                }
            } else if before {
                g.before.push(n);
            } else {
                g.after.push(n);
            }
        }
    }
    let mut pairs = Vec::new();
    for g in groups.values() {
        if !g.anchored || g.moved || g.before.len() != 1 || g.after.len() != 1 {
            continue;
        }
        let (a, b) = (g.before[0], g.after[0]);
        if !a.children.is_empty()
            || !b.children.is_empty()
            || !handoff_compatible(&a.shape, &b.shape)
        {
            continue;
        }
        pairs.push(GridHandoff {
            from: a.shape.clone(),
            to: b.shape.clone(),
            text_ids: Default::default(),
            prefix: handoff_prefix(&a.shape, &b.shape),
        });
    }
    if pairs.is_empty() {
        return None;
    }
    pairs.sort_by(|a, b| a.to.id.cmp(&b.to.id));
    let mut by_id = HashMap::with_capacity(2 * pairs.len());
    let mut used = HashSet::new();
    for (index, p) in pairs.iter_mut().enumerate() {
        by_id.insert(p.from.id.clone(), index);
        by_id.insert(p.to.id.clone(), index);
        for (i, suffix) in ["prefix", "out", "in"].into_iter().enumerate() {
            let mut id = format!("{}.__handoff_{suffix}", p.to.id);
            while old.contains(&id) || next.contains(&id) || used.contains(&id) {
                id.push('_');
            }
            used.insert(id.clone());
            p.text_ids[i] = id;
        }
    }
    Some(GridHandoffs { pairs, by_id })
}

fn handoff_compatible(from: &TargetShape, to: &TargetShape) -> bool {
    for s in [from, to] {
        if s.shape_type != "rectangle"
            || s.icon.is_some()
            || !s.link.is_empty()
            || !s.language.is_empty()
            || s.label.is_empty()
            || s.label.contains(['\r', '\n', '\t'])
            || s.label_fill.as_deref().is_some_and(|fill| !fill.is_empty())
            || s.label_position.as_deref().unwrap_or("") != "INSIDE_MIDDLE_CENTER"
            || s.label_width <= 0
            || s.label_height <= 0
            || s.width < s.label_width
            || s.height < s.label_height
        {
            return false;
        }
    }
    // A differently styled replacement should retain its own entry and exit.
    let mut a = from.clone();
    a.id = to.id.clone();
    a.label = to.label.clone();
    a.label_width = to.label_width;
    a == *to
}

/// A monospace identifier of the same length keeps the shared glyphs in
/// exactly the same columns.
fn handoff_prefix(a: &TargetShape, b: &TargetShape) -> usize {
    if a.font_family != "mono" || a.label.len() != b.label.len() || a.label_width != b.label_width {
        return 0;
    }
    let (x, y) = (a.label.as_bytes(), b.label.as_bytes());
    if x.iter().chain(y).any(|c| !(b'!'..=b'~').contains(c)) {
        return 0;
    }
    x.iter().zip(y).take_while(|(p, q)| p == q).count()
}

impl GridHandoffs {
    fn apply(
        &self,
        shapes: Vec<TargetShape>,
        elapsed_ms: f64,
        duration_ms: i64,
    ) -> Vec<TargetShape> {
        let t = grid_phase(elapsed_ms, 0.0, GRID_HANDOFF_MS.min(duration_ms) as f64);
        let mut result = Vec::with_capacity(shapes.len() + 3 * self.pairs.len());
        let mut seen = vec![false; self.pairs.len()];
        for s in shapes {
            match self.by_id.get(&s.id) {
                None => result.push(s),
                Some(&p) if !seen[p] => {
                    self.pairs[p].sample(&mut result, t);
                    seen[p] = true;
                }
                Some(_) => {}
            }
        }
        for (p, pair) in self.pairs.iter().enumerate() {
            // On mixed edits the old bubble can be gone before the new one starts.
            if !seen[p] {
                pair.sample(&mut result, t);
            }
        }
        result
    }

    /// Both IDs identify this stationary box while incident connections crossfade.
    fn edge_shapes(&self, shapes: &[TargetShape]) -> Vec<TargetShape> {
        let mut shapes = shapes.to_vec();
        for p in &self.pairs {
            shapes.push(p.from.clone());
            shapes.push(p.to.clone());
        }
        shapes
    }

    /// Keep each exported route attached to the painted slot.
    fn bind_edges(
        &self,
        edges: Vec<TargetConnection>,
        elapsed_ms: f64,
        duration_ms: i64,
    ) -> Vec<TargetConnection> {
        let before = grid_phase(elapsed_ms, 0.0, GRID_HANDOFF_MS.min(duration_ms) as f64) < 0.5;
        let rebind = |id: &str| -> String {
            match self.by_id.get(id) {
                Some(&p) if before => self.pairs[p].from.id.clone(),
                Some(&p) => self.pairs[p].to.id.clone(),
                None => id.to_owned(),
            }
        };
        let mut result = Vec::with_capacity(edges.len());
        for mut e in edges {
            if e.opacity.0 == 0.0
                && (self.by_id.contains_key(&e.src) || self.by_id.contains_key(&e.dst))
            {
                continue;
            }
            e.src = rebind(&e.src);
            e.dst = rebind(&e.dst);
            result.push(e);
        }
        result
    }
}

impl GridHandoff {
    fn sample(&self, shapes: &mut Vec<TargetShape>, t: f64) {
        if t <= 0.0 {
            shapes.push(self.from.clone());
            return;
        }
        if t >= 1.0 {
            shapes.push(self.to.clone());
            return;
        }
        let mut shell = if t < 0.5 {
            self.from.clone()
        } else {
            self.to.clone()
        };
        if self.from.label == self.to.label {
            shapes.push(shell);
            return;
        }
        shell.label = String::new();
        let (shell_label_height, shell_height) = (shell.label_height, shell.height);
        shapes.push(shell);
        if self.prefix > 0 {
            shapes.push(handoff_text(
                &self.from,
                &self.text_ids[0],
                0,
                self.prefix,
                0.0,
                1.0,
            ));
        }
        // The suffixes pass one another vertically. Keep the travel within the
        // authored slot, including the glyphs' ascenders and descenders.
        let travel = 0f64
            .max((shell_label_height as f64).min((shell_height - shell_label_height) as f64 / 2.0));
        let position = ease_in_out(t);
        let out = 1.0 - ease_in_out(grid_phase(t, 0.18, 0.70));
        let r#in = ease_in_out(grid_phase(t, 0.30, 0.82));
        if out > 0.0 {
            shapes.push(handoff_text(
                &self.from,
                &self.text_ids[1],
                self.prefix,
                self.from.label.len(),
                -travel * position,
                out,
            ));
        }
        if r#in > 0.0 {
            shapes.push(handoff_text(
                &self.to,
                &self.text_ids[2],
                self.prefix,
                self.to.label.len(),
                travel * (1.0 - position),
                r#in,
            ));
        }
    }
}

fn handoff_text(
    s: &TargetShape,
    id: &str,
    start: usize,
    end: usize,
    dy: f64,
    opacity: f64,
) -> TargetShape {
    // Use the original measured bounds for a whole label. For a fixed-width
    // font each glyph occupies an equal fraction of those bounds.
    let advance = s.label_width as f64 / s.label.len() as f64;
    let width = (advance * (end - start) as f64).round() as i64;
    // Target boxes use integer coordinates, but centered text can sit on a
    // half pixel. Pad the box by one when needed to preserve that baseline.
    let center_x2 =
        2 * s.pos.x + s.width - s.label_width + ((start + end) as f64 * advance).round() as i64;
    let box_width = width + ((center_x2 - width) & 1);
    let box_height = s.label_height + (s.height - s.label_height) % 2;
    let x = (center_x2 - box_width) / 2;
    let y = s.pos.y + (s.height - box_height) / 2 + dy.round() as i64;
    TargetShape {
        id: id.to_owned(),
        shape_type: "text".into(),
        pos: HashIntPoint { x, y },
        width: box_width,
        height: box_height,
        label: s.label[start..end].to_owned(),
        font_size: s.font_size,
        font_family: s.font_family.clone(),
        language: s.language.clone(),
        color: s.color.clone(),
        italic: s.italic,
        bold: s.bold,
        underline: s.underline,
        underline_progress: s.underline_progress,
        markdown_strike: s.markdown_strike.clone(),
        label_width: width,
        label_height: s.label_height,
        label_fill: s.label_fill.clone(),
        label_position: s.label_position.clone(),
        opacity: GoFloat(s.opacity.0 * opacity),
        level: s.level,
        z_index: s.z_index,
        ..Default::default()
    }
}

// ---- grid_motion_edges.go ----

/// Keep routes in the same coordinate system as the moving cells.
#[derive(Default)]
pub(super) struct GridMotionEdges {
    pairs: HashMap<String, EdgePair>,
    /// Pair IDs in the old board's order.
    removed: Vec<String>,
}

#[derive(Clone)]
struct EdgeLayout {
    /// 0 for the outgoing board, 1 for the incoming board: Go compares the
    /// connection pointers, which are equal only for the same board.
    side: u8,
    edge: TargetConnection,
    route: Vec<geo::Point>,
    src: Option<TargetShape>,
    dst: Option<TargetShape>,
    straight: bool,
    /// Relative heights of named row ports. Ordinary shape ports use -1.
    src_row: f64,
    dst_row: f64,
}

struct EdgePair {
    before: Option<EdgeLayout>,
    after: Option<EdgeLayout>,
    dst_anchor: String,
}

pub(super) fn route_points(e: &TargetConnection) -> Option<Vec<geo::Point>> {
    e.route
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|p| p.as_ref().map(|p| geo::Point::new(p.x.0, p.y.0)))
        .collect()
}

pub(super) fn set_route(e: &mut TargetConnection, points: &[geo::Point]) {
    e.route = Some(GoSlice::from(
        points
            .iter()
            .map(|p| {
                Some(HashPoint {
                    x: GoFloat(p.x),
                    y: GoFloat(p.y),
                })
            })
            .collect::<Vec<_>>(),
    ));
}

impl GridMotionEdges {
    fn new(
        from: &TargetDiagram,
        to: &TargetDiagram,
        graphs: [&TransitionGraph; 2],
        moving: &HashSet<String>,
    ) -> GridMotionEdges {
        let mut m = GridMotionEdges::default();
        for (side, board) in [from, to].into_iter().enumerate() {
            let row_edges = &graphs[side].row_edges;
            let connections = board.connection_slice();
            if connections.is_empty() {
                continue;
            }
            // Lifelines have a synthetic destination with no rendered shape. Anchor
            // both route ports to their own actor, including during a subtree pop.
            let shapes: HashMap<&str, &TargetShape> = board
                .shape_slice()
                .iter()
                .map(|s| (s.id.as_str(), s))
                .collect();
            for e in connections {
                if !moving.contains(&e.src) && !moving.contains(&e.dst) {
                    continue;
                }
                let pair = m.pairs.entry(e.id.clone()).or_insert_with(|| EdgePair {
                    before: None,
                    after: None,
                    dst_anchor: if super::is_lifeline(e, &shapes) {
                        e.src.clone()
                    } else {
                        e.dst.clone()
                    },
                });
                // A custom layout can return an incomplete route. Let normal
                // render-target validation report it on the authored endpoint.
                let Some(route) = route_points(e) else {
                    continue;
                };
                if route.len() < 2 || e.is_curve && (route.len() - 1) % 3 != 0 {
                    continue;
                }
                let mut layout = EdgeLayout {
                    side: side as u8,
                    edge: e.clone(),
                    route,
                    src: shapes.get(e.src.as_str()).map(|s| (*s).clone()),
                    dst: shapes.get(pair.dst_anchor.as_str()).map(|s| (*s).clone()),
                    straight: false,
                    src_row: -1.0,
                    dst_row: -1.0,
                };
                if let Some(&(src_column, dst_column)) = row_edges.get(&e.id) {
                    if let Some(src) = &layout.src
                        && src_column
                        && src.height > 0
                    {
                        layout.src_row =
                            (layout.route[0].y - rendered_xy(src).1) / src.height as f64;
                    }
                    if let Some(dst) = &layout.dst
                        && dst_column
                        && dst.height > 0
                    {
                        layout.dst_row = (layout.route[layout.route.len() - 1].y
                            - rendered_xy(dst).1)
                            / dst.height as f64;
                    }
                }
                layout.straight = layout.has_straight_ports(&e.src, &pair.dst_anchor);
                if side == 0 {
                    pair.before = Some(layout);
                } else {
                    pair.after = Some(layout);
                }
            }
        }
        for e in from.connection_slice() {
            if let Some(pair) = m.pairs.get(&e.id)
                && pair.before.is_some()
                && pair.after.is_none()
            {
                m.removed.push(e.id.clone());
            }
        }
        m
    }

    pub(super) fn sample(
        &self,
        base: &[TargetConnection],
        shapes: &[TargetShape],
        travel: f64,
        enter: f64,
        exit: f64,
        visibility: Option<&HashMap<String, f64>>,
    ) -> Vec<TargetConnection> {
        if self.pairs.is_empty() {
            return base.to_vec();
        }
        let alpha = |e: &TargetConnection, dst_anchor: &str, fallback: f64| -> f64 {
            let a = visibility.and_then(|v| v.get(&e.src)).copied();
            let b = visibility.and_then(|v| v.get(dst_anchor)).copied();
            match (a, b) {
                (Some(a), Some(b)) => a.min(b),
                (Some(a), None) => a,
                (None, Some(b)) => b,
                (None, None) => fallback,
            }
        };
        let current: HashMap<&str, &TargetShape> =
            shapes.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut result = Vec::with_capacity(base.len() + self.removed.len());
        for e in base {
            let Some(pair) = self.pairs.get(&e.id) else {
                result.push(e.clone());
                continue;
            };
            if pair.after.is_none() {
                // Added below in the old board's order.
                continue;
            }
            let mut e = e.clone();
            if pair.before.is_none() {
                e.opacity = GoFloat(e.opacity.0 * alpha(&e, &pair.dst_anchor, enter));
            }
            if pair.sample(&mut e, &current, travel) {
                result.push(e);
            }
        }
        if exit > 0.0 || visibility.is_some_and(|v| !v.is_empty()) {
            for id in &self.removed {
                let pair = &self.pairs[id];
                let mut e = pair.before.as_ref().unwrap().edge.clone();
                e.opacity = GoFloat(e.opacity.0 * alpha(&e, &pair.dst_anchor, exit));
                if pair.sample(&mut e, &current, travel) {
                    result.push(e);
                }
            }
        }
        result
    }
}

impl GridMotionEdges {
    /// planBoardOutline's gridEdgePair for a matched wire whose straight
    /// route moves with a gathered leaf. False unless both ends are direct.
    pub(super) fn insert_outline_pair(
        &mut self,
        old: &TargetConnection,
        e: &TargetConnection,
        before: &HashMap<&str, &TargetShape>,
        after: &HashMap<&str, &TargetShape>,
    ) -> bool {
        let layout = |side: u8, edge: &TargetConnection, shapes: &HashMap<&str, &TargetShape>| {
            let mut layout = EdgeLayout {
                side,
                edge: edge.clone(),
                route: route_points(edge).unwrap_or_default(),
                src: shapes.get(edge.src.as_str()).map(|s| (*s).clone()),
                dst: shapes.get(edge.dst.as_str()).map(|s| (*s).clone()),
                straight: false,
                src_row: -1.0,
                dst_row: -1.0,
            };
            layout.straight = layout.has_straight_ports(&edge.src, &edge.dst);
            layout
        };
        let (before, after) = (layout(0, old, before), layout(1, e, after));
        if !before.straight || !after.straight {
            return false;
        }
        self.pairs.insert(
            e.id.clone(),
            EdgePair {
                before: Some(before),
                after: Some(after),
                dst_anchor: e.dst.clone(),
            },
        );
        true
    }

    /// The incoming layouts of the outline's moving wires: source, destination
    /// and connection.
    pub(super) fn outline_wires(
        &self,
    ) -> impl Iterator<Item = (&TargetShape, &TargetShape, &TargetConnection)> {
        self.pairs.values().filter_map(|pair| {
            let after = pair.after.as_ref()?;
            Some((after.src.as_ref()?, after.dst.as_ref()?, &after.edge))
        })
    }
}

/// gridEdgeRevealed: a link between details shares their growing viewport.
/// For an external link, expose the route only as its attachment comes into view.
fn grid_edge_revealed(
    e: &mut TargetConnection,
    src: Option<&TargetMotionBox>,
    dst: Option<&TargetMotionBox>,
) -> bool {
    if src.is_none() && dst.is_none() {
        return true;
    }
    if let (Some(a), Some(b)) = (src, dst)
        && a == b
    {
        e.motion_clip = Some(Box::new(a.clone()));
        return true;
    }
    let route = route_points(e).unwrap_or_default();
    let port_alpha = |c: Option<&TargetMotionBox>, p: geo::Point| -> f64 {
        let Some(c) = c else {
            return 1.0;
        };
        let (x, y) = (p.x - c.x as f64, p.y - c.y as f64);
        let nearest = x.min(y).min(c.width as f64 - x).min(c.height as f64 - y);
        grid_ease(1f64.min(0f64.max(nearest / 5.0)))
    };
    let alpha = port_alpha(src, route[0]).min(port_alpha(dst, route[route.len() - 1]));
    e.opacity = GoFloat(e.opacity.0 * alpha);
    e.opacity.0 > 0.0
}

pub(super) fn grid_edge_center(s: &TargetShape) -> geo::Point {
    let (x, y) = rendered_xy(s);
    geo::Point::new(
        go_fmadd(s.width as f64, 0.5, x),
        go_fmadd(s.height as f64, 0.5, y),
    )
}

fn grid_edge_border(s: &TargetShape, dx: f64, dy: f64) -> geo::Point {
    let c = grid_edge_center(s);
    if s.width <= 0 || s.height <= 0 {
        return c;
    }
    let ratio = 0.5 / (dx.abs() / s.width as f64).max(dy.abs() / s.height as f64);
    let border = geo::Point::new(go_fmadd(dx, ratio, c.x), go_fmadd(dy, ratio, c.y));
    let b = geo::Box::new(
        geo::Point::new(s.pos.x as f64, s.pos.y as f64),
        s.width as f64,
        s.height as f64,
    );
    let outline = shape::new_shape(shape::dsl_shape_to_shape_type(&s.shape_type), b);
    // Start beyond the rectangular border even when the cell boxes overlap.
    let far = geo::Point::new(
        go_fmadd(dx * 2.0, ratio, c.x),
        go_fmadd(dy * 2.0, ratio, c.y),
    );
    if let Some(offset) = &s.motion_offset {
        let (x, y) = (offset.x.0, offset.y.0);
        let local_border = geo::Point::new(border.x - x, border.y - y);
        let local_far = geo::Point::new(far.x - x, far.y - y);
        let port = shape::trace_to_shape_border(outline.as_ref(), local_border, local_far);
        geo::Point::new(port.x + x, port.y + y)
    } else {
        shape::trace_to_shape_border(outline.as_ref(), border, far)
    }
}

/// Row ports stay on the facing table sides as cells pass each other.
fn straight_grid_ports(
    src: &TargetShape,
    dst: &TargetShape,
    src_row: f64,
    dst_row: f64,
) -> Option<(geo::Point, geo::Point)> {
    let (mut a, mut b) = (grid_edge_center(src), grid_edge_center(dst));
    let facing = b.x - a.x;
    if src_row >= 0.0 {
        let (x, y) = rendered_xy(src);
        a = geo::Point::new(x, go_fmadd(src_row, src.height as f64, y));
        if facing > 0.0 {
            a.x += src.width as f64;
        }
    }
    if dst_row >= 0.0 {
        let (x, y) = rendered_xy(dst);
        b = geo::Point::new(x, go_fmadd(dst_row, dst.height as f64, y));
        if facing < 0.0 {
            b.x += dst.width as f64;
        }
    }
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    if dx == 0.0 && dy == 0.0 || (src_row >= 0.0 || dst_row >= 0.0) && dx * facing <= 0.0 {
        return None;
    }
    let start = if src_row < 0.0 {
        grid_edge_border(src, dx, dy)
    } else {
        a
    };
    let end = if dst_row < 0.0 {
        grid_edge_border(dst, -dx, -dy)
    } else {
        b
    };
    // grid_motion_edges.go:262: arm64 rounds the x product and fuses the y one.
    if go_fmadd(end.y - start.y, dy, (end.x - start.x) * dx) <= 0.0 {
        return None; // The outlines meet or overlap along this segment.
    }
    Some((start, end))
}

/// While the horizontal projections overlap, a row port can still reach a
/// table in a different row through the clear strip between their boxes.
fn grid_row_crossing_route(
    src: &TargetShape,
    dst: &TargetShape,
    src_row: f64,
    dst_row: f64,
) -> Option<Vec<geo::Point>> {
    let (ax, ay) = rendered_xy(src);
    let (bx, by) = rendered_xy(dst);
    if src_row < 0.0 && dst_row < 0.0
        || ax + (src.width as f64) < bx
        || bx + (dst.width as f64) < ax
    {
        return None;
    }
    let gap_top = (ay + src.height as f64).min(by + dst.height as f64);
    let gap_bottom = ay.max(by);
    if gap_top >= gap_bottom {
        return None;
    }
    let mid_y = (gap_top + gap_bottom) / 2.0;
    let lead = 12f64.min((gap_bottom - gap_top) / 2.0);
    let leg = |s: &TargetShape, row: f64, side: f64| -> Vec<geo::Point> {
        let c = grid_edge_center(s);
        if row < 0.0 {
            let port = grid_edge_border(s, 0.0, mid_y - c.y);
            return vec![port, geo::Point::new(port.x, mid_y)];
        }
        let port = geo::Point::new(
            go_fmadd(side * s.width as f64, 0.5, c.x),
            go_fmadd(row, s.height as f64, rendered_xy(s).1),
        );
        let x = go_fmadd(side, lead, port.x);
        vec![port, geo::Point::new(x, port.y), geo::Point::new(x, mid_y)]
    };
    let side = if grid_edge_center(src).x > grid_edge_center(dst).x {
        -1.0
    } else {
        1.0
    };
    let mut first = leg(src, src_row, side);
    let mut last = leg(dst, dst_row, -side);
    last.reverse();
    if first[first.len() - 1].equals(&last[0]) {
        last.remove(0);
    }
    first.extend(last);
    Some(first)
}

impl EdgeLayout {
    /// hasStraightPorts: infer direct routing only when we can reproduce both
    /// authored endpoints.
    fn has_straight_ports(&self, src_id: &str, dst_id: &str) -> bool {
        let (Some(src), Some(dst)) = (&self.src, &self.dst) else {
            return false;
        };
        if src_id == dst_id || self.edge.is_curve || self.route.len() != 2 {
            return false;
        }
        let Some((a, b)) = straight_grid_ports(src, dst, self.src_row, self.dst_row) else {
            return false;
        };
        let (start, end) = (self.route[0], self.route[1]);
        (a.x - start.x).hypot(a.y - start.y) <= 1.5 && (b.x - end.x).hypot(b.y - end.y) <= 1.5
    }

    /// switchesRowFace.
    fn switches_row_face(&self, next: &EdgeLayout) -> bool {
        if self.src_row >= 0.0 && next.src_row >= 0.0 {
            let a = self.route[0].x - grid_edge_center(self.src.as_ref().unwrap()).x;
            let b = next.route[0].x - grid_edge_center(next.src.as_ref().unwrap()).x;
            if a * b < 0.0 {
                return true;
            }
        }
        if self.dst_row >= 0.0 && next.dst_row >= 0.0 {
            let a =
                self.route[self.route.len() - 1].x - grid_edge_center(self.dst.as_ref().unwrap()).x;
            let b =
                next.route[next.route.len() - 1].x - grid_edge_center(next.dst.as_ref().unwrap()).x;
            return a * b < 0.0;
        }
        false
    }

    /// rowGapTransform: keep bends in the gap between the two moving faces.
    #[allow(clippy::type_complexity)]
    fn row_gap_transform(
        &self,
        src: &TargetShape,
        dst: &TargetShape,
    ) -> (Option<Box<dyn Fn(f64) -> f64>>, bool) {
        let (mut left, mut right) = (self.src.as_ref().unwrap(), self.dst.as_ref().unwrap());
        let (mut src, mut dst) = (src, dst);
        if rendered_xy(left).0 > rendered_xy(right).0 {
            (left, right, src, dst) = (right, left, dst, src);
        }
        let (lo, hi) = (
            rendered_xy(left).0 + left.width as f64,
            rendered_xy(right).0,
        );
        let (ax, ay) = rendered_xy(src);
        let (bx, by) = rendered_xy(dst);
        let (new_lo, new_hi) = (ax + src.width as f64, bx);
        if lo >= hi || left.width <= 0 || right.width <= 0 {
            return (None, true);
        }
        if new_lo >= new_hi {
            // A row-to-row detour through this gap is buried while the cells cross.
            return (
                None,
                ay + src.height as f64 <= by || by + dst.height as f64 <= ay,
            );
        }
        let (src_width, dst_width) = (src.width as f64, dst.width as f64);
        let (left_width, right_width) = (left.width as f64, right.width as f64);
        (
            Some(Box::new(move |x: f64| {
                if x < lo {
                    new_lo + (x - lo) * src_width / left_width
                } else if x > hi {
                    new_hi + (x - hi) * dst_width / right_width
                } else {
                    new_lo + (x - lo) * (new_hi - new_lo) / (hi - lo)
                }
            })),
            true,
        )
    }

    /// portShifts.
    fn port_shifts(&self, src: &TargetShape, dst: &TargetShape) -> (geo::Point, geo::Point) {
        let shift = |p: geo::Point, old: &TargetShape, current: &TargetShape| {
            let (ax, ay) = rendered_xy(old);
            let (bx, by) = rendered_xy(current);
            let mut dx = bx - ax;
            let mut dy = by - ay;
            if old.width > 0 {
                dx += (p.x - ax) * (current.width - old.width) as f64 / old.width as f64;
            }
            if old.height > 0 {
                dy += (p.y - ay) * (current.height - old.height) as f64 / old.height as f64;
            }
            geo::Point::new(dx, dy)
        };
        (
            shift(self.route[0], self.src.as_ref().unwrap(), src),
            shift(
                self.route[self.route.len() - 1],
                self.dst.as_ref().unwrap(),
                dst,
            ),
        )
    }

    /// pointAt: different route topologies share a parameter space only for
    /// the transition. Evaluate cubics as curves.
    fn point_at(&self, i: usize, f: f64, compatible: bool) -> geo::Point {
        let r = &self.route;
        if compatible {
            return r[i];
        }
        let last = r.len() - 1;
        if f == 1.0 {
            return r[last];
        }
        if !self.edge.is_curve {
            let u = f * last as f64;
            let j = (u as usize).min(last - 1);
            return r[j].interpolate(&r[j + 1], go_fnmsub(f, last as f64, j as f64));
        }
        let u = f * (last / 3) as f64;
        let j = (u as usize).min(last / 3 - 1);
        let v = go_fnmsub(f, (last / 3) as f64, j as f64);
        let w = 1.0 - v;
        let k = j * 3;
        // grid_motion_edges.go:456: arm64 rounds the first term and fuses each
        // later product into the running sum.
        let bezier = |p0: f64, p1: f64, p2: f64, p3: f64| {
            let sum = go_fmadd(3.0 * w * w * v, p1, w * w * w * p0);
            let sum = go_fmadd(3.0 * w * v * v, p2, sum);
            go_fmadd(v * v * v, p3, sum)
        };
        geo::Point::new(
            bezier(r[k].x, r[k + 1].x, r[k + 2].x, r[k + 3].x),
            bezier(r[k].y, r[k + 1].y, r[k + 2].y, r[k + 3].y),
        )
    }
}

impl EdgePair {
    fn sample(
        &self,
        e: &mut TargetConnection,
        shapes: &HashMap<&str, &TargetShape>,
        t: f64,
    ) -> bool {
        let (Some(src), Some(dst)) = (
            shapes.get(e.src.as_str()),
            shapes.get(self.dst_anchor.as_str()),
        ) else {
            return false;
        };
        e.opacity.0 > 0.0
            && self.route(e, src, dst, t)
            && grid_edge_revealed(e, src.motion_clip.as_deref(), dst.motion_clip.as_deref())
    }

    fn route(
        &self,
        e: &mut TargetConnection,
        src: &TargetShape,
        dst: &TargetShape,
        t: f64,
    ) -> bool {
        let mut old = self.before.as_ref();
        let mut next = self.after.as_ref();
        if old.is_none() || t == 1.0 {
            old = next;
        }
        if next.is_none() || t == 0.0 {
            next = old;
        }
        let (Some(mut old), Some(mut next)) = (old, next) else {
            return false;
        };
        if old.src.is_none() || old.dst.is_none() || next.src.is_none() || next.dst.is_none() {
            return false;
        }
        // Custom layout engines can return an incomplete route. Let the normal
        // render-target validation report the endpoint instead of indexing it here.
        for layout in [old, next] {
            let n = layout.route.len();
            if n < 2 || (layout.edge.is_curve && (n - 1) % 3 != 0) {
                return true;
            }
        }
        if old.side == next.side
            && same_slot(src, old.src.as_ref().unwrap())
            && same_slot(dst, old.dst.as_ref().unwrap())
        {
            e.is_curve = old.edge.is_curve;
            e.route = old.edge.route.clone();
            return true;
        }
        let same_ports = (old.src_row >= 0.0) == (next.src_row >= 0.0)
            && (old.dst_row >= 0.0) == (next.dst_row >= 0.0);
        let straight = old.straight && next.straight && same_ports;
        let switches = old.side != next.side && old.switches_row_face(next);
        if straight || switches && same_ports {
            let src_row = go_fmadd(next.src_row - old.src_row, t, old.src_row);
            let dst_row = go_fmadd(next.dst_row - old.dst_row, t, old.dst_row);
            if straight && let Some((start, end)) = straight_grid_ports(src, dst, src_row, dst_row)
            {
                set_route(e, &[start, end]);
                e.is_curve = false;
                return true;
            }
            if let Some(crossing) = grid_row_crossing_route(src, dst, src_row, dst_row) {
                set_route(e, &crossing);
                e.is_curve = false;
                return true;
            }
            if straight {
                return false;
            }
        }
        let mut map_row_x = None;
        if switches {
            let before = grid_edge_center(old.dst.as_ref().unwrap()).x
                - grid_edge_center(old.src.as_ref().unwrap()).x;
            let after = grid_edge_center(next.dst.as_ref().unwrap()).x
                - grid_edge_center(next.src.as_ref().unwrap()).x;
            let mut use_before = t < 0.5;
            if before * after < 0.0 {
                use_before = before * (grid_edge_center(dst).x - grid_edge_center(src).x) > 0.0;
            }
            if use_before {
                next = old;
            } else {
                old = next;
            }
            let (map, visible) = old.row_gap_transform(src, dst);
            if !visible {
                return false;
            }
            map_row_x = map;
        }
        // Route points are authored in absolute coordinates. Move each port to
        // its relative location on the current cell, distributing the correction
        // along the route so intermediate bends and their labels travel with it.
        let (old_route, new_route) = (&old.route, &next.route);
        let compatible =
            old_route.len() == new_route.len() && old.edge.is_curve == next.edge.is_curve;
        e.is_curve = compatible && old.edge.is_curve;
        let (old_src, old_dst) = old.port_shifts(src, dst);
        let (new_src, new_dst) = next.port_shifts(src, dst);
        let n = old_route.len().max(new_route.len());
        let mut points: Vec<geo::Point> = Vec::with_capacity(n);
        for i in 0..n {
            let f = i as f64 / (n - 1) as f64;
            let (mut a, mut b) = (
                old.point_at(i, f, compatible),
                next.point_at(i, f, compatible),
            );
            a.x += go_fmadd(old_dst.x - old_src.x, f, old_src.x);
            a.y += go_fmadd(old_dst.y - old_src.y, f, old_src.y);
            b.x += go_fmadd(new_dst.x - new_src.x, f, new_src.x);
            b.y += go_fmadd(new_dst.y - new_src.y, f, new_src.y);
            let mut p = a.interpolate(&b, t);
            if let Some(map) = &map_row_x {
                p.x = map(old_route[i].x);
            }
            if points.last().is_some_and(|last| p.equals(last)) {
                // An edge clipped to a shared point has no visible segment.
                // Cubics with a collapsed control leg use the remaining polyline.
                e.is_curve = false;
                continue;
            }
            points.push(p);
        }
        set_route(e, &points);
        points.len() >= 2
    }
}
