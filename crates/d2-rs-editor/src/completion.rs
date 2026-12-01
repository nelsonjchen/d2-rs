// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! D2 completion vocabularies and v0.10.1 d2lsp source-context resolution.
//!
//! Keyword context follows `d2lsp/completion.go`. Shape and sequence-diagram
//! option tables are local copies of `d2target/shape_options.go` so this crate
//! does not wait on the target crate's public API.

use d2_rs_core::ast::{self, Node, keywords};
use d2_rs_core::ir::go_lowercase_text;
use serde::Serialize;

/// Completion category used by D2's editor helper.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[repr(u8)]
pub enum CompletionKind {
    /// A language keyword or value.
    Keyword = 0,
    /// A style property.
    Style = 1,
    /// A shape or arrowhead shape.
    Shape = 2,
}

/// One deterministic completion candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct CompletionItem {
    /// Display label.
    pub label: String,
    /// Candidate category.
    pub kind: CompletionKind,
    /// Short explanatory detail.
    pub detail: String,
    /// Text inserted by an editor, possibly empty for prose placeholders.
    pub insert_text: String,
}

/// `d2target.Shapes` order at v0.10.1. Hyphenated names replaced the underscore
/// spellings; `sequence_diagram` remains as the deprecated legacy shape.
const SHAPES: &[&str] = &[
    "rectangle",
    "square",
    "page",
    "parallelogram",
    "document",
    "cylinder",
    "queue",
    "package",
    "step",
    "callout",
    "stored-data",
    "person",
    "c4-person",
    "diamond",
    "oval",
    "circle",
    "hexagon",
    "cloud",
    "text",
    "code",
    "class",
    "sql-table",
    "image",
    "sequence_diagram",
    "sequence-diagram",
    "sequence-diagram-checkpoint",
    "edge-group",
    "actor-group",
    "actor",
    "hierarchy",
];

const IMAGE_FITS: &[&str] = &["contain", "cover", "fill", "none", "scale-down"];

const IMAGE_POSITIONS: &[&str] = &[
    "center",
    "top-left",
    "top-center",
    "top-right",
    "center-left",
    "center-center",
    "center-right",
    "bottom-left",
    "bottom-center",
    "bottom-right",
];

const CONNECTION_ICON_SHAPES: &[&str] = &["circle", "square", "triangle", "diamond"];

/// `LabelPositionsArray` entries whose layout position `IsEdgePosition`.
const EDGE_ICON_POSITIONS: &[&str] = &[
    "center-left",
    "center-center",
    "center-right",
    "outside-top-left",
    "outside-top-center",
    "outside-top-right",
    "outside-bottom-left",
    "outside-bottom-center",
    "outside-bottom-right",
];

const ANNOTATION_SHAPES: &[(&str, &str)] = &[
    ("circle", "ring around a shape (default)"),
    ("box", "frame around a shape"),
    (
        "underline",
        "line under the shape's label (default for text)",
    ),
    (
        "brace",
        "curly brace along one side (default for containers)",
    ),
    ("cross", "strike a shape or connection out"),
    (
        "trace",
        "follow a connection's route (default for connections)",
    ),
    (
        "highlight",
        "highlighter over the label of a shape or connection",
    ),
    ("arrow", "arrow from the note to the shape or connection"),
    (
        "lasso",
        "one loop round every shape a class or glob gives it to",
    ),
];

const ANNOTATION_POSITIONS: &[&str] =
    &["top-center", "center-left", "center-right", "bottom-center"];

/// Returns completions for the source context at a zero-based position.
///
/// Ports v0.10.1 `d2lsp/completion.go` getCompletionItems: parse the whole
/// document, fall back to the text before the cursor when that fails, resolve
/// the keyword context from the AST, then select the vocabulary. It is
/// transport-free; callers serialize the records into LSP or WASM responses.
pub fn completion_items(
    source: &str,
    line: usize,
    column: usize,
    encoding: super::PositionEncoding,
) -> Vec<CompletionItem> {
    let utf16 = encoding == super::PositionEncoding::Utf16;
    let parse = |input: &[u8]| {
        d2_rs_language::parse(
            "",
            input,
            Some(d2_rs_language::ParseOptions {
                utf16_positions: utf16,
                errors: None,
            }),
        )
    };
    let parsed = parse(source.as_bytes());
    let map = if parsed.error.is_some() {
        // Go keeps this second AST even when it also reports errors.
        parse(&text_until_position(source.as_bytes(), line, column, utf16)).map
    } else {
        parsed.map
    };
    let scope = Scope {
        root: &map,
        path: Vec::new(),
        edge_field: String::new(),
        annotation_field: String::new(),
    };
    items_for(&scope.keyword_context(source.as_bytes(), &map, line as i64, column as i64, utf16))
}

/// One key-path segment. Scalars match Go `StringBox` equality; `unquoted`
/// matches `IsUnquoted` so reserved-keyword checks can reject quotes.
#[derive(Clone)]
struct Seg {
    scalar: String,
    unquoted: bool,
    end: ast::Position,
}

struct Scope<'a> {
    root: &'a ast::Map,
    path: Vec<Seg>,
    edge_field: String,
    annotation_field: String,
}

