// SPDX-License-Identifier: MPL-2.0
//! Playback of validated d2target diagrams, shared by SVG and GIF.

use super::{TargetDiagram, TargetShape};
use serde::ser::SerializeStruct;

/// The open contour traced from the top center of an arriving rectangle.
/// Both tips advance by equal distances along the top, sides and bottom.
pub fn drawn_outline(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    progress: f64,
) -> impl Iterator<Item = (f64, f64)> {
    let travel = progress * (width + height);
    let half_width = width / 2.0;
    // Go arm64 fuses the half-width addition and subtraction.
    #[cfg(target_arch = "aarch64")]
    let (center, remaining) = (width.mul_add(0.5, x), width.mul_add(-0.5, travel));
    #[cfg(not(target_arch = "aarch64"))]
    let (center, remaining) = (x + half_width, travel - half_width);
    let span = travel.min(half_width);
    let drop = remaining.max(0.0).min(height);
    let closing = (remaining - height).max(0.0);
    let left = center - span;
    let right = center + span;
    let points = [
        (left + closing, y + height),
        (left, y + drop),
        (left, y),
        (center, y),
        (right, y),
        (right, y + drop),
        (right - closing, y + height),
    ];
    let start = if closing > 0.0 {
        0
    } else if drop > 0.0 {
        1
    } else {
        2
    };
    let len = if progress > 0.0 { 7 - 2 * start } else { 0 };
    points.into_iter().skip(start).take(len)
}

/// A board or tween sample on its authored step's clock.
#[derive(Clone, Copy)]
pub struct PlaybackFrame<'a> {
    pub diagram: &'a TargetDiagram,
    pub duration_ms: i64,
    pub elapsed_ms: i64,
    pub tween_sample: bool,
    /// Exact submillisecond start of a uniformly spaced display sample.
    pub uniform_start_ms: Option<f64>,
}

/// Resolved annotation artwork and its reserved bounds for a native scene pose.
pub struct PlaybackAnnotations {
    pub bounds: Option<[i64; 4]>,
    pub marks: Vec<PlaybackMark>,
    pub captions: Vec<PlaybackAnnotationText>,
}

pub struct PlaybackMark {
    pub id: String,
    pub strokes: Vec<Vec<[f64; 2]>>,
    pub paint: String,
    pub width: f64,
    pub opacity: f64,
    pub flat: bool,
    pub note: Option<PlaybackAnnotationText>,
}

pub struct PlaybackAnnotationText {
    pub label: String,
    pub bounds: [f64; 4],
    pub paint: String,
    pub opacity: f64,
    pub font_size: i64,
}

impl TargetDiagram {
    /// Fractional part of a uniform tween's sample time on the native clock.
    pub fn tween_start_fraction_ns(&self, index: usize) -> u64 {
        if self
            .tween_frame_ends_ms
            .as_ref()
            .is_some_and(|ends| !ends.is_empty())
        {
            return 0;
        }
        let count = self.tween_frames.as_deref().unwrap_or_default().len() as u64;
        if count == 0 || index as u64 >= count {
            return 0;
        }
        let remainder = self.tween_duration_ms as u64 * index as u64 % count;
        remainder * 1_000_000 / count
    }

    pub fn layers(&self) -> impl Iterator<Item = &Self> {
        self.layers.iter().flatten().flatten()
    }

    pub fn scenarios(&self) -> impl Iterator<Item = &Self> {
        self.scenarios.iter().flatten().flatten()
    }

    pub fn steps(&self) -> impl Iterator<Item = &Self> {
        self.steps.iter().flatten().flatten()
    }

    pub fn has_tween_samples(&self) -> bool {
        self.tween_samples().next().is_some()
    }

    pub fn has_grid_motion(&self) -> bool {
        self.grid_motion
    }

    pub fn has_icon_animation(&self) -> bool {
        self.connections_slice()
            .iter()
            .any(|edge| edge.icon_animation.is_some())
    }

