// SPDX-License-Identifier: MPL-2.0
//! Port of d2lib/ink_transitions.go at D2 v0.10.0: underline, Markdown strike
//! and sketch fill progress between two authored boards.

use std::collections::HashMap;

use d2_rs_text::d2fonts::FontStyle;
use d2_rs_text::markdown_strike::{markdown_strike_changed, plain_markdown_strikes};

use super::super::d2svg::markdown::ruler::{FontFamily, FontSpec, Ruler};
use super::super::d2svg::{color, paint_validation};
use super::super::{
    GoFloat, TargetDiagram, TargetMarkdownStrike, TargetShape, TargetSketchFillTransition,
};

/// Changes refer to object IDs because grid motion can reorder, hide, or add
/// objects between samples. An unrelated label at the same slot keeps its ink.
#[derive(Default)]
pub(super) struct BoardInk {
    shapes: HashMap<String, ShapeInk>,
    edges: HashMap<String, LabelInk>,
}

#[derive(Default)]
struct ShapeInk {
    label: LabelInk,
    fill: Option<TargetSketchFillTransition>,
}

#[derive(Clone, Default)]
struct LabelInk {
    label: String,
    underline: bool,
    strike_from: String,
    plain_ranges: Vec<[f64; 2]>,
}

struct Text<'a> {
    label: &'a str,
    language: &'a str,
    underline: bool,
    font_family: &'a str,
    font_size: i64,
    bold: bool,
    italic: bool,
}

/// html.EscapeString.
fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' => out.push_str("&amp;"),
            '\'' => out.push_str("&#39;"),
            '"' => out.push_str("&#34;"),
            _ => out.push(ch),
        }
    }
    out
}

/// d2fonts family names as the d2target diagram stores them, including the
/// families d2cli registers for --font-regular and --font-mono.
fn board_family(name: Option<&str>, default: FontFamily) -> FontFamily {
    match name {
        Some("SourceSansPro") => FontFamily::SourceSansPro,
        Some("SourceCodePro") => FontFamily::SourceCodePro,
        Some("HandDrawn") => FontFamily::HandDrawn,
        Some("custom") => FontFamily::Custom,
        Some("customMono") => FontFamily::CustomMono,
        _ => default,
    }
}

/// labelInkPlanner.
struct LabelInkPlanner<'a> {
    board: &'a TargetDiagram,
    fonts: &'a d2_rs_text::d2fonts::CustomFonts,
    ruler: Option<Ruler>,
}

impl LabelInkPlanner<'_> {
    /// labelInkPlanner.plainStrikeRanges.
    fn plain_strike_ranges(&mut self, text: &Text<'_>, spans: &[[usize; 2]]) -> Vec<[f64; 2]> {
        if spans == [[0, text.label.len()]] {
            return vec![[0.0, 1.0]];
        }
        let mut family = board_family(self.board.font_family.as_deref(), FontFamily::SourceSansPro);
        // D2_FONT_TO_FAMILY maps only "default" and "mono", and "default"
        // keeps the board family.
        if text.font_family.eq_ignore_ascii_case("mono") {
            family = board_family(
                self.board.mono_font_family.as_deref(),
                FontFamily::SourceCodePro,
            );
        }
        let style = if text.bold {
            FontStyle::Bold
        } else if text.italic {
            FontStyle::Italic
        } else {
            FontStyle::Regular
        };
        let fonts = self.fonts;
        self.ruler
            .get_or_insert_with(|| {
                let mut ruler = Ruler::new();
                ruler.set_custom_fonts(fonts);
                ruler
            })
            .strike_advances(
                text.label,
                spans,
                FontSpec::new(family, text.font_size, style),
            )
    }

    /// labelInkPlanner.plan.
    fn plan(&mut self, old: Text<'_>, next: Text<'_>) -> LabelInk {
        if next.label.is_empty() {
            return LabelInk::default();
        }
        if old.language != next.language {
            let (plain, marked) = if next.language.is_empty() {
                (&next, &old)
            } else {
                (&old, &next)
            };
            if !plain.language.is_empty() || marked.language != "markdown" {
                return LabelInk::default();
            }
            let underline = old.underline != next.underline;
            if !underline && !marked.label.contains(['~', '<']) {
                return LabelInk::default();
            }
            let Some(spans) = plain_markdown_strikes(plain.label, marked.label) else {
                return LabelInk::default();
            };
            if spans.is_empty() && !underline {
                return LabelInk::default();
            }
            let mut change = LabelInk {
                label: next.label.to_owned(),
                underline,
                ..Default::default()
            };
            if !spans.is_empty() {
                if next.language == "markdown" {
                    // Character data preserves literal punctuation across the Markdown parser.
                    change.strike_from = format!("<p>{}</p>", escape_html(plain.label));
                } else {
                    change.plain_ranges = self.plain_strike_ranges(plain, &spans);
                    if !change.plain_ranges.is_empty() {
                        change.strike_from = marked.label.to_owned();
                    } else if !underline {
                        return LabelInk::default();
                    }
                }
            }
            return change;
        }
        match next.language {
            "" | "markdown" => {}
            _ => return LabelInk::default(),
        }
        let mut change = LabelInk::default();
        if next.language == "markdown"
            && old.label != next.label
            && markdown_strike_changed(old.label, next.label)
        {
            change.strike_from = old.label.to_owned();
        }
        if old.label == next.label || !change.strike_from.is_empty() {
            change.underline = old.underline != next.underline;
        }
        if change.underline || !change.strike_from.is_empty() {
            change.label = next.label.to_owned();
        }
        change
    }
}