impl Scope<'_> {
    fn qualified(&self, extra: &[Seg]) -> Vec<Seg> {
        let mut path = self.path.clone();
        path.extend_from_slice(extra);
        path
    }

    /// completion.go keywordContext.
    fn keyword_context(
        &self,
        text: &[u8],
        map: &ast::Map,
        line: i64,
        column: i64,
        utf16: bool,
    ) -> String {
        let lines: Vec<&[u8]> = text.split(|byte| *byte == b'\n').collect();
        let line_column = if (0..lines.len() as i64).contains(&line) {
            column_byte_offset(lines[line as usize], column, utf16) as i64
        } else {
            column
        };
        let line_text = |index: i64| -> &[u8] {
            usize::try_from(index)
                .ok()
                .and_then(|index| lines.get(index).copied())
                .unwrap_or_default()
        };
        let Some(nodes) = &map.nodes else {
            return String::new();
        };
        for node in nodes.iter() {
            let node = node.read();
            let Some(map_key) = node.map_key.clone() else {
                continue;
            };
            drop(node);
            let key = map_key.read();
            let has_edges = key.edges.as_ref().is_some_and(|edges| !edges.is_empty());
            let key_path = if has_edges {
                key.edge_key.clone()
            } else {
                key.key.clone()
            };
            let segs = key_path
                .as_ref()
                .map(|path| segs_of(&path.read()))
                .unwrap_or_default();
            let mut edge_field = if has_edges {
                "connection".to_string()
            } else {
                self.edge_field.clone()
            };
            let annotation_field = annotation_style_path(&self.annotation_field, &segs);
            let mut first_part = String::new();
            let mut last_part = String::new();
            if !segs.is_empty() {
                edge_field = connection_icon_key(&edge_field, &segs);
                if segs[0].unquoted {
                    first_part = segs[0].scalar.clone();
                } else if segs.len() == 1 && key.value.map.is_none() {
                    continue;
                }
                if segs.len() > 1 && segs[segs.len() - 1].unquoted {
                    last_part = segs[segs.len() - 1].scalar.clone();
                    let end = segs[segs.len() - 1].end;
                    if is_completion_holder(&last_part)
                        && line == end.line
                        && column == end.column + 1
                        && is_after_dot(line_text(line), line_column as usize)
                    {
                        if edge_field == "connection.icon" || edge_field == "connection.icon.style"
                        {
                            return format!("{edge_field}.");
                        }
                        if last_part == "shape" {
                            if has_edges || !self.edge_field.is_empty() {
                                return String::new();
                            }
                            return self.shape_options_context(&segs, "");
                        }
                        if !has_edges && let Some(caption) = self.caption_context(&segs) {
                            return caption;
                        }
                        return format!("{last_part}.");
                    }
                }
            }
            if keywords::BOARD_KEYWORDS.contains(&first_part.as_str()) || first_part == "classes" {
                first_part.clear();
            }
            let holder = is_completion_holder(&first_part);
            if let Some(value) = key.value.map.clone() {
                let value = value.read();
                if is_position_in_map(line, column, &value.range) {
                    let child = if !has_edges && key_path.is_some() {
                        Scope {
                            root: self.root,
                            path: self.qualified(&segs),
                            edge_field: edge_field.clone(),
                            annotation_field: annotation_field.clone(),
                        }
                    } else {
                        Scope {
                            root: &value,
                            path: Vec::new(),
                            edge_field: edge_field.clone(),
                            annotation_field: annotation_field.clone(),
                        }
                    };
                    if let Some(last) = segs.last()
                        && last.unquoted
                        && last.scalar.eq_ignore_ascii_case("shape")
                    {
                        if has_edges || !self.edge_field.is_empty() {
                            return String::new();
                        }
                        let prefix = self.shape_options_context(&segs, "");
                        if prefix.is_empty() {
                            return String::new();
                        }
                        let nested = child.keyword_context(text, &value, line, column, utf16);
                        return format!("{prefix}{}", go_lowercase_text(&nested));
                    }
                    let nested = child.keyword_context(text, &value, line, column, utf16);
                    if !has_edges
                        && key_path.is_some()
                        && let Some(caption) = self.caption_context(&segs)
                    {
                        match nested.as_str() {
                            "" => return caption,
                            "style" | "style." => return format!("{caption}style."),
                            _ => {}
                        }
                    }
                    if !nested.is_empty() {
                        let (holder_name, in_holder) =
                            if last_part.eq_ignore_ascii_case("annotation") {
                                ("annotation", true)
                            } else {
                                (first_part.as_str(), holder)
                            };
                        if in_holder && nested.ends_with(':') && !nested.contains('.') {
                            let inner = nested.trim_end_matches(':');
                            return format!("{holder_name}.{inner}:");
                        }
                        return nested;
                    }
                    if edge_field == "connection.icon" || edge_field == "connection.icon.style" {
                        return format!("{edge_field}.");
                    }
                    return first_part;
                }
            }
            let key_range = key.range.clone();
            if line != key_range.end.line
                || line < key_range.start.line
                || (line == key_range.start.line && column < key_range.start.column)
                || (line == key_range.end.line && column > key_range.end.column + 1)
            {
                continue;
            }
            let line_bytes = line_text(key_range.end.line);
            if is_after_colon(line_bytes, line_column) {
                if annotation_field == "annotation.style.stroke"
                    || annotation_field == "annotation.style.font-color"
                {
                    return format!("{annotation_field}:");
                }
                if matches!(
                    edge_field.as_str(),
                    "connection.icon.near"
                        | "connection.icon.shape"
                        | "connection.icon.style.animated"
                ) {
                    return format!("{edge_field}:");
                }
                if !has_edges
                    && segs
                        .last()
                        .is_some_and(|last| last.unquoted && last.scalar == "shape")
                {
                    return self.shape_value_context(&self.qualified(&segs[..segs.len() - 1]));
                }
                if segs.len() > 1 {
                    let parent = &segs[segs.len() - 2];
                    if parent.unquoted && parent.scalar.eq_ignore_ascii_case("shape") {
                        if has_edges || !self.edge_field.is_empty() {
                            return String::new();
                        }
                        let prefix = self.shape_options_context(&segs[..segs.len() - 1], "shape.");
                        if prefix.is_empty() {
                            return String::new();
                        }
                        return format!("{prefix}{}:", go_lowercase_text(&last_part));
                    }
                    if holder
                        && matches!(first_part.as_str(), "source-arrowhead" | "target-arrowhead")
                    {
                        return format!("{first_part}.{last_part}:");
                    }
                    if parent.unquoted && parent.scalar.eq_ignore_ascii_case("annotation") {
                        return format!("annotation.{last_part}:");
                    }
                    if !keywords::RESERVED_KEYWORD_HOLDERS.contains(&last_part.as_str()) {
                        return last_part;
                    }
                }
                return format!("{first_part}:");
            }
            if is_after_dot(line_bytes, line_column as usize) && holder {
                if edge_field == "connection.icon" || edge_field == "connection.icon.style" {
                    return format!("{edge_field}.");
                }
                if first_part == "shape" {
                    if has_edges || !self.edge_field.is_empty() {
                        return String::new();
                    }
                    return self.shape_options_context(&segs, "");
                }
                if !has_edges && let Some(caption) = self.caption_context(&segs) {
                    return caption;
                }
                return first_part;
            }
        }
        String::new()
    }

    /// completion.go shapeValueContext.
    fn shape_value_context(&self, owner: &[Seg]) -> String {
        let mut context = "shape:".to_string();
        for (index, part) in owner.iter().enumerate() {
            if part.unquoted && part.scalar == "annotation" {
                return "annotation.shape:".to_string();
            }
            if part.unquoted
                && matches!(
                    part.scalar.as_str(),
                    "source-arrowhead" | "target-arrowhead"
                )
            {
                return format!("{}.shape:", part.scalar);
            }
            let mut path = owner[..index].to_vec();
            path.push(literal_seg("shape"));
            let name = declared_shape(self.root, &path)
                .map(|shape| go_lowercase_text(&shape))
                .unwrap_or_default();
            if name == "sequence-diagram" {
                context = "sequence-lane.shape:".to_string();
            } else if context == "shape:" {
                continue;
            } else if name == "actor-group" {
                context = "sequence-actor-group.shape:".to_string();
            } else if name == "edge-group" {
                context = "sequence-frame.shape:".to_string();
                let mut branched_path = path;
                branched_path.push(literal_seg("branched"));
                if declared_shape(self.root, &branched_path)
                    .is_some_and(|value| value.eq_ignore_ascii_case("true"))
                {
                    context = "sequence-branch.shape:".to_string();
                }
            } else if context == "sequence-branch.shape:" {
                context = "sequence-frame.shape:".to_string();
            } else {
                context = "sequence-item.shape:".to_string();
            }
        }
        context
    }

    /// completion.go captionContext. `None` means the key is not a label.
    fn caption_context(&self, key: &[Seg]) -> Option<String> {
        if key.is_empty() {
            return None;
        }
        let mut index = key.len() - 1;
        let mut option = "label.";
        if key[index].unquoted && key[index].scalar == "style" {
            if index == 0 {
                return None;
            }
            index -= 1;
            option = "label.style.";
        }
        if !key[index].unquoted || key[index].scalar != "label" {
            return None;
        }
        let mut path = key[..index].to_vec();
        path.push(literal_seg("shape"));
        let frame = declared_shape(self.root, &self.qualified(&path))
            .is_some_and(|shape| shape.eq_ignore_ascii_case("edge-group"));
        Some(if frame {
            format!("edge-group.{option}")
        } else {
            option.to_string()
        })
    }

    /// completion.go shapeOptionsContext.
    fn shape_options_context(&self, path: &[Seg], unspecified: &str) -> String {
        let full = self.qualified(path);
        if full.iter().any(|seg| keyword_word(seg) == "vars") {
            return String::new();
        }
        if full.len() >= 2 {
            match keyword_word(&full[full.len() - 2]).as_str() {
                "annotation" | "icon" | "source-arrowhead" | "target-arrowhead" => {
                    return String::new();
                }
                _ => {}
            }
        }
        let Some(shape) = declared_shape(self.root, &full) else {
            return unspecified.to_string();
        };
        let name = canonical_shape(&shape);
        if has_shape_options(&name) {
            format!("{name}.shape.")
        } else {
            String::new()
        }
    }
}

