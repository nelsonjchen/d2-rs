// SPDX-License-Identifier: MPL-2.0
//! Annotation transitions from d2lib/annotation_transitions.go.

use super::{BoardPath, GoFloat, GoSlice, MAX_BOARD_SAMPLE_ELEMENTS, TargetDiagram, TweenSampling};
use crate::target::TargetAnnotation;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Annotations {
    shapes: HashMap<String, TargetAnnotation>,
    edges: HashMap<String, TargetAnnotation>,
    caption: Option<TargetAnnotation>,
}

fn detach(board: &mut TargetDiagram) -> Annotations {
    let shapes = board
        .shapes
        .as_deref_mut()
        .unwrap_or_default()
        .iter_mut()
        .filter_map(|shape| shape.annotation.take().map(|mark| (shape.id.clone(), mark)))
        .collect();
    let edges = board
        .connections
        .as_deref_mut()
        .unwrap_or_default()
        .iter_mut()
        .filter_map(|edge| edge.annotation.take().map(|mark| (edge.id.clone(), mark)))
        .collect();
    Annotations {
        shapes,
        edges,
        caption: board.root.annotation.take(),
    }
}

/// Geometry planning sees the same boards with their marks temporarily lifted.
pub(super) fn lift(root: &mut TargetDiagram) -> HashMap<BoardPath, Annotations> {
    fn walk(
        board: &mut TargetDiagram,
        path: &mut BoardPath,
        lifted: &mut HashMap<BoardPath, Annotations>,
    ) {
        let annotations = detach(board);
        if !annotations.shapes.is_empty()
            || !annotations.edges.is_empty()
            || annotations.caption.is_some()
        {
            lifted.insert(path.clone(), annotations);
        }
        for frame in board
            .tween_frames
            .as_deref_mut()
            .unwrap_or_default()
            .iter_mut()
            .flatten()
        {
            for shape in frame.shapes.as_deref_mut().unwrap_or_default() {
                shape.annotation = None;
            }
            for edge in frame.connections.as_deref_mut().unwrap_or_default() {
                edge.annotation = None;
            }
            frame.root.annotation = None;
        }
        for group in 0..3 {
            for (i, child) in board.group_slice_mut(group).iter_mut().enumerate() {
                if let Some(child) = child {
                    path.push((group, i));
                    walk(child, path, lifted);
                    path.pop();
                }
            }
        }
    }
    let mut lifted = HashMap::new();
    if root.has_annotation_boards() {
        walk(root, &mut Vec::new(), &mut lifted);
    }
    lifted
}

fn same(a: Option<&TargetAnnotation>, b: Option<&TargetAnnotation>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            a.label == b.label
                && a.shape == b.shape
                && a.position == b.position
                && a.stroke == b.stroke
                && a.font_color == b.font_color
                && a.members[..] == b.members[..]
        }
        _ => false,
    }
}

#[derive(Default)]
struct Marks<'a> {
    arriving: HashMap<&'a str, usize>,
    leaving: HashMap<&'a str, &'a TargetAnnotation>,
}

struct Transition<'a> {
    shapes: Marks<'a>,
    edges: Marks<'a>,
    count: usize,
    caption_changed: bool,
    leaving_caption: Option<&'a TargetAnnotation>,
}