/// sameSketchFill.
fn same_sketch_fill(a: &str, b: &str) -> bool {
    if a.eq_ignore_ascii_case(b) {
        return true;
    }
    // Theme tokens remain unresolved until rendering, including the dark theme.
    match (parse_rgba(a), parse_rgba(b)) {
        (Some(from), Some(to)) => from == to,
        _ => false,
    }
}

/// color.ParseRGBA: csscolorparser v0.2.0 Parse, then RGBA255.
fn parse_rgba(raw: &str) -> Option<[u8; 4]> {
    let parsed = d2_rs_math::svg_color::parse(raw)?;
    Some(parsed.map(|channel| (channel.clamp(0.0, 1.0) * 255.0 + 0.5) as u8))
}

/// Shape.CanShadeSketchFill.
fn can_shade_sketch_fill(s: &TargetShape) -> bool {
    if s.three_dee
        || s.multiple
        || s.fill_pattern
            .as_deref()
            .is_some_and(|pattern| !pattern.is_empty() && pattern != "none")
    {
        return false;
    }
    if matches!(
        s.shape_type.as_str(),
        "text" | "code" | "image" | "class" | "sql-table"
    ) {
        return false;
    }
    color::is_theme_color(&s.fill)
        || (!color::is_gradient(&s.fill) && paint_validation::valid_color(&s.fill))
}

/// planSketchFill.
fn plan_sketch_fill(
    old: &TargetShape,
    next: &TargetShape,
    inherited: Option<&TargetShape>,
) -> Option<TargetSketchFillTransition> {
    if old.fill == next.fill && inherited.is_none_or(|inherited| inherited.fill == next.fill) {
        return None;
    }
    if !can_shade_sketch_fill(old) || !can_shade_sketch_fill(next) {
        return None;
    }
    if !same_sketch_fill(&old.fill, &next.fill) {
        return Some(TargetSketchFillTransition {
            from: old.fill.clone(),
            to: next.fill.clone(),
            progress: GoFloat(0.0),
        });
    }
    if let Some(inherited) = inherited
        && !same_sketch_fill(&inherited.fill, &next.fill)
    {
        // Keep an unchanged surface painted through an unrelated inherited tween.
        // Regular rendering still uses the original frame's fill.
        return Some(TargetSketchFillTransition {
            from: next.fill.clone(),
            to: next.fill.clone(),
            progress: GoFloat(1.0),
        });
    }
    None
}

fn shape_map(shapes: &[TargetShape]) -> HashMap<&str, &TargetShape> {
    shapes.iter().map(|s| (s.id.as_str(), s)).collect()
}