fn literal_seg(scalar: &str) -> Seg {
    Seg {
        scalar: scalar.to_string(),
        unquoted: true,
        end: ast::Position::default(),
    }
}

fn segs_of(path: &ast::KeyPath) -> Vec<Seg> {
    let Some(parts) = &path.path else {
        return Vec::new();
    };
    parts
        .iter()
        .map(|slot| {
            let boxed = slot.read();
            let Some(string) = boxed.as_ref() else {
                return Seg {
                    scalar: String::new(),
                    unquoted: false,
                    end: ast::Position::default(),
                };
            };
            let string = string.read();
            let end = string
                .unbox()
                .map(|child| child.range().end)
                .unwrap_or_default();
            Seg {
                scalar: string.scalar_string(),
                unquoted: string.unquoted_string.is_some(),
                end,
            }
        })
        .collect()
}

/// v0.10.1 `Keyword`: lowercase unquoted reserved words, plus `annotation`,
/// which the compiler keyword tables in this tree do not yet reserve.
fn keyword_word(seg: &Seg) -> String {
    if !seg.unquoted {
        return String::new();
    }
    let lower = go_lowercase_text(&seg.scalar);
    if keywords::is_reserved_keyword(&lower) || lower == "annotation" {
        lower
    } else {
        String::new()
    }
}

/// Holders plus the v0.10.1 composite entries `shape` and `annotation`.
fn is_completion_holder(part: &str) -> bool {
    keywords::RESERVED_KEYWORD_HOLDERS.contains(&part)
        || keywords::COMPOSITE_RESERVED_KEYWORDS.contains(&part)
        || part == "shape"
        || part == "annotation"
}

fn canonical_shape(name: &str) -> String {
    let lower = go_lowercase_text(name);
    match lower.as_str() {
        "sql_table" => "sql-table".to_string(),
        "stored_data" => "stored-data".to_string(),
        _ => lower,
    }
}

fn has_shape_options(shape: &str) -> bool {
    matches!(shape, "image" | "sql-table") || !shape_option_specs(shape).is_empty()
}

fn shape_option_specs(shape: &str) -> &'static [(&'static str, &'static str)] {
    match shape {
        "sequence-diagram" => &[
            ("numbered", "Number sequence messages"),
            ("mirrored", "Repeat actors at the bottom of the sequence"),
        ],
        "edge-group" => &[("branched", "Divide an edge-group into named branches")],
        _ => &[],
    }
}

/// completion.go declaredShape. Later keys win, matching the reverse walk.
fn declared_shape(map: &ast::Map, path: &[Seg]) -> Option<String> {
    let nodes = map.nodes.as_ref()?;
    for node in nodes.iter().collect::<Vec<_>>().into_iter().rev() {
        let node = node.read();
        let Some(map_key) = node.map_key.clone() else {
            continue;
        };
        drop(node);
        let key = map_key.read();
        if key.edges.as_ref().is_some_and(|edges| !edges.is_empty())
            || key.not_ampersand
            || key.key.is_none()
        {
            continue;
        }
        let key_path = key.key.as_ref().unwrap().read();
        let segs = segs_of(&key_path);
        let matched = segs.len();
        if matched == 0 || matched > path.len() || !scalars_equal(&segs, &path[..matched]) {
            continue;
        }
        if matched < path.len() {
            let child = key.value.map.clone();
            drop(key_path);
            drop(key);
            if let Some(child) = child
                && let Some(shape) = declared_shape(&child.read(), &path[matched..])
            {
                return Some(shape);
            }
            continue;
        }
        if !segs[matched - 1].unquoted {
            continue;
        }
        if let Some(shape) =
            scalar_text(&key.primary).or_else(|| scalar_text(&key.value.scalar_box()))
        {
            return Some(shape);
        }
    }
    None
}