impl<'a> Transition<'a> {
    fn plan(before: &'a Annotations, now: &'a Annotations, board: &TargetDiagram) -> Self {
        let mut transition = Self {
            shapes: Marks::default(),
            edges: Marks::default(),
            count: 0,
            caption_changed: !same(before.caption.as_ref(), now.caption.as_ref()),
            leaving_caption: before.caption.as_ref(),
        };
        let mut plan_arrivals = |marks: &mut Marks<'a>,
                                 old: &HashMap<String, TargetAnnotation>,
                                 new: &'a HashMap<String, TargetAnnotation>,
                                 id: &str| {
            if let Some((key, mark)) = new.get_key_value(id)
                && !same(old.get(id), Some(mark))
            {
                marks.arriving.entry(key).or_insert_with(|| {
                    let order = transition.count;
                    transition.count += 1;
                    order
                });
            }
        };
        if let Some(caption) = &now.caption {
            for id in &caption.cues {
                plan_arrivals(&mut transition.shapes, &before.shapes, &now.shapes, id);
            }
        }
        for shape in board.shape_slice() {
            plan_arrivals(
                &mut transition.shapes,
                &before.shapes,
                &now.shapes,
                &shape.id,
            );
        }
        for edge in board.connection_slice() {
            plan_arrivals(&mut transition.edges, &before.edges, &now.edges, &edge.id);
        }
        for (marks, old, now) in [
            (&mut transition.shapes, &before.shapes, &now.shapes),
            (&mut transition.edges, &before.edges, &now.edges),
        ] {
            marks.leaving.extend(old.iter().filter_map(|(id, old)| {
                (!same(Some(old), now.get(id))).then_some((id.as_str(), old))
            }));
        }
        transition
    }

    fn shows_on(&self, board: &TargetDiagram) -> bool {
        self.count > 0
            || self.caption_changed
            || board
                .shape_slice()
                .iter()
                .any(|s| self.shapes.leaving.contains_key(s.id.as_str()))
            || board
                .connection_slice()
                .iter()
                .any(|c| self.edges.leaving.contains_key(c.id.as_str()))
    }

    fn drawn(&self, index: usize, progress: f64) -> f64 {
        let start = if self.shapes.leaving.is_empty() && self.edges.leaving.is_empty() {
            0.0
        } else {
            0.2
        };
        let slot = (1.0 - start) / (1.0 + 0.5 * (self.count as f64 - 1.0));
        #[cfg(target_arch = "aarch64")]
        let begin = (0.5 * slot).mul_add(index as f64, start);
        #[cfg(not(target_arch = "aarch64"))]
        let begin = start + 0.5 * slot * index as f64;
        super::structural::board_stroke(unit_ramp(progress, begin, begin + slot))
    }

    fn attach(
        &self,
        marks: &Marks<'a>,
        id: &str,
        now: Option<&TargetAnnotation>,
        progress: f64,
        erased: f64,
    ) -> (Option<TargetAnnotation>, Option<TargetAnnotation>) {
        let arriving = now.map(|mark| {
            marks.arriving.get(id).map_or_else(
                || mark.clone(),
                |&order| sampled(mark, 0.0, self.drawn(order, progress)),
            )
        });
        let leaving = (erased < 1.0)
            .then(|| marks.leaving.get(id))
            .flatten()
            .map(|mark| sampled(mark, erased, 1.0));
        (arriving, leaving)
    }
}

fn unit_ramp(progress: f64, start: f64, end: f64) -> f64 {
    ((progress - start) / (end - start)).clamp(0.0, 1.0)
}

fn sampled(mark: &TargetAnnotation, from: f64, to: f64) -> TargetAnnotation {
    let round = |v: f64| GoFloat((v * 1e4 + 0.5 + 1e-7).floor() / 1e4);
    let mut mark = mark.clone();
    mark.drawn = Some([round(from), round(to)]);
    mark
}

impl Annotations {
    fn restore(&self, board: &mut TargetDiagram) {
        for shape in board.shapes.as_deref_mut().unwrap_or_default() {
            shape.annotation = self.shapes.get(&shape.id).cloned();
        }
        for edge in board.connections.as_deref_mut().unwrap_or_default() {
            edge.annotation = self.edges.get(&edge.id).cloned();
        }
        board.root.annotation.clone_from(&self.caption);
    }

