// SPDX-License-Identifier: MPL-2.0
//! Native annotation paint from d2scenebuild/annotation.go.

use d2_rs_render::target::playback::{PlaybackAnnotationText, PlaybackAnnotations};
use d2_rs_scene::{LineCap, LineJoin, Node, Path, PathCommand, Primitive};

use crate::Builder;
use crate::golib::geo::Point;
use crate::markdown::layout;
use crate::util::{Error, Result, append_children, invalid_field, node};

impl Builder<'_> {
    pub(crate) fn build_annotations(
        &mut self,
        annotations: &PlaybackAnnotations,
    ) -> Result<Vec<Node>> {
        let mut nodes = Vec::new();
        for mark in &annotations.marks {
            let object = format!("annotation of {:?}", mark.id);
            let id = format!("{}:annotation", mark.id);
            let cap = if mark.flat {
                LineCap::BUTT
            } else {
                LineCap::ROUND
            };
            let mut group = node(id.clone(), None);
            if let Some(stroke) = self.stroke(
                &mark.paint,
                mark.width,
                0.0,
                cap,
                LineJoin::ROUND,
                &format!("{object} stroke"),
            )? {
                let mut ink = node(format!("{id}:ink"), None);
                ink.opacity = mark.opacity;
                let mut strokes = Vec::with_capacity(mark.strokes.len());
                for (i, points) in mark.strokes.iter().enumerate() {
                    let mut commands = Vec::with_capacity(points.len());
                    for (j, &[x, y]) in points.iter().enumerate() {
                        if !x.is_finite() || !y.is_finite() {
                            return Err(invalid_field(
                                &object,
                                "stroke",
                                None,
                                "must resolve to finite coordinates",
                            ));
                        }
                        commands.push(if j == 0 {
                            PathCommand::move_to(x, y)
                        } else {
                            PathCommand::line_to(x, y)
                        });
                    }
                    strokes.push(node(
                        format!("{id}:ink:{i}"),
                        Some(Primitive::Path(Path {
                            commands,
                            stroke: Some(stroke.clone()),
                            ..Default::default()
                        })),
                    ));
                }
                append_children(&mut ink, strokes);
                append_children(&mut group, vec![ink]);
            }
            if let Some(note) = &mark.note {
                let note = self.build_annotation_text(
                    &format!("{object} note"),
                    &format!("{id}:note"),
                    note,
                )?;
                append_children(&mut group, vec![note]);
            }
            nodes.push(group);
        }
        for caption in &annotations.captions {
            nodes.push(self.build_annotation_text("board caption", "root:caption", caption)?);
        }
        Ok(nodes)
    }

    fn build_annotation_text(
        &mut self,
        object: &str,
        id: &str,
        text: &PlaybackAnnotationText,
    ) -> Result<Node> {
        let (primary, mono) = self.markdown_font_families_for("");
        let measured = layout(
            self.markdown_ruler(),
            &text.label,
            &primary,
            &mono,
            text.font_size,
        )
        .map_err(|error| Error(format!("scene: {object} Markdown layout: {error}")))?;
        let [left, top, width, height] = text.bounds;
        let x = left + (width - measured.width as f64) / 2.0;
        let y = top + (height - measured.height as f64) / 2.0;
        if !x.is_finite() || !y.is_finite() || measured.width <= 0 || measured.height <= 0 {
            return Err(invalid_field(
                object,
                "bounds",
                None,
                "must resolve to finite positive dimensions",
            ));
        }
        let mut node = self.build_markdown_label(
            object,
            id,
            &text.label,
            "",
            text.font_size,
            measured.width,
            measured.height,
            &text.paint,
            "",
            false,
            false,
            None,
            None,
            Point::new(x, y),
        )?;
        node.opacity = text.opacity;
        Ok(node)
    }
}