    /// `style.animated` on a shape, connection, root, or legend entry.
    /// Step tweens and grid motion are separate and use the sampled timeline.
    pub fn has_paint_animation(&self) -> bool {
        fn shape_animated(shape: &super::TargetShape) -> bool {
            shape.animated
        }
        fn connection_animated(connection: &super::TargetConnection) -> bool {
            connection.animated
        }
        self.root.animated
            || self.shapes.iter().flatten().any(shape_animated)
            || self.connections.iter().flatten().any(connection_animated)
            || self.legend.as_ref().is_some_and(|legend| {
                legend.shapes.iter().flatten().any(shape_animated)
                    || legend.connections.iter().flatten().any(connection_animated)
            })
    }

    pub fn has_layout_continuity(&self) -> bool {
        self.layout_continuity
    }

    /// d2animate.AppendBoardFrames. Validate the tree and interval first.
    pub fn playback_frames(&self, interval_ms: i64) -> impl Iterator<Item = PlaybackFrame<'_>> {
        self.indexed_playback_frames(interval_ms)
            .map(|(_, frame)| frame)
    }

    /// Playback frames with their index in the authored tween's sample array.
    /// Millisecond slots of zero length still advance the index.
    pub fn indexed_playback_frames(
        &self,
        interval_ms: i64,
    ) -> impl Iterator<Item = (usize, PlaybackFrame<'_>)> {
        // The interval is a floor. A board with a caption or notes is held
        // for as long as they take to read.
        let interval_ms = interval_ms.max(self.reading_ms());
        let count = self
            .tween_frames
            .as_deref()
            .map_or(0, |frames| frames.len());
        let duration = self.tween_duration_ms;
        let slot = interval_ms.max(duration);
        let ends = self.tween_frame_ends_ms.as_deref().unwrap_or_default();
        let mut start = 0;
        self.tween_samples()
            .map(|sample| (sample, true))
            .chain(std::iter::once((self, false)))
            .enumerate()
            .filter_map(move |(i, (diagram, tween_sample))| {
                let mut end = slot;
                if tween_sample {
                    end = ends
                        .get(i)
                        .copied()
                        .unwrap_or_else(|| (i as i64 + 1) * duration / count as i64);
                    if i + 1 == count && end == slot {
                        // Give the exact authored endpoint half the final sample.
                        end = start + (end - start) / 2;
                    }
                }
                let elapsed_ms = std::mem::replace(&mut start, end);
                let frame = PlaybackFrame {
                    diagram,
                    duration_ms: end - elapsed_ms,
                    elapsed_ms,
                    tween_sample,
                    uniform_start_ms: (tween_sample && ends.is_empty()).then(|| {
                        let count = count as i64;
                        (duration * i as i64 % count) as f64 / count as f64
                    }),
                };
                (!tween_sample || end > elapsed_ms).then_some((i, frame))
            })
    }

    /// d2target.Diagram.ReadingMS. Subtitles are paced at about 17 characters
    /// a second; the settle constant gives the eye time to find each caption.
    pub fn reading_ms(&self) -> i64 {
        let mut chars = 0;
        if let Some(annotation) = &self.root.annotation {
            chars += readable_length(&annotation.label);
        }
        for shape in self.shapes_slice() {
            if let Some(annotation) = &shape.annotation {
                chars += readable_length(&annotation.label);
            }
        }
        for connection in self.connections_slice() {
            if let Some(annotation) = &connection.annotation {
                chars += readable_length(&annotation.label);
            }
        }
        reading_ms_from_chars(chars)
    }

    /// d2cli.sameGIFPlacements, including every sample of a style tween.
    pub fn same_gif_placements(&self, next: &Self) -> bool {
        let base = self.shapes_slice();
        let matches = |board: &Self| {
            let shapes = board.shapes_slice();
            base.len() == shapes.len()
                && base.iter().zip(shapes).all(|(a, b)| {
                    a.id == b.id && a.pos == b.pos && a.width == b.width && a.height == b.height
                })
        };
        matches(next) && next.tween_samples().all(matches)
    }

    /// d2cli.sameGIFAppearance. GIF ignores the synthetic root's label.
    pub fn same_gif_appearance(&self, next: &Self) -> bool {
        self.root.eq_ignoring_label(&next.root)
            && self.shapes == next.shapes
            && self.connections == next.connections
            && self.legend == next.legend
            && self.font_family == next.font_family
            && self.mono_font_family == next.mono_font_family
    }

    /// The authored world-space bounds used by GIF camera groups.
    pub fn gif_world_bounds(&self) -> Result<[i64; 4], String> {
        let ((left, top), (right, bottom)) = self.go_bounding_box()?;
        Ok([left, top, right, bottom])
    }

    /// Serialize the current scene for the native raster target bridge.
    /// Children and tween frames are serialized only when they are rendered.
    pub fn write_gif_scene_json(
        &self,
        writer: impl std::io::Write,
    ) -> Result<(), serde_json::Error> {
        use serde::Serializer as _;
        let mut serializer = serde_json::Serializer::new(writer);
        let mut scene = serializer.serialize_struct("Diagram", 9)?;
        scene.serialize_field("name", &self.name)?;
        scene.serialize_field("config", &self.config)?;
        scene.serialize_field("fontFamily", &self.font_family)?;
        scene.serialize_field("monoFontFamily", &self.mono_font_family)?;
        scene.serialize_field("root", &self.root)?;
        scene.serialize_field("shapes", &self.shapes)?;
        scene.serialize_field("connections", &self.connections)?;
        scene.serialize_field("legend", &self.legend)?;
        scene.serialize_field(
            "explicitDefaultStrokeWidths",
            &self.explicit_default_stroke_widths,
        )?;
        scene.end()
    }
}