fn scalars_equal(left: &[Seg], right: &[Seg]) -> bool {
    left.len() == right.len() && left.iter().zip(right).all(|(a, b)| a.scalar == b.scalar)
}

fn scalar_text(scalar: &ast::ScalarBox) -> Option<String> {
    scalar.unbox()?;
    Some(scalar.scalar_string())
}

/// completion.go AnnotationStylePath.
fn annotation_style_path(parent: &str, segs: &[Seg]) -> String {
    let mut parent = parent.to_string();
    for seg in segs {
        let word = keyword_word(seg);
        parent = match (parent.as_str(), word.as_str()) {
            (_, "annotation") => "annotation".to_string(),
            ("annotation", "style") => "annotation.style".to_string(),
            ("annotation.style", "stroke" | "font-color") => format!("annotation.style.{word}"),
            _ => String::new(),
        };
    }
    parent
}

/// completion.go connectionIconKey.
fn connection_icon_key(parent: &str, segs: &[Seg]) -> String {
    if parent.is_empty() {
        return String::new();
    }
    let mut parent = parent.to_string();
    for seg in segs {
        let path = format!("{parent}.{}", keyword_word(seg));
        if matches!(
            path.as_str(),
            "connection.icon"
                | "connection.icon.style"
                | "connection.icon.near"
                | "connection.icon.shape"
                | "connection.icon.style.animated"
        ) {
            parent = path;
        } else {
            return String::new();
        }
    }
    parent
}

/// completion.go getCompletionItems' keyword switch, including the `.shape.` cut.
fn items_for(keyword: &str) -> Vec<CompletionItem> {
    if let Some((owner, field)) = keyword.split_once(".shape.") {
        if field.is_empty() {
            return shape_option_items(owner);
        }
        if let Some(name) = field.strip_suffix(':') {
            return shape_option_value_items(owner, name);
        }
        return Vec::new();
    }
    if let Some(field) = keyword.strip_prefix("shape.")
        && let Some(name) = field.strip_suffix(':')
    {
        return shape_option_value_items("", name);
    }
    match keyword {
        "annotation.style.font-color:" | "annotation.style.stroke:" => {
            value_placeholder("(color name or hex code)", "e.g. blue or \"#ff0000\"")
        }
        "style" | "style." => style_items(),
        "shape"
        | "shape:"
        | "sequence-lane.shape:"
        | "sequence-actor-group.shape:"
        | "sequence-frame.shape:"
        | "sequence-item.shape:" => shape_items(keyword),
        "shadow"
        | "3d"
        | "multiple"
        | "animated"
        | "bold"
        | "italic"
        | "underline"
        | "filled"
        | "double-border"
        | "shadow:"
        | "3d:"
        | "multiple:"
        | "animated:"
        | "bold:"
        | "italic:"
        | "underline:"
        | "filled:"
        | "double-border:"
        | "style.shadow:"
        | "style.3d:"
        | "style.multiple:"
        | "style.animated:"
        | "style.bold:"
        | "style.italic:"
        | "style.underline:"
        | "style.filled:"
        | "style.double-border:" => boolean_items(),
        "fill-pattern" | "fill-pattern:" | "style.fill-pattern:" => value_items(
            keywords::FILL_PATTERNS,
            CompletionKind::Keyword,
            "fill pattern",
            "",
        ),
        "text-transform" | "text-transform:" | "style.text-transform:" => value_items(
            keywords::TEXT_TRANSFORMS,
            CompletionKind::Keyword,
            "text transform",
            "",
        ),
        "opacity" | "stroke-width" | "stroke-dash" | "border-radius" | "font-size" | "stroke"
        | "fill" | "font-color" | "width" | "height" | "top" | "left" => value_completions(keyword),
        "opacity:"
        | "stroke-width:"
        | "stroke-dash:"
        | "border-radius:"
        | "font-size:"
        | "stroke:"
        | "fill:"
        | "font-color:"
        | "style.opacity:"
        | "style.stroke-width:"
        | "style.stroke-dash:"
        | "style.border-radius:"
        | "style.font-size:"
        | "style.stroke:"
        | "style.fill:"
        | "style.font-color:"
        | "width:"
        | "height:"
        | "top:"
        | "left:" => value_completions(
            keyword
                .strip_prefix("style.")
                .unwrap_or(keyword)
                .trim_end_matches(':'),
        ),
        "source-arrowhead" | "target-arrowhead" => arrowhead_items(),
        "source-arrowhead.shape:" | "target-arrowhead.shape:" => arrowhead_shape_items(),
        "edge-group.label." => frame_label_items(),
        "edge-group.label.style." => vec![CompletionItem {
            label: "fill".into(),
            kind: CompletionKind::Style,
            detail: "frame caption background".into(),
            insert_text: "fill: ".into(),
        }],
        "label" | "label." | "icon." => label_items(),
        "icon" | "icon:" => icon_items(),
        "connection.icon." => vec![
            CompletionItem {
                label: "near".into(),
                kind: CompletionKind::Style,
                detail: "static icon position".into(),
                insert_text: "near: ".into(),
            },
            CompletionItem {
                label: "shape".into(),
                kind: CompletionKind::Style,
                detail: "native icon".into(),
                insert_text: "shape: ".into(),
            },
            CompletionItem {
                label: "style".into(),
                kind: CompletionKind::Style,
                detail: "icon animation and border radius".into(),
                insert_text: "style.".into(),
            },
        ],
        "connection.icon.near:" => EDGE_ICON_POSITIONS
            .iter()
            .map(|pos| CompletionItem {
                label: (*pos).into(),
                kind: CompletionKind::Keyword,
                detail: String::new(),
                insert_text: (*pos).into(),
            })
            .collect(),
        "connection.icon.shape:" => CONNECTION_ICON_SHAPES
            .iter()
            .map(|shape| CompletionItem {
                label: (*shape).into(),
                kind: CompletionKind::Shape,
                detail: String::new(),
                insert_text: (*shape).into(),
            })
            .collect(),
        "connection.icon.style." => vec![
            CompletionItem {
                label: "animated".into(),
                kind: CompletionKind::Style,
                detail: "loop or launch icons along the connection".into(),
                insert_text: "animated: ".into(),
            },
            CompletionItem {
                label: "border-radius".into(),
                kind: CompletionKind::Style,
                detail: "round image corners".into(),
                insert_text: "border-radius: ".into(),
            },
        ],
        "connection.icon.style.animated:" => {
            let mut items = boolean_items();
            items.push(CompletionItem {
                label: "2/s".into(),
                kind: CompletionKind::Keyword,
                detail: "launch two icons per second".into(),
                insert_text: "2/s".into(),
            });
            items.push(CompletionItem {
                label: "200ms".into(),
                kind: CompletionKind::Keyword,
                detail: "loop one icon every 200 milliseconds".into(),
                insert_text: "200ms".into(),
            });
            items
        }
        "near" | "near:" => near_items(),
        "tooltip" | "tooltip:" => vec![CompletionItem {
            label: "(markdown)".into(),
            kind: CompletionKind::Keyword,
            detail: "markdown formatted text".into(),
            insert_text: "|md\n  # Tooltip\n  Hello world\n|".into(),
        }],
        "annotation" | "annotation." => annotation_items(),
        "annotation.shape:" => ANNOTATION_SHAPES
            .iter()
            .map(|(label, detail)| CompletionItem {
                label: (*label).into(),
                kind: CompletionKind::Shape,
                detail: (*detail).into(),
                insert_text: (*label).into(),
            })
            .collect(),
        "annotation.near:" => ANNOTATION_POSITIONS
            .iter()
            .map(|pos| CompletionItem {
                label: (*pos).into(),
                kind: CompletionKind::Keyword,
                detail: String::new(),
                insert_text: (*pos).into(),
            })
            .collect(),
        "direction" | "direction:" => value_items(
            &["up", "down", "right", "left"],
            CompletionKind::Keyword,
            "direction",
            "",
        ),
        _ => Vec::new(),
    }
}

