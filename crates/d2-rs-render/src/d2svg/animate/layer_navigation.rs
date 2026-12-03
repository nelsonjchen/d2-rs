// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/{layer_zoom,layer_timeline}.go.

use std::collections::{HashMap, HashSet};

use super::{
    PlaybackFrame,
    layer_camera::{FrameLeg, Zoom},
};
use crate::target::{TargetDiagram, TargetShape};

type BoardId = usize;
type BoardPair = (BoardId, BoardId);
const WRAPPERS: [&str; 3] = ["layers", "scenarios", "steps"];

struct Board<'a> {
    diagram: &'a TargetDiagram,
    end: BoardId,
    layer: BoardId,
    depth: usize,
    parent: BoardId,
}

pub(super) struct Navigation<'a> {
    path: &'a [String],
    boards: Vec<Board<'a>>,
    ids: HashMap<*const TargetDiagram, BoardId>,
    children: HashMap<(BoardId, &'a str, &'a str), BoardId>,
    destinations: HashMap<&'a str, Option<BoardId>>,
    focus: HashMap<BoardPair, &'a TargetShape>,
    layer_focus: HashMap<BoardPair, &'a TargetShape>,
    exact: Vec<Option<usize>>,
    owners: Vec<Option<BoardId>>,
}

impl<'a> Navigation<'a> {
    pub fn new(root: &'a TargetDiagram, path: &'a [String], frames: &[PlaybackFrame<'a>]) -> Self {
        let mut nav = Self {
            path,
            boards: Vec::new(),
            ids: HashMap::new(),
            children: HashMap::new(),
            destinations: HashMap::new(),
            focus: HashMap::new(),
            layer_focus: HashMap::new(),
            exact: Vec::new(),
            owners: vec![None; frames.len()],
        };
        nav.visit(root, 0, None);
        nav.exact.resize(nav.boards.len(), None);
        let mut owner = None;
        for (i, frame) in frames.iter().enumerate().rev() {
            if !frame.tween_sample {
                let id = nav.ids[&std::ptr::from_ref(frame.diagram)];
                nav.exact[id] = Some(i);
                owner = Some(id);
            }
            nav.owners[i] = owner;
        }
        for i in 0..nav.boards.len() {
            for shape in nav.boards[i].diagram.shapes.iter().flatten() {
                if shape.width > 0
                    && shape.height > 0
                    && let Some(to) = nav.destination(&shape.link)
                {
                    nav.focus.insert((i, to), shape);
                    nav.layer_focus.insert((i, nav.boards[to].layer), shape);
                }
            }
        }
        nav
    }

    fn visit(&mut self, diagram: &'a TargetDiagram, parent: BoardId, layer: Option<BoardId>) {
        let id = self.boards.len();
        let depth = self
            .boards
            .get(parent)
            .map_or(0, |board| board.depth + usize::from(layer.is_none()));
        self.boards.push(Board {
            diagram,
            end: id + 1,
            layer: layer.unwrap_or(id),
            depth,
            parent,
        });
        self.ids.insert(std::ptr::from_ref(diagram), id);
        for wrapper in WRAPPERS {
            let child_layer = (wrapper != "layers").then_some(self.boards[id].layer);
            for child in diagram.wrapper_boards(wrapper).iter().flatten() {
                self.children
                    .insert((id, wrapper, &child.name), self.boards.len());
                self.visit(child, id, child_layer);
            }
        }
        self.boards[id].end = self.boards.len();
    }

    pub fn destination(&mut self, href: &'a str) -> Option<BoardId> {
        if href != "root" && !href.starts_with("root.") {
            return None;
        }
        if let Some(&board) = self.destinations.get(href) {
            return board;
        }
        let destination = self.resolve(href);
        self.destinations.insert(href, destination);
        destination
    }

    fn resolve(&self, href: &str) -> Option<BoardId> {
        let parts = d2_rs_language::parse_key(href.as_bytes())
            .ok()?
            .string_ida()?;
        let path = parts.get(1..)?.strip_prefix(self.path)?;
        if path.len() % 2 != 0 {
            return None;
        }
        let mut board = 0;
        for pair in path.chunks_exact(2) {
            board = *self
                .children
                .get(&(board, pair[0].as_str(), pair[1].as_str()))?;
        }
        Some(board)
    }

    pub fn frame(&self, board: BoardId) -> Option<usize> {
        self.exact[board]
    }

    pub(super) fn has_layer_portal(&self) -> bool {
        self.focus
            .keys()
            .any(|&(from, to)| self.zoom(from, to).is_some())
    }

    pub(super) fn has_inward_zoom(&self, frame: usize) -> bool {
        self.owners[frame].is_some_and(|to| {
            (0..self.boards.len()).any(|from| self.zoom(from, to).is_some_and(|zoom| zoom.inward))
        })
    }

    fn zoom(&self, from: BoardId, to: BoardId) -> Option<Zoom> {
        let mut a = &self.boards[from];
        let mut b = &self.boards[to];
        let inward = a.depth < b.depth;
        let (outer, inner) = if inward {
            (from, to)
        } else {
            std::mem::swap(&mut a, &mut b);
            (to, from)
        };
        let outer_range = a.layer..self.boards[a.layer].end;
        if a.depth == b.depth
            || a.diagram.is_folder_only
            || b.diagram.is_folder_only
            || !outer_range.contains(&b.layer)
        {
            return None;
        }
        let focus = self
            .focus
            .get(&(outer, inner))
            .or_else(|| self.focus.get(&(outer, b.layer)))
            .or_else(|| self.layer_focus.get(&(outer, b.layer)))?;
        Some(Zoom::new(focus, inward))
    }

    pub fn frame_layer(&self, index: usize) -> Option<BoardId> {
        self.owners[index].map(|board| self.boards[board].layer)
    }

    pub fn route_to(&self, from: usize, to: usize) -> Vec<FrameLeg> {
        self.indexed_route(from, to).unwrap_or_default()
    }

    fn indexed_route(&self, from: usize, to: usize) -> Option<Vec<FrameLeg>> {
        let (source, destination) = (self.owners[from]?, self.owners[to]?);
        if let Some(zoom) = self.zoom(source, destination) {
            return Some(vec![FrameLeg { from, to, zoom }]);
        }
        let (mut left, mut right) = (source, destination);
        if self.boards[left].layer == self.boards[right].layer {
            return None;
        }
        let mut rising = Vec::new();
        let mut falling = Vec::new();
        loop {
            let a = &self.boards[left];
            let b = &self.boards[right];
            if a.layer == b.layer {
                break;
            }
            if a.depth >= b.depth {
                rising.push(left);
                left = self.boards[a.layer].parent;
            } else {
                falling.push(right);
                right = self.boards[b.layer].parent;
            }
        }
        let pivot = if falling.is_empty() {
            right
        } else if !rising.is_empty() && left != right {
            self.boards[left].layer
        } else {
            left
        };
        let path = rising
            .into_iter()
            .chain([pivot])
            .chain(falling.into_iter().rev());
        let mut previous = source;
        let mut previous_frame = from;
        let mut legs = Vec::new();
        let mut path = path.skip(1).peekable();
        while let Some(next) = path.next() {
            let zoom = self.zoom(previous, next)?;
            let next_frame = if path.peek().is_some() {
                self.frame(next)?
            } else {
                to
            };
            legs.push(FrameLeg {
                from: previous_frame,
                to: next_frame,
                zoom,
            });
            (previous, previous_frame) = (next, next_frame);
        }
        Some(legs)
    }

    pub fn playback_routes(&self, frames: &[PlaybackFrame<'_>]) -> HashMap<usize, Vec<FrameLeg>> {
        if self.focus.is_empty() || frames.len() < 2 {
            return HashMap::new();
        }
        frames
            .iter()
            .enumerate()
            .filter_map(|(i, from)| {
                let j = (i + 1) % frames.len();
                let to = frames[j];
                if from.tween_sample
                    || to.tween_sample
                    || to
                        .diagram
                        .tween_frames
                        .as_ref()
                        .is_some_and(|frames| !frames.is_empty())
                {
                    return None;
                }
                let route = self.route_to(i, j);
                (!route.is_empty()).then_some((i, route))
            })
            .collect()
    }

    pub fn slots(
        &self,
        frames: &[PlaybackFrame<'_>],
        opened: impl Iterator<Item = BoardId>,
    ) -> Vec<LayerSlot> {
        let opened: HashSet<_> = opened.collect();
        if opened.is_empty() {
            return Vec::new();
        }
        let mut sequences = Vec::with_capacity(self.boards.len());
        for (i, board) in self.boards.iter().enumerate() {
            sequences.push(if i == 0 || opened.contains(&i) {
                i
            } else {
                sequences[board.parent]
            });
        }
        let mut totals = vec![LayerSlot::default(); self.boards.len()];
        let mut slots = Vec::with_capacity(frames.len());
        for (frame, owner) in frames.iter().zip(&self.owners) {
            let sequence = sequences[owner.unwrap_or_default()];
            let total = &mut totals[sequence];
            if total.count == 0 {
                total.id = slots.len();
            }
            slots.push((sequence, total.total_ms));
            total.count += 1;
            total.total_ms += frame.duration_ms;
        }
        slots
            .into_iter()
            .map(|(sequence, start_ms)| LayerSlot {
                start_ms,
                ..totals[sequence]
            })
            .collect()
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct LayerSlot {
    pub id: usize,
    pub count: usize,
    pub start_ms: i64,
    pub total_ms: i64,
}