impl TargetShape {
    fn eq_ignoring_label(&self, other: &Self) -> bool {
        macro_rules! equal_fields {
            ($($field:ident),+ $(,)?) => {{
                let Self { label: _, $($field: _,)+ } = self;
                $(self.$field == other.$field)&&+
            }};
        }
        equal_fields!(
            id,
            sequence_role,
            shape_type,
            classes,
            motion_offset,
            motion_scale,
            motion_clip,
            motion_label_top_left,
            motion_label_box,
            row_reveal,
            outline_progress,
            pos,
            width,
            height,
            opacity,
            stroke_dash,
            stroke_width,
            stroke_width_offset,
            border_radius,
            fill,
            fill_pattern,
            sketch_fill_transition,
            stroke,
            animated,
            shadow,
            three_dee,
            multiple,
            double_border,
            tooltip,
            link,
            pretty_link,
            icon,
            icon_border_radius,
            icon_position,
            image_fit,
            image_position,
            blend,
            fields,
            methods,
            columns,
            primary_key,
            primary_key_label_width,
            content_aspect_ratio,
            font_size,
            font_family,
            language,
            color,
            code_font_color,
            italic,
            bold,
            underline,
            underline_progress,
            markdown_strike,
            label_width,
            label_height,
            label_fill,
            label_position,
            tooltip_position,
            annotation,
            leaving_annotation,
            z_index,
            level,
            primary_accent_color,
            secondary_accent_color,
            neutral_accent_color,
        )
    }
}

fn reading_ms_from_chars(chars: i64) -> i64 {
    const SETTLE_MS: i64 = 700;
    const PER_CHAR_MS: i64 = 58;
    const MAX_MS: i64 = 20_000;
    if chars == 0 {
        return 0;
    }
    let counted = chars.min(MAX_MS / PER_CHAR_MS);
    MAX_MS.min(SETTLE_MS + PER_CHAR_MS * counted)
}

/// d2target.readableLength. Markdown punctuation and link destinations are
/// not characters a reader sees.
fn readable_length(markdown: &str) -> i64 {
    let runes: Vec<char> = markdown.chars().collect();
    let mut count = 0_i64;
    let mut in_destination = false;
    for (index, rune) in runes.iter().copied().enumerate() {
        if in_destination {
            in_destination = rune != ')';
        } else if rune == ']' && runes.get(index + 1) == Some(&'(') {
            in_destination = true;
        } else if matches!(rune, '*' | '_' | '`' | '[' | '#' | '~') {
        } else {
            count += 1;
        }
    }
    count
}