fn shape_items(context: &str) -> Vec<CompletionItem> {
    SHAPES
        .iter()
        .filter_map(|shape| {
            let keep = match *shape {
                "actor" => context == "sequence-item.shape:",
                "edge-group" | "sequence-diagram-checkpoint" => {
                    context == "sequence-lane.shape:" || context == "sequence-frame.shape:"
                }
                "actor-group" => {
                    context == "sequence-lane.shape:"
                        || context == "sequence-frame.shape:"
                        || context == "sequence-actor-group.shape:"
                }
                "sequence_diagram" | "sequence-diagram" => !context.starts_with("sequence-"),
                _ => true,
            };
            if !keep {
                return None;
            }
            let detail = if *shape == "sequence_diagram" {
                "Deprecated legacy sequence diagram. Use sequence-diagram for new diagrams."
            } else {
                "shape"
            };
            Some(CompletionItem {
                label: (*shape).into(),
                kind: CompletionKind::Shape,
                detail: detail.into(),
                insert_text: (*shape).into(),
            })
        })
        .collect()
}

fn shape_option_items(owner: &str) -> Vec<CompletionItem> {
    match owner {
        "image" => vec![
            option_item("src", "image URL or file path"),
            option_item("fit", "how the image fits its shape"),
            option_item("position", "anchor position for the fitted image"),
        ],
        "sql-table" => vec![option_item("primary-key", "composite primary key columns")],
        _ => shape_option_specs(owner)
            .iter()
            .map(|(name, detail)| option_item(name, detail))
            .collect(),
    }
}

fn option_item(label: &str, detail: &str) -> CompletionItem {
    CompletionItem {
        label: label.into(),
        kind: CompletionKind::Keyword,
        detail: detail.into(),
        insert_text: format!("{label}: "),
    }
}

fn shape_option_value_items(owner: &str, name: &str) -> Vec<CompletionItem> {
    match go_lowercase_text(name).as_str() {
        "src" if owner.is_empty() || owner == "image" => value_placeholder(
            "(image URL or file path)",
            "e.g. ./image.png or https://example.com/image.svg",
        ),
        "fit" if owner.is_empty() || owner == "image" => {
            value_items(IMAGE_FITS, CompletionKind::Keyword, "image fit", "")
        }
        "position" if owner.is_empty() || owner == "image" => value_items(
            IMAGE_POSITIONS,
            CompletionKind::Keyword,
            "image position",
            "",
        ),
        "primary-key" if owner.is_empty() || owner == "sql-table" => {
            value_placeholder("(array of column names)", "e.g. [col_a; col_b] or []")
        }
        other => {
            let values = if owner.is_empty() {
                unqualified_option_values(other)
            } else {
                shape_option_specs(owner)
                    .iter()
                    .find(|(name, _)| name.eq_ignore_ascii_case(other))
                    .map(|_| &["true", "false"][..])
            };
            values
                .unwrap_or_default()
                .iter()
                .map(|value| CompletionItem {
                    label: (*value).into(),
                    kind: CompletionKind::Keyword,
                    detail: "boolean".into(),
                    insert_text: (*value).into(),
                })
                .collect()
        }
    }
}

fn unqualified_option_values(name: &str) -> Option<&'static [&'static str]> {
    let mut found = false;
    for shape in ["sequence-diagram", "edge-group"] {
        if shape_option_specs(shape)
            .iter()
            .any(|(option, _)| option.eq_ignore_ascii_case(name))
        {
            if found {
                return None;
            }
            found = true;
        }
    }
    found.then_some(&["true", "false"])
}

fn label_items() -> Vec<CompletionItem> {
    vec![CompletionItem {
        label: "near".into(),
        kind: CompletionKind::Style,
        detail: "label position".into(),
        insert_text: "near: ".into(),
    }]
}

fn frame_label_items() -> Vec<CompletionItem> {
    let mut items = label_items();
    items.push(CompletionItem {
        label: "style.fill".into(),
        kind: CompletionKind::Style,
        detail: "frame caption background".into(),
        insert_text: "style.fill: ".into(),
    });
    items
}

fn icon_items() -> Vec<CompletionItem> {
    vec![CompletionItem {
        label: "(URL, e.g. https://icons.d2lang.com/xyz.svg)".into(),
        kind: CompletionKind::Keyword,
        detail: "icon URL".into(),
        insert_text: "https://icons.d2lang.com/essentials%2F073-add.svg".into(),
    }]
}

fn annotation_items() -> Vec<CompletionItem> {
    [
        ("shape", "the mark to draw"),
        ("near", "side of the target for the note"),
        ("style.stroke", "color of the mark and its note"),
        ("style.font-color", "color of the note alone"),
    ]
    .into_iter()
    .map(|(label, detail)| CompletionItem {
        label: label.into(),
        kind: CompletionKind::Style,
        detail: detail.into(),
        insert_text: format!("{label}: "),
    })
    .collect()
}