/// planBoardInk.
pub(super) fn plan(
    prev: &TargetDiagram,
    next: &TargetDiagram,
    sketch: bool,
    pencil_only: bool,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Option<BoardInk> {
    let mut ink = BoardInk::default();
    let mut labels = LabelInkPlanner {
        board: next,
        fonts,
        ruler: None,
    };
    let shapes = shape_map(prev.shape_slice());
    // A step inherits paint samples from its parent or previous sibling. Its
    // predecessor on the playback timeline can instead be a layer or scenario.
    let inherited = match next.tween_frame_slice().first() {
        Some(Some(first)) if sketch => Some(shape_map(first.shape_slice())),
        _ => None,
    };
    for s in next.shape_slice() {
        let Some(old) = shapes.get(s.id.as_str()) else {
            continue;
        };
        let same_shape = old.shape_type == s.shape_type;
        // D2 infers a text shape for a Markdown block and a rectangle for
        // a plain label. Their matching words can still gain or lose a strike.
        let plain_to_text = old.shape_type == "rectangle"
            && s.shape_type == "text"
            && old.language.is_empty()
            && s.language == "markdown";
        let text_to_plain = old.shape_type == "text"
            && s.shape_type == "rectangle"
            && old.language == "markdown"
            && s.language.is_empty();
        if !same_shape && !plain_to_text && !text_to_plain {
            continue;
        }
        let mut edit = ShapeInk::default();
        if !pencil_only && s.shape_type != "class" && s.shape_type != "sql-table" {
            edit.label = labels.plan(
                Text {
                    label: &old.label,
                    language: &old.language,
                    underline: old.underline,
                    font_family: &old.font_family,
                    font_size: old.font_size,
                    bold: old.bold,
                    italic: old.italic,
                },
                Text {
                    label: &s.label,
                    language: &s.language,
                    underline: s.underline,
                    font_family: &s.font_family,
                    font_size: s.font_size,
                    bold: s.bold,
                    italic: s.italic,
                },
            );
        }
        if sketch && same_shape {
            edit.fill = plan_sketch_fill(
                old,
                s,
                inherited
                    .as_ref()
                    .and_then(|inherited| inherited.get(s.id.as_str()).copied()),
            );
        }
        if edit.fill.is_some() || !edit.label.label.is_empty() {
            ink.shapes.insert(s.id.clone(), edit);
        }
    }
    if !pencil_only {
        let edges: HashMap<&str, _> = prev
            .connection_slice()
            .iter()
            .map(|c| (c.id.as_str(), c))
            .collect();
        for c in next.connection_slice() {
            if let Some(old) = edges.get(c.id.as_str()) {
                let mut edit = labels.plan(
                    Text {
                        label: &old.label,
                        language: &old.language,
                        underline: old.underline,
                        font_family: &old.font_family,
                        font_size: old.font_size,
                        bold: old.bold,
                        italic: old.italic,
                    },
                    Text {
                        label: &c.label,
                        language: &c.language,
                        underline: c.underline,
                        font_family: &c.font_family,
                        font_size: c.font_size,
                        bold: c.bold,
                        italic: c.italic,
                    },
                );
                // A plain linked connection label already has a permanent underline.
                if c.language.is_empty() && (!old.link.is_empty() || !c.link.is_empty()) {
                    edit.underline = false;
                }
                if edit.underline || !edit.strike_from.is_empty() {
                    ink.edges.insert(c.id.clone(), edit);
                }
            }
        }
    }
    if ink.shapes.is_empty() && ink.edges.is_empty() {
        return None;
    }
    Some(ink)
}

impl LabelInk {
    /// labelInk.apply.
    fn apply(
        &self,
        label: &str,
        underline: bool,
        underline_progress: &mut Option<GoFloat>,
        markdown_strike: &mut Option<Box<TargetMarkdownStrike>>,
        progress: f64,
    ) {
        if self.label.is_empty() || label != self.label {
            return;
        }
        if self.underline {
            let visible = if underline { progress } else { 1.0 - progress };
            *underline_progress = Some(GoFloat(visible));
        }
        if !self.strike_from.is_empty() {
            *markdown_strike = Some(Box::new(TargetMarkdownStrike {
                from: self.strike_from.clone(),
                progress: GoFloat(progress),
                plain_ranges: self
                    .plain_ranges
                    .iter()
                    .map(|&[a, b]| [GoFloat(a), GoFloat(b)])
                    .collect::<Vec<_>>()
                    .into(),
            }));
        }
    }
}

impl BoardInk {
    /// boardInk.apply.
    pub(super) fn apply(&self, frame: &mut TargetDiagram, progress: f64) {
        if !self.shapes.is_empty()
            && let Some(shapes) = frame.shapes.as_deref_mut()
        {
            for s in shapes {
                if let Some(edit) = self.shapes.get(&s.id) {
                    edit.label.apply(
                        &s.label.clone(),
                        s.underline,
                        &mut s.underline_progress,
                        &mut s.markdown_strike,
                        progress,
                    );
                    if let Some(fill) = &edit.fill {
                        let mut fill = fill.clone();
                        if fill.from != fill.to {
                            fill.progress = GoFloat(progress);
                        }
                        s.sketch_fill_transition = Some(Box::new(fill));
                    }
                }
            }
        }
        if !self.edges.is_empty()
            && let Some(connections) = frame.connections.as_deref_mut()
        {
            for c in connections {
                if let Some(edit) = self.edges.get(&c.id) {
                    edit.apply(
                        &c.label.clone(),
                        c.underline,
                        &mut c.underline_progress,
                        &mut c.markdown_strike,
                        progress,
                    );
                }
            }
        }
    }
}
