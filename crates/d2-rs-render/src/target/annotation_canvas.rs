// SPDX-License-Identifier: MPL-2.0
//! Caption anchoring and canvas bounds from d2lib/annotation_transitions.go.
use super::d2svg::animate::has_layer_portal;
use super::{HashIntPoint, TargetDiagram, TargetMotionBox};

type Bounds = ((i64, i64), (i64, i64));

#[derive(Default)]
struct Group {
    annotated: bool,
    captioned: bool,
    ink: Option<Bounds>,
    bounds: Option<Bounds>,
}

fn include(bounds: &mut Option<Bounds>, other: Bounds) {
    let Some(((left, top), (right, bottom))) = bounds else {
        *bounds = Some(other);
        return;
    };
    let ((x1, y1), (x2, y2)) = other;
    *left = (*left).min(x1);
    *top = (*top).min(y1);
    *right = (*right).max(x2);
    *bottom = (*bottom).max(y2);
}

impl TargetDiagram {
    /// Compile-time annotation bounds, scoped to each independent layer when
    /// a shape links between layer viewports.
    #[doc(hidden)]
    pub fn align_annotation_canvas(&mut self) -> Result<(), String> {
        let separate_layers = has_layer_portal(self);
        let mut groups = Vec::<Group>::new();
        self.visit_annotation_boards(separate_layers, 0, &mut 0, &mut |index, board| {
            if index >= groups.len() {
                groups.resize_with(index + 1, Group::default);
            }
            let group = &mut groups[index];
            group.captioned |= board.root.annotation.is_some();
            group.annotated |= board.is_annotated();
            if !board.shapes_slice().is_empty() {
                include(&mut group.ink, board.ink_bounds()?);
            }
            Ok(())
        })?;
        self.visit_annotation_boards(separate_layers, 0, &mut 0, &mut |index, board| {
            let group = &mut groups[index];
            if let Some(((left, _), (right, bottom))) = group.ink.filter(|_| group.captioned) {
                for annotation in [
                    &mut board.root.annotation,
                    &mut board.root.leaving_annotation,
                ]
                .into_iter()
                .flatten()
                {
                    annotation.anchor = Some(HashIntPoint {
                        x: (left + right) / 2,
                        y: bottom + 28, // d2target.CaptionGap
                    });
                }
            }
            if group.annotated && !board.shapes_slice().is_empty() {
                include(&mut group.bounds, board.go_bounding_box()?);
            }
            Ok(())
        })?;
        self.visit_annotation_boards(separate_layers, 0, &mut 0, &mut |index, board| {
            if let Some(((x, y), (right, bottom))) = groups[index].bounds
                && right > x
                && bottom > y
            {
                board.canvas = Some(TargetMotionBox {
                    x,
                    y,
                    width: right - x,
                    height: bottom - y,
                });
            }
            Ok(())
        })
    }

    #[doc(hidden)]
    pub fn annotation_canvas_metadata(&self) -> Option<serde_json::Value> {
        self.canvas.as_ref().map(|canvas| serde_json::json!(canvas))
    }

    #[doc(hidden)]
    pub fn annotation_root_metadata(&self) -> Option<serde_json::Value> {
        self.root
            .annotation
            .as_ref()
            .map(|annotation| serde_json::json!(annotation))
    }

    fn is_annotated(&self) -> bool {
        self.root.annotation.is_some()
            || self.root.leaving_annotation.is_some()
            || self
                .shapes_slice()
                .iter()
                .any(|shape| shape.annotation.is_some() || shape.leaving_annotation.is_some())
            || self
                .connections_slice()
                .iter()
                .any(|edge| edge.annotation.is_some() || edge.leaving_annotation.is_some())
    }

    /// d2scenebuild builds marks from the same geometry resolved by SVG.
    pub fn playback_annotations(&self) -> Option<super::playback::PlaybackAnnotations> {
        (self.is_annotated() || self.canvas.is_some())
            .then(|| super::d2svg::annotation::playback_artwork(self))
    }

    #[doc(hidden)]
    pub fn has_annotation_boards(&self) -> bool {
        self.is_annotated() || self.children().any(Self::has_annotation_boards)
    }

    fn visit_annotation_boards(
        &mut self,
        separate_layers: bool,
        group: usize,
        last_group: &mut usize,
        visit: &mut impl FnMut(usize, &mut Self) -> Result<(), String>,
    ) -> Result<(), String> {
        if !self.is_folder_only {
            visit(group, self)?;
            for sample in self
                .tween_frames
                .as_deref_mut()
                .into_iter()
                .flatten()
                .flatten()
            {
                visit(group, sample)?;
            }
        }
        for (is_layer, children) in [
            (true, &mut self.layers),
            (false, &mut self.scenarios),
            (false, &mut self.steps),
        ] {
            for child in children.as_deref_mut().into_iter().flatten().flatten() {
                let child_group = if separate_layers && is_layer {
                    *last_group += 1;
                    *last_group
                } else {
                    group
                };
                child.visit_annotation_boards(separate_layers, child_group, last_group, visit)?;
            }
        }
        Ok(())
    }
}