fn near_items() -> Vec<CompletionItem> {
    let mut items = vec![CompletionItem {
        label: "(object ID)".into(),
        kind: CompletionKind::Keyword,
        detail: "e.g. container.inner_shape".into(),
        insert_text: String::new(),
    }];
    items.extend(value_items(
        keywords::LABEL_POSITIONS,
        CompletionKind::Keyword,
        "label position",
        "",
    ));
    items
}

/// completion.go getTextUntilPosition. Byte-based like Go: a UTF-8 column may
/// end inside a rune, and the parser then sees that truncated byte string.
fn text_until_position(text: &[u8], line: usize, column: usize, utf16: bool) -> Vec<u8> {
    let lines = text.split(|byte| *byte == b'\n').collect::<Vec<_>>();
    if line >= lines.len() {
        return text.to_vec();
    }
    let mut result = lines[..line].join(&b'\n');
    if !result.is_empty() {
        result.push(b'\n');
    }
    let column = column_byte_offset(lines[line], column as i64, utf16);
    result.extend_from_slice(&lines[line][..column.min(lines[line].len())]);
    result
}

/// completion.go columnByteOffset: a UTF-16 column becomes a byte offset.
fn column_byte_offset(text: &[u8], column: i64, utf16: bool) -> usize {
    if column <= 0 {
        return 0;
    }
    if !utf16 {
        return column as usize;
    }
    let mut units = 0;
    for (offset, rune) in String::from_utf8_lossy(text).char_indices() {
        let rune_units = rune.len_utf16() as i64;
        if units >= column || units + rune_units > column {
            return offset;
        }
        units += rune_units;
    }
    text.len()
}

fn is_after_dot(text: &[u8], position: usize) -> bool {
    position > 0 && position <= text.len() && text[position - 1] == b'.'
}

/// completion.go isAfterColon, including Go's unicode.IsSpace(rune(byte)).
fn is_after_colon(text: &[u8], position: i64) -> bool {
    if position < 1 || position as usize > text.len() {
        return false;
    }
    let mut index = position as usize;
    while index > 0
        && matches!(
            text[index - 1],
            b'\t' | b'\n' | 0x0b | 0x0c | b'\r' | b' ' | 0x85 | 0xa0
        )
    {
        index -= 1;
    }
    index > 0 && text[index - 1] == b':'
}

fn is_position_in_map(line: i64, column: i64, range: &d2_rs_core::ast::Range) -> bool {
    !(line < range.start.line
        || line > range.end.line
        || (line == range.start.line && column < range.start.column)
        || (line == range.end.line && column > range.end.column))
}

fn value_items(
    values: &[&str],
    kind: CompletionKind,
    detail: &str,
    suffix: &str,
) -> Vec<CompletionItem> {
    values
        .iter()
        .map(|value| CompletionItem {
            label: (*value).into(),
            kind,
            detail: detail.into(),
            insert_text: format!("{value}{suffix}"),
        })
        .collect()
}

fn style_items() -> Vec<CompletionItem> {
    value_items(
        keywords::STYLE_KEYWORDS,
        CompletionKind::Style,
        "style property",
        ": ",
    )
}

fn arrowhead_items() -> Vec<CompletionItem> {
    value_items(
        &["shape", "label", "style.filled"],
        CompletionKind::Shape,
        "",
        "",
    )
}

fn arrowhead_shape_items() -> Vec<CompletionItem> {
    let details = [
        ("triangle", "default"),
        ("arrow", "like triangle but pointier"),
        ("diamond", "arrowhead shape"),
        ("circle", "arrowhead shape"),
        ("cf-one", "crows foot one"),
        ("cf-one-required", "crows foot one (required)"),
        ("cf-many", "crows foot many"),
        ("cf-many-required", "crows foot many (required)"),
    ];
    details
        .into_iter()
        .map(|(label, detail)| CompletionItem {
            label: label.into(),
            kind: CompletionKind::Shape,
            detail: detail.into(),
            insert_text: label.into(),
        })
        .collect()
}

fn boolean_items() -> Vec<CompletionItem> {
    value_items(&["true", "false"], CompletionKind::Keyword, "boolean", "")
}

fn value_placeholder(label: &str, detail: &str) -> Vec<CompletionItem> {
    vec![CompletionItem {
        label: label.into(),
        kind: CompletionKind::Keyword,
        detail: detail.into(),
        insert_text: String::new(),
    }]
}

/// completion.go getValueCompletions.
fn value_completions(property: &str) -> Vec<CompletionItem> {
    let (label, detail) = match property {
        "opacity" => ("(number between 0.0 and 1.0)", "e.g. 0.4"),
        "stroke-width" => ("(number between 0 and 15)", "e.g. 2"),
        "font-size" => ("(number between 8 and 100)", "e.g. 14"),
        "stroke-dash" => ("(number between 0 and 10)", "e.g. 5"),
        "border-radius" => ("(number greater than or equal to 0)", "e.g. 4"),
        "font-color" | "stroke" | "fill" => (
            "(color name, hex code, or gradient)",
            "e.g. blue, \"#ff0000\", \"linear-gradient(red, blue)\"",
        ),
        "width" | "height" | "top" | "left" => ("(pixels)", "e.g. 400"),
        _ => return Vec::new(),
    };
    value_placeholder(label, detail)
}

#[cfg(test)]
mod tests {
    use super::{CompletionItem, CompletionKind, completion_items, text_until_position};
    use crate::PositionEncoding;

    fn at_end(source: &str) -> Vec<CompletionItem> {
        let (line, column) = match source.rfind('\n') {
            Some(index) => (
                source[..index]
                    .bytes()
                    .filter(|byte| *byte == b'\n')
                    .count()
                    + 1,
                source.len() - index - 1,
            ),
            None => (0, source.len()),
        };
        completion_items(source, line, column, PositionEncoding::Utf8)
    }

    fn has(items: &[CompletionItem], label: &str) -> bool {
        items.iter().any(|item| item.label == label)
    }

    #[test]
    fn completes_style_and_shape_values() {
        let styles = completion_items("node.style.", 0, 11, PositionEncoding::Utf8);
        assert!(styles.iter().any(|item| item.label == "font-size"));
        assert!(styles.iter().all(|item| item.kind == CompletionKind::Style));

        let shapes = completion_items("node: {shape: }", 0, 14, PositionEncoding::Utf8);
        assert!(shapes.iter().any(|item| item.label == "rectangle"));
    }

