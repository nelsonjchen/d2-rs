// SPDX-License-Identifier: MPL-2.0
//! Port of d2lib/step_opacity.go.

use std::collections::HashMap;

use super::super::{GoFloat, TargetDiagram, ease_in_out};
use super::{BoardPath, TransitionGraph};

#[derive(Clone, Copy)]
struct OpacityRange {
    start: f64,
    end: f64,
}

impl OpacityRange {
    fn changes_visibility(&self) -> bool {
        self.start == 0.0 || self.end == 0.0
    }

    fn sample(&self, progress: f64) -> GoFloat {
        let t = if self.changes_visibility() {
            ease_in_out(progress)
        } else {
            progress
        };
        // Go rounds t*end and fuses the first product on arm64.
        GoFloat(d2_rs_core::go_fmadd(1.0 - t, self.start, t * self.end))
    }
}

pub(super) struct StepOpacity {
    pub(super) from: BoardPath,
    shapes: HashMap<String, OpacityRange>,
    edges: HashMap<String, OpacityRange>,
}

/// planBoardOpacity. Plan fades to and from zero from the exported endpoints
/// so implicit, inherited and authored opacity use the same timing.
pub(super) fn plan(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    prev_path: &BoardPath,
    _old_graph: &TransitionGraph,
    _new_graph: &TransitionGraph,
) -> Option<StepOpacity> {
    let first = next
        .tween_frame_slice()
        .first()
        .and_then(Option::as_ref)
        .unwrap_or(next);
    let read_shapes = |board: &TargetDiagram| -> Vec<(String, f64)> {
        board
            .shape_slice()
            .iter()
            .map(|s| (s.id.clone(), s.opacity.0))
            .collect()
    };
    let shapes = opacity_ranges(
        &read_shapes(prev),
        &read_shapes(next),
        &read_shapes(first),
        None,
    );
    let has_opacity =
        |board: &TargetDiagram| board.connection_slice().iter().any(|e| e.opacity.0 != 1.0);
    let mut edges = HashMap::new();
    if has_opacity(prev) || has_opacity(next) {
        let (old_ids, new_ids) = (opacity_edge_ids(prev), opacity_edge_ids(next));
        let mut renamed = HashMap::with_capacity(old_ids.len());
        for (origin, old_id) in &old_ids {
            if let Some(id) = new_ids.get(origin)
                && !old_id.is_empty()
                && !id.is_empty()
            {
                renamed.insert(old_id.clone(), id.clone());
            }
        }
        let read_edges = |board: &TargetDiagram| -> Vec<(String, f64)> {
            board
                .connection_slice()
                .iter()
                .map(|e| (e.id.clone(), e.opacity.0))
                .collect()
        };
        edges = opacity_ranges(
            &read_edges(prev),
            &read_edges(next),
            &read_edges(first),
            Some(&renamed),
        );
    }
    if shapes.is_empty() && edges.is_empty() {
        return None;
    }
    Some(StepOpacity {
        from: prev_path.clone(),
        shapes,
        edges,
    })
}

/// opacityEdgeIDs. Go keys each edge by its first declaration and its
/// endpoints, so an edge whose rendered index changes after a parallel edge
/// is deleted keeps its tween. The render target carries no declaration
/// identity; edges are keyed by their ID and endpoints, which agrees with Go
/// whenever no parallel edge before them is added or removed.
fn opacity_edge_ids(board: &TargetDiagram) -> HashMap<(String, String, String), String> {
    let mut ids = HashMap::new();
    // Lifelines are layout-generated edges without a declaration.
    let shapes: HashMap<&str, _> = board
        .shape_slice()
        .iter()
        .map(|s| (s.id.as_str(), s))
        .collect();
    for e in board.connection_slice() {
        if super::is_lifeline(e, &shapes) {
            continue;
        }
        let key = (e.id.clone(), e.src.clone(), e.dst.clone());
        match ids.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut duplicate) => {
                duplicate.insert(String::new());
            }
            std::collections::hash_map::Entry::Vacant(first) => {
                first.insert(e.id.clone());
            }
        }
    }
    ids
}

/// stepOpacityRanges.
fn opacity_ranges(
    before: &[(String, f64)],
    after: &[(String, f64)],
    first: &[(String, f64)],
    renamed: Option<&HashMap<String, String>>,
) -> HashMap<String, OpacityRange> {
    let read_before = |(id, opacity): &(String, f64)| -> (String, f64) {
        match renamed {
            Some(renamed) => (renamed.get(id).cloned().unwrap_or_default(), *opacity),
            None => (id.clone(), *opacity),
        }
    };
    let mut starts: Option<HashMap<String, f64>> = None;
    let mut changes: HashMap<String, OpacityRange> = HashMap::new();
    for (i, (id, end)) in after.iter().enumerate() {
        let mut start = 0.0;
        let mut matched = false;
        if let Some(old) = before.get(i) {
            let (old_id, value) = read_before(old);
            start = value;
            matched = old_id == *id;
        }
        if !matched {
            // Most boards keep declaration order. Only index a board when
            // it actually inserts, removes or reorders its objects.
            let starts = starts.get_or_insert_with(|| {
                let mut starts = HashMap::with_capacity(before.len());
                for old in before {
                    let (old_id, value) = read_before(old);
                    starts.insert(old_id, value);
                }
                starts
            });
            match starts.get(id) {
                Some(&value) => {
                    start = value;
                    matched = true;
                }
                None => {
                    start = 0.0;
                    matched = false;
                }
            }
        }
        if matched && start != *end {
            changes.insert(id.clone(), OpacityRange { start, end: *end });
        }
    }
    if !changes.is_empty() {
        for (id, value) in first {
            if changes
                .get(id)
                .is_some_and(|change| *value == change.start && !change.changes_visibility())
            {
                // Keep authored samples for changes between visible values.
                changes.remove(id);
            }
        }
    }
    changes
}

impl StepOpacity {
    pub(super) fn sample(&self, base: &TargetDiagram, t: f64) -> TargetDiagram {
        let mut frame = base.detached_sample();
        if !self.shapes.is_empty()
            && let Some(shapes) = frame.shapes.as_deref_mut()
        {
            for s in shapes {
                if let Some(range) = self.shapes.get(&s.id) {
                    s.opacity = range.sample(t);
                }
            }
        }
        if !self.edges.is_empty()
            && let Some(edges) = frame.connections.as_deref_mut()
        {
            for e in edges {
                if let Some(range) = self.edges.get(&e.id) {
                    e.opacity = range.sample(t);
                }
            }
        }
        frame
    }
}