    fn attach(&self, frame: &mut TargetDiagram, plan: &Transition<'_>, progress: f64) {
        let erased = super::structural::board_stroke(unit_ramp(progress, 0.0, 0.3));
        for shape in frame.shapes.as_deref_mut().unwrap_or_default() {
            (shape.annotation, shape.leaving_annotation) = plan.attach(
                &plan.shapes,
                &shape.id,
                self.shapes.get(&shape.id),
                progress,
                erased,
            );
        }
        for edge in frame.connections.as_deref_mut().unwrap_or_default() {
            (edge.annotation, edge.leaving_annotation) = plan.attach(
                &plan.edges,
                &edge.id,
                self.edges.get(&edge.id),
                progress,
                erased,
            );
        }
        frame.root.annotation = self.caption.as_ref().map(|caption| {
            if plan.caption_changed {
                sampled(caption, 0.0, unit_ramp(progress, 0.15, 0.5))
            } else {
                caption.clone()
            }
        });
        if plan.caption_changed {
            let out = unit_ramp(progress, 0.0, 0.25);
            frame.root.leaving_annotation = plan
                .leaving_caption
                .filter(|_| out < 1.0)
                .map(|old| sampled(old, out, 1.0));
        }
    }
}

pub(super) fn sample(
    root: &mut TargetDiagram,
    lifted: &HashMap<BoardPath, Annotations>,
    duration: i64,
    board_limit: i64,
) {
    if lifted.is_empty() {
        return;
    }
    fn collect(
        board: &TargetDiagram,
        path: &mut BoardPath,
        boards: &mut Vec<BoardPath>,
        frames_left: &mut i64,
    ) {
        *frames_left -= 1 + board.tween_frame_slice().len() as i64;
        if !board.is_folder_only {
            boards.push(path.clone());
        }
        for group in 0..3 {
            for (i, child) in board.group_slice(group).iter().enumerate() {
                if let Some(child) = child {
                    path.push((group, i));
                    collect(child, path, boards, frames_left);
                    path.pop();
                }
            }
        }
    }
    let mut boards = Vec::new();
    let mut frames_left = board_limit;
    collect(root, &mut Vec::new(), &mut boards, &mut frames_left);
    let clean = |path: &BoardPath| path.last().is_none_or(|&(group, _)| group == 0);
    let camera_entries = crate::target::d2svg::animate::annotation_camera_entries(
        root,
        boards.iter().map(|path| (root.board_at(path), clean(path))),
    );
    let empty = Annotations::default();
    let mut previous = None;
    let mut elements_left = MAX_BOARD_SAMPLE_ELEMENTS;
    for (path, camera_entry) in boards.iter().zip(camera_entries) {
        let board = root.board_at_mut(path);
        let now = lifted.get(path).unwrap_or(&empty);
        let plan = previous
            .filter(|_| duration > 0 && !camera_entry)
            .map(|before| Transition::plan(if clean(path) { &empty } else { before }, now, board));
        if board.tween_frame_slice().is_empty()
            && plan.as_ref().is_some_and(|plan| plan.shows_on(board))
        {
            let cost = ((board.shape_slice().len() + board.connection_slice().len()) as i64).max(1);
            let count = (TweenSampling::Display.frame_count(duration as u64) as i64)
                .min(frames_left)
                .min(elements_left / cost);
            if count > 0 {
                let frames = (0..count)
                    .map(|_| Some(board.detached_sample()))
                    .collect::<Vec<_>>();
                board.tween_frames = Some(GoSlice::from(frames));
                board.tween_duration_ms = duration;
                frames_left -= count;
                elements_left -= count * cost;
            }
        }
        let ends = board.tween_frame_ends_ms.as_deref().unwrap_or_default();
        let span = ends.last().copied().unwrap_or(board.tween_duration_ms);
        let mut start = 0;
        if let Some(frames) = &mut board.tween_frames {
            let count = frames.len() as i64;
            for (i, frame) in frames.iter_mut().enumerate() {
                if let Some(frame) = frame {
                    if let Some(plan) = &plan {
                        now.attach(frame, plan, start as f64 / span as f64);
                    } else {
                        now.restore(frame);
                    }
                }
                start = ends
                    .get(i)
                    .copied()
                    .unwrap_or_else(|| (i as i64 + 1) * span / count);
            }
        }
        now.restore(board);
        previous = Some(now);
    }
}