    #[test]
    fn completion_positions_honor_utf16_columns() {
        let items = completion_items("😀.shape:", 0, 9, PositionEncoding::Utf16);
        assert!(items.iter().any(|item| item.label == "diamond"));

        assert_eq!(
            text_until_position("node: {shape: }".as_bytes(), 0, 14, true),
            b"node: {shape: "
        );
        let ascii_items = completion_items("node: {shape: }", 0, 14, PositionEncoding::Utf16);
        assert!(ascii_items.iter().any(|item| item.label == "rectangle"));
    }

    #[test]
    fn malformed_or_unknown_context_is_empty() {
        assert!(completion_items("node: [", 0, 7, PositionEncoding::Utf8).is_empty());
        assert!(completion_items("node: {unknown: }", 0, 17, PositionEncoding::Utf8).is_empty());
    }

    #[test]
    fn upstream_map_contexts_and_nested_arrowheads() {
        for (source, line, column, expected) in [
            ("a: {\n  3d:\n}\n", 1, 5, "true"),
            ("a.style: {\n  fill-pattern:\n}\n", 1, 15, "dots"),
            (
                "a -> b: { style.opacity: }",
                0,
                24,
                "(number between 0.0 and 1.0)",
            ),
            ("a -> b: { source-arrowhead.shape: }", 0, 33, "triangle"),
            (
                "a -> b: { source-arrowhead: { shape: } }",
                0,
                36,
                "triangle",
            ),
            ("a -> b: { icon.near: }", 0, 20, "outside-top-center"),
        ] {
            let items = completion_items(source, line, column, PositionEncoding::Utf8);
            assert!(
                items.iter().any(|item| item.label == expected),
                "{source:?} at {line}:{column} did not contain {expected:?}: {items:?}"
            );
        }
        assert!(
            completion_items(
                "a -> b: { source-arrowhead: }",
                0,
                27,
                PositionEncoding::Utf8
            )
            .is_empty()
        );
    }

    #[test]
    fn arrowhead_shape_details_match_upstream() {
        let items = completion_items(
            "a -> b: { source-arrowhead.shape: }",
            0,
            33,
            PositionEncoding::Utf8,
        );
        let triangle = items.iter().find(|item| item.label == "triangle").unwrap();
        assert_eq!(triangle.detail, "default");
        let cf_many = items.iter().find(|item| item.label == "cf-many").unwrap();
        assert_eq!(cf_many.detail, "crows foot many");
    }

    #[test]
    fn shape_completion_order_matches_v0101() {
        let labels = completion_items("a.shape:", 0, 8, PositionEncoding::Utf8)
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>();
        assert_eq!(labels, SHAPES_V0101);
        let legacy = completion_items("a.shape:", 0, 8, PositionEncoding::Utf8);
        let sequence = legacy
            .iter()
            .find(|item| item.label == "sequence_diagram")
            .unwrap();
        assert!(sequence.detail.contains("Deprecated"));
        assert!(!labels.iter().any(|label| *label == "actor"));
        assert!(!labels.iter().any(|label| *label == "edge-group"));
    }

    /// Ordinary `shape:` context. Sequence-only shapes appear only under a
    /// sequence ancestor; `getShapeCompletions` drops them here.
    const SHAPES_V0101: &[&str] = &[
        "rectangle",
        "square",
        "page",
        "parallelogram",
        "document",
        "cylinder",
        "queue",
        "package",
        "step",
        "callout",
        "stored-data",
        "person",
        "c4-person",
        "diamond",
        "oval",
        "circle",
        "hexagon",
        "cloud",
        "text",
        "code",
        "class",
        "sql-table",
        "image",
        "sequence_diagram",
        "sequence-diagram",
        "hierarchy",
    ];

    #[test]
    fn upstream_completion_context_matrix_has_the_same_boundaries() {
        let cases = [
            ("a.style.", 0, 8, "font-size"),
            ("a: {\n  style.\n}\n", 1, 8, "font-size"),
            (
                "classes: {\n  goal: {\n    shape:\n  }\n}\n",
                2,
                10,
                "rectangle",
            ),
            ("a: {\n\tstyle: {\n    3d:\n  }\n}\n", 2, 7, "true"),
            ("a.style: {\n  3d:\n}\n", 1, 5, "true"),
            ("a.style: {\n  fill-pattern:\n}\n", 1, 15, "dots"),
            (
                "a.style: {\n  opacity:\n}\n",
                1,
                10,
                "(number between 0.0 and 1.0)",
            ),
            ("a.width:", 0, 8, "(pixels)"),
            (
                "a\n\nlayers: {\n  hey: {\n    go: {\n      shape:\n    }\n  }\n}\n",
                5,
                12,
                "rectangle",
            ),
            ("a -> b: { style. }", 0, 16, "font-size"),
            (
                "a -> b: { style.opacity: }",
                0,
                24,
                "(number between 0.0 and 1.0)",
            ),
            ("a -> b: { style.fill-pattern: }", 0, 29, "dots"),
            ("a -> b: { style.text-transform: }", 0, 31, "uppercase"),
            ("a -> b: { style.shadow: }", 0, 23, "true"),
            ("a -> b: { label.near: }", 0, 21, "top-left"),
            ("a -> b: { direction: }", 0, 20, "up"),
            (
                "a -> b: { icon: }",
                0,
                15,
                "(URL, e.g. https://icons.d2lang.com/xyz.svg)",
            ),
            (
                "a.icon:",
                0,
                7,
                "(URL, e.g. https://icons.d2lang.com/xyz.svg)",
            ),
            ("a -> b: { icon.near: }", 0, 20, "outside-top-center"),
            ("a.icon.", 0, 7, "near"),
            ("a.label.", 0, 8, "near"),
            ("a -> b: { source-arrowhead. }", 0, 27, "shape"),
            ("(a -> b)[0].source-arrowhead.shape:", 0, 35, "triangle"),
            ("a -> b: { source-arrowhead.shape: }", 0, 33, "triangle"),
            (
                "a -> b: { source-arrowhead: { shape: } }",
                0,
                36,
                "triangle",
            ),
            ("a -> b: { width: }", 0, 16, "(pixels)"),
            ("a -> b: { height: }", 0, 17, "(pixels)"),
            ("a -> b: { tooltip: }", 0, 18, "(markdown)"),
            ("a.tooltip:", 0, 10, "(markdown)"),
            ("a.shape:", 0, 8, "rectangle"),
            ("a -> b: { shape: }", 0, 16, "rectangle"),
            ("a: {\n  shape:\n}\n", 1, 8, "rectangle"),
        ];
        for (source, line, column, expected) in cases {
            let items = completion_items(source, line, column, PositionEncoding::Utf8);
            assert!(
                items.iter().any(|item| item.label == expected),
                "{source:?} at {line}:{column} did not contain {expected:?}: {items:?}"
            );
        }

        for (source, line, column) in [
            ("a.style.stroke-width: 1", 0, 23),
            ("a.style:\n", 0, 8),
            ("a -> b: { source-arrowhead: }", 0, 27),
            ("a.icon: {\n  # here\n}", 1, 2),
        ] {
            assert!(
                completion_items(source, line, column, PositionEncoding::Utf8).is_empty(),
                "{source:?} at {line}:{column} unexpectedly returned completions"
            );
        }
    }

