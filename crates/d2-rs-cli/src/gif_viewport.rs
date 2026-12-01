// SPDX-License-Identifier: MPL-2.0
//! Shared cameras for TALA GIF boards, from d2cli/gif_viewport.go.

use std::collections::BTreeMap;

use super::{GifSourceBoard, compiled_board_components};

pub(super) type Bounds = [i64; 4];

pub(super) struct Viewports {
    groups: Vec<Option<usize>>,
    frames: Vec<Bounds>,
    canvases: Vec<Option<Bounds>>,
}

fn components(target: &str) -> Vec<String> {
    if target.is_empty() {
        Vec::new()
    } else {
        compiled_board_components(target)
    }
}

pub(super) fn has_absolute_pin(
    graph: &d2_rs_core::Graph,
    result: &d2_rs_tala::LayoutResult,
) -> bool {
    let coordinates =
        |raw: Option<&[u8]>| -> Option<i64> { std::str::from_utf8(raw?).ok()?.parse().ok() };
    graph.nodes().any(|(id, node)| {
        if node.parent.is_some() {
            return false;
        }
        let Some((geometry, rect)) = node
            .d2_authored_geometry
            .as_ref()
            .zip(result.boxes.get(&id))
        else {
            return false;
        };
        coordinates(geometry.left.as_deref()).is_some_and(|x| x as f64 == rect.origin.x)
            && coordinates(geometry.top.as_deref()).is_some_and(|y| y as f64 == rect.origin.y)
    })
}

impl Viewports {
    pub(super) fn new(board_count: usize) -> Self {
        Self {
            groups: vec![None; board_count],
            frames: vec![[0; 4]; board_count],
            canvases: vec![None; board_count],
        }
    }

    /// markPinnedGIFBoards and gifViewports' link: a scenario shares its
    /// parent's camera, and a step its predecessor's, when TALA continued
    /// the layout (`LayoutContinuity`) or both boards honor a top-level pin.
    /// A folder-only base has no camera to share. A positive animate-duration
    /// is the sampled path in `gif_playback`: that walk uses
    /// ScenarioPredecessors and does not call this parent link.
    pub(super) fn group_related_boards(
        &mut self,
        targets: &[&str],
        all_children: &[String],
        boards: &[GifSourceBoard],
    ) {
        let indices: BTreeMap<_, _> = targets
            .iter()
            .enumerate()
            .map(|(index, target)| (components(target), index))
            .collect();
        let pinned: Vec<bool> = boards
            .iter()
            .map(|board| has_absolute_pin(&board.source.layout.0, &board.source.layout.1))
            .collect();
        let continued = |index: usize| boards[index].source.layout.0.target_layout_continuity;
        let folder_only = |index: usize| boards[index].source.layout.0.nodes().next().is_none();
        let mut previous_steps = BTreeMap::new();
        for child in all_children {
            let path = components(child);
            let owner = &path[..path.len() - 2];
            let index = indices.get(&path).copied();
            let previous = match path[path.len() - 2].as_str() {
                "scenarios" => indices.get(owner).copied(),
                // Nested groups maintain their own predecessor.
                "steps" => previous_steps
                    .insert(owner.to_vec(), index)
                    .unwrap_or_else(|| indices.get(owner).copied()),
                _ => None,
            };
            if let Some((index, base)) = index.zip(previous)
                && !folder_only(base)
                && (continued(index) || pinned[base] && pinned[index])
            {
                let group = *self.groups[base].get_or_insert(base);
                self.groups[index] = Some(group);
            }
        }
    }

    pub(super) fn group(&self, index: usize) -> Option<usize> {
        self.groups[index]
    }

    pub(super) fn record(
        &mut self,
        index: usize,
        [x, y]: [i64; 2],
        [width, height]: [u32; 2],
    ) -> Result<[u32; 2], String> {
        let frame = [x, y, x + i64::from(width), y + i64::from(height)];
        self.frames[index] = frame;
        let Some(group) = self.group(index) else {
            return Ok([width, height]);
        };
        let canvas = &mut self.canvases[group];
        let bounds = canvas.map_or(frame, |current| union(current, frame));
        *canvas = Some(bounds);
        let [width, height] = dimensions(bounds);
        Ok([
            width
                .try_into()
                .map_err(|_| "GIF viewport width is too large")?,
            height
                .try_into()
                .map_err(|_| "GIF viewport height is too large")?,
        ])
    }

    pub(super) fn offsets(&self, width: u32, height: u32) -> Option<Vec<[u32; 2]>> {
        if self.canvases.iter().all(Option::is_none) {
            return None;
        }
        Some(
            self.frames
                .iter()
                .enumerate()
                .map(|(index, frame)| {
                    let canvas = self
                        .group(index)
                        .and_then(|group| self.canvases[group])
                        .unwrap_or(*frame);
                    let [w, h] = dimensions(canvas);
                    [
                        ((i64::from(width) - w) / 2 + frame[0] - canvas[0]) as u32,
                        ((i64::from(height) - h) / 2 + frame[1] - canvas[1]) as u32,
                    ]
                })
                .collect(),
        )
    }
}

fn dimensions([left, top, right, bottom]: Bounds) -> [i64; 2] {
    [right - left, bottom - top]
}

pub(super) fn union(a: Bounds, b: Bounds) -> Bounds {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}