    #[test]
    fn sequence_shape_suggestions_follow_ancestor_declarations() {
        for (source, frame, group, actor) in [
            ("ordinary.shape:", false, false, false),
            ("s.shape: sequence_diagram\ns.a.shape:", false, false, false),
            ("s.shape: sequence-diagram\ns.a.shape:", true, true, false),
            (
                "s.shape: sequence-diagram\ns.a.note.shape:",
                false,
                false,
                true,
            ),
            (
                "s: {shape: sequence-diagram; svc: {shape: actor-group}}\ns.svc.user.shape:",
                false,
                true,
                false,
            ),
            (
                "shape: sequence-diagram\nf: {shape: edge-group {branched: true}}\nf.yes.shape:",
                false,
                false,
                false,
            ),
            (
                "shape: sequence-diagram\nf: {shape: edge-group {branched: true}}\nf.yes.child.shape:",
                true,
                true,
                false,
            ),
        ] {
            let items = at_end(source);
            let got = |label: &str| has(&items, label);
            assert_eq!(got("sequence_diagram"), got("sequence-diagram"), "{source}");
            if source == "ordinary.shape:" {
                assert!(got("sequence_diagram"), "{source}");
            }
            assert_eq!(got("edge-group"), frame, "{source}: {items:?}");
            assert_eq!(got("sequence-diagram-checkpoint"), frame, "{source}");
            assert_eq!(got("actor-group"), group, "{source}");
            assert_eq!(got("actor"), actor, "{source}");
            if got("sequence_diagram") {
                let legacy = items
                    .iter()
                    .find(|item| item.label == "sequence_diagram")
                    .unwrap();
                assert!(legacy.detail.contains("Deprecated"), "{source}");
            }
        }
    }

    #[test]
    fn connection_icon_completions_are_not_shape_icon_completions() {
        for (source, want, absent) in [
            ("a -> b: {icon.|}", "shape", "fill"),
            ("a -> b: {icon: { | }}", "shape", "fill"),
            ("(a -> b)[0].icon.style.|", "animated", "fill"),
            ("a -> b: {icon.shape: |}", "circle", "rectangle"),
            ("a -> b: {icon.near: |}", "outside-top-center", "top-left"),
            (
                "(a -> b)[0].icon: {near: |}",
                "center-center",
                "(object ID)",
            ),
            ("a -> b: {icon.style.animated: |}", "2/s", "circle"),
            ("a -> b: {icon: {style: {animated: |}}}", "200ms", "circle"),
            ("a -> b: {style.animated: |}", "true", "2/s"),
            ("a: {icon: {style: {animated: |}}}", "true", "2/s"),
            ("a.icon.near: |", "top-left", "circle"),
        ] {
            let at = source.find('|').unwrap();
            let src = source.replacen('|', "", 1);
            let items = completion_items(&src, 0, at, PositionEncoding::Utf8);
            assert!(has(&items, want), "{source:?} got {items:?}");
            assert!(!has(&items, absent), "{source:?} got {items:?}");
        }
    }

    #[test]
    fn annotation_ink_completions_reject_gradients() {
        for (source, gradient) in [
            ("annotation.style.stroke: |", false),
            ("x.annotation: note {style: {font-color: |}}", false),
            ("a -> b: {annotation.style.stroke: |}", false),
            ("(a -> b)[0].annotation.style.font-color: |", false),
            ("\"annotation\".style.stroke: |", true),
            ("x.style: {font-color: |}", true),
        ] {
            let at = source.find('|').unwrap();
            let src = source.replacen('|', "", 1);
            let items = completion_items(&src, 0, at, PositionEncoding::Utf8);
            assert_eq!(items.len(), 1, "{source:?}: {items:?}");
            assert_eq!(
                items[0].label.contains("gradient"),
                gradient,
                "{source:?}: {items:?}"
            );
            assert_eq!(
                items[0].detail.contains("linear-gradient"),
                gradient,
                "{source:?}"
            );
        }
    }

    #[test]
    fn image_sql_and_frame_caption_completions_follow_declared_shape() {
        let image = at_end("a.shape: image\na.shape.");
        assert!(has(&image, "src") && has(&image, "fit") && has(&image, "position"));
        let fit = at_end("a.shape: image\na.shape.fit: ");
        assert!(has(&fit, "contain") && has(&fit, "scale-down"));
        let sql = at_end("t.shape: sql_table\nt.shape.");
        assert!(has(&sql, "primary-key"));
        assert!(!has(&at_end("a.shape: rectangle\na.shape."), "branched"));
        assert!(at_end("vars.shape.fit: ").is_empty());
        assert!(at_end("a -> b: { shape. }").is_empty());
        let caption = at_end("result: {shape: edge-group}\nresult.label.");
        assert!(has(&caption, "near") && has(&caption, "style.fill"));
        let paint = at_end("result.shape: edge-group\nresult.label.style.");
        assert_eq!(paint.len(), 1);
        assert_eq!(paint[0].label, "fill");
        assert_eq!(paint[0].detail, "frame caption background");
        assert!(at_end("result.shape: rectangle\nresult.label.style.").is_empty());
        let ordinary = at_end("result.shape: rectangle\nresult.label.");
        assert!(has(&ordinary, "near") && !has(&ordinary, "style.fill"));
    }

    #[test]
    fn color_placeholders_name_gradients() {
        let items = completion_items("a.style.font-color:", 0, 19, PositionEncoding::Utf8);
        assert!(items.iter().any(|item| {
            item.label.contains("gradient") && item.detail.contains("linear-gradient")
        }));
    }
}
