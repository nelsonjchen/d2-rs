// SPDX-License-Identifier: MPL-2.0
//! Syntax navigation and keyword documentation from D2 v0.10.1
//! d2lsp/lspserver/{analysis,hover,keyworddocs}.go.

use super::{Position, lsp_range};
use d2_rs_core::ast::{Child, Map, Node, Range, Scalar, keywords};
use d2_rs_core::ir::go_lowercase_text;
use serde_json::{Value, json};

fn contains(range: Range, pos: Position) -> bool {
    let here = (pos.line, pos.character);
    (range.start.line, range.start.column) <= here && here <= (range.end.line, range.end.column)
}

/// Follow the first containing child at each level, including both range endpoints.
pub(super) fn nodes_at(root: &Map, pos: Position) -> impl Iterator<Item = (bool, Child)> {
    let child_at = move |parent: &dyn Node| {
        parent
            .children()
            .into_iter()
            .find(|child| contains(child.range(), pos))
    };
    let first = contains(root.range(), pos)
        .then(|| child_at(root))
        .flatten();
    std::iter::successors(first.map(|child| (false, child)), move |(_, parent)| {
        child_at(parent).map(|child| (matches!(parent, Child::KeyPath(_)), child))
    })
}

pub(super) fn keyword_hover(root: &Map, pos: Position, markdown: bool) -> Option<Value> {
    let chain: Vec<Child> = nodes_at(root, pos).map(|(_, child)| child).collect();
    let Some(Child::Unquoted(word)) = chain.last().cloned() else {
        return None;
    };
    let parent_is_key_path =
        chain.len() >= 2 && matches!(chain[chain.len() - 2], Child::KeyPath(_));
    if !parent_is_key_path {
        return None;
    }
    let word_ref = word.read();
    let name = go_lowercase_text(&word_ref.scalar_string());
    let range = word_ref.range.clone();
    drop(word_ref);
    if let Some((group, text)) = keyword_doc(&name) {
        let text = if (name == "stroke" || name == "font-color")
            && annotation_ink_scope(&chain) == format!("annotation.style.{name}")
        {
            "Annotation ink color. Use a CSS color name or a quoted hex code."
        } else {
            text
        };
        return Some(hover_contents(&name, group, text, range, markdown));
    }
    if let Some(option) = shape_option_name(&chain, &word) {
        let (group, text) = shape_option_doc(&option)?;
        return Some(hover_contents(
            &format!("shape.{option}"),
            group,
            text,
            range,
            markdown,
        ));
    }
    None
}

fn hover_contents(name: &str, group: &str, text: &str, range: Range, markdown: bool) -> Value {
    let (kind, name) = if markdown {
        ("markdown", format!("**{name}**"))
    } else {
        ("plaintext", name.to_string())
    };
    json!({
        "contents": { "kind": kind, "value": format!("{name} ({group})\n\n{text}") },
        "range": lsp_range(range.start, range.end),
    })
}

fn keyword_doc(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "label" => (
            "attribute",
            "Text shown on the shape or connection. Also holds `label.near` to position it.",
        ),
        "shape" => (
            "attribute",
            "What the node looks like, such as `cylinder`, `person`, `queue`, `image`, `sql-table`, `class` or `sequence-diagram`. The deprecated `sequence_diagram` selects legacy sequence rules until D2 1.0. Default `rectangle`. Some shapes accept nested options: `image` accepts `shape.src`, `shape.fit`, and `shape.position`; `sql-table` accepts `shape.primary-key`; `sequence-diagram` accepts `shape.numbered` and `shape.mirrored`; `edge-group` accepts `shape.branched`.",
        ),
        "icon" => (
            "attribute",
            "URL or local path of an image on a shape or connection. Use `icon.near` to position it. On a connection, `icon.shape` accepts `circle`, `square`, `triangle`, or `diamond`. Use `icon.style.animated` to send icons along its route.",
        ),
        "style" => (
            "attribute",
            "Holds style keywords such as `fill`, `stroke`, `opacity` and `font-size`.",
        ),
        "class" => (
            "attribute",
            "Name of a class from `classes` to apply, or an array of names.",
        ),
        "classes" => (
            "board",
            "Map of reusable sets of attributes. Apply one with `class`.",
        ),
        "vars" => (
            "board",
            "Map of variables. Use one with `${name}`. Also holds `d2-config`.",
        ),
        "link" => (
            "attribute",
            "URL, relative file path, or board path to open when clicked. Use `_.steps.name` for a sibling step, `steps.name` for a child step, and `./name` for an extensionless file.",
        ),
        "tooltip" => ("attribute", "Text shown on hover."),
        "near" => (
            "attribute",
            "Position: a constant such as `top-center` on a top-level shape, or another shape's name.",
        ),
        "width" => ("attribute", "Width in pixels. Integer."),
        "height" => ("attribute", "Height in pixels. Integer."),
        "top" => (
            "attribute",
            "Fixed distance from the top in pixels. Supported by the TALA layout engine.",
        ),
        "left" => (
            "attribute",
            "Fixed distance from the left in pixels. Supported by the TALA layout engine.",
        ),
        "direction" => (
            "attribute",
            "Flow of the layout: `up`, `down`, `right` or `left`.",
        ),
        "constraint" => (
            "attribute",
            "Constraint on an `sql-table` column, such as `primary-key`, `foreign-key` or `unique`.",
        ),
        "grid-rows" => ("attribute", "Number of rows. Makes the container a grid."),
        "grid-columns" => (
            "attribute",
            "Number of columns. Makes the container a grid.",
        ),
        "grid-gap" => ("attribute", "Gap between grid cells in pixels."),
        "vertical-gap" => ("attribute", "Vertical gap between grid cells in pixels."),
        "horizontal-gap" => ("attribute", "Horizontal gap between grid cells in pixels."),
        "source-arrowhead" => (
            "connection",
            "Label and shape of the arrowhead at the source end.",
        ),
        "target-arrowhead" => (
            "connection",
            "Label and shape of the arrowhead at the target end.",
        ),
        "elk-layer-constraint" => (
            "attribute",
            "Places the shape in the first or last layer when using the ELK layout engine.",
        ),
        "layers" => (
            "board",
            "Boards that start empty. Open one with `link: layers.name`.",
        ),
        "scenarios" => (
            "board",
            "Boards that start as a copy of the board they are declared in.",
        ),
        "steps" => (
            "board",
            "Boards where each starts as a copy of the previous step.",
        ),
        "opacity" => ("style", "Transparency. Number from 0 to 1."),
        "stroke" => (
            "style",
            "Line or border color. Use a CSS color name, a quoted hex code, or a gradient.",
        ),
        "fill" => (
            "style",
            "Background color: a CSS color name, a quoted hex code, or a gradient.",
        ),
        "fill-pattern" => (
            "style",
            "Background pattern: `none`, `dots`, `lines`, `grain` or `paper`.",
        ),
        "stroke-width" => ("style", "Line width. Integer from 0 to 15."),
        "stroke-dash" => ("style", "Dash length. Integer from 0 to 10. 0 is solid."),
        "border-radius" => ("style", "Corner rounding. Integer, 0 or greater."),
        "font" => ("style", "Font family. `mono` for monospace."),
        "font-size" => ("style", "Text size. Integer from 8 to 100."),
        "font-color" => (
            "style",
            "Text color. Use a CSS color name, a quoted hex code, or a gradient.",
        ),
        "bold" => ("style", "`true` or `false`."),
        "italic" => ("style", "`true` or `false`."),
        "underline" => ("style", "`true` or `false`."),
        "text-transform" => ("style", "`none`, `uppercase`, `lowercase` or `capitalize`."),
        "shadow" => ("style", "Drop shadow. `true` or `false`. Shapes only."),
        "multiple" => (
            "style",
            "Draws the shape as a stack. `true` or `false`. Shapes only.",
        ),
        "double-border" => ("style", "`true` or `false`. Rectangles and ovals."),
        "3d" => ("style", "`true` or `false`. Rectangles and squares."),
        "animated" => (
            "style",
            "`style.animated: true` makes a shape float or animates the dashes on a connection. Use `icon.style.animated: true` to loop one icon, `2/s` to launch two per second, `0/s` to stop launching, or `200ms` to loop one icon every 200 milliseconds.",
        ),
        "filled" => (
            "style",
            "Fills the arrowhead. `true` or `false`. Arrowheads only.",
        ),
        "annotation" => (
            "attribute",
            "A mark and a Markdown note drawn over the shape or connection for this board only. On a board's root it is the caption. Also holds `annotation.shape` (`circle`, `box`, `underline`, `brace`, `cross`, `highlight`, `arrow`, `lasso`, or `trace` on a connection), `annotation.near`, `annotation.style.stroke`, the color of the pen, and `annotation.style.font-color`, the color of the text alone.",
        ),
        _ => return None,
    })
}

/// `d2ast.Keyword`, plus `annotation`, which v0.10.1 reserves and this tree's
/// compiler keyword table does not yet.
fn lsp_keyword(unquoted: bool, text: &str) -> String {
    if !unquoted {
        return String::new();
    }
    let lower = go_lowercase_text(text);
    if keywords::is_reserved_keyword(&lower) || lower == "annotation" {
        lower
    } else {
        String::new()
    }
}

/// Walk the node chain the way Go's hover walks `nodes` for AnnotationStylePath.
fn annotation_ink_scope(chain: &[Child]) -> String {
    let mut scope = String::new();
    for child in chain {
        let Child::Key(key) = child else {
            continue;
        };
        let key = key.read();
        let path = if key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) {
            key.edge_key.clone()
        } else {
            key.key.clone()
        };
        let Some(path) = path else {
            scope.clear();
            continue;
        };
        let path = path.read();
        let Some(parts) = &path.path else {
            scope.clear();
            continue;
        };
        for slot in parts.iter() {
            let boxed = slot.read();
            let Some(string) = boxed.as_ref() else {
                scope.clear();
                continue;
            };
            let string = string.read();
            let word = lsp_keyword(string.unquoted_string.is_some(), &string.scalar_string());
            scope = match (scope.as_str(), word.as_str()) {
                (_, "annotation") => "annotation".into(),
                ("annotation", "style") => "annotation.style".into(),
                ("annotation.style", "stroke" | "font-color") => format!("annotation.style.{word}"),
                _ => String::new(),
            };
        }
    }
    scope
}

fn shape_option_doc(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match name {
        "src" => (
            "shape option",
            "Image URL or file path for `shape: image`. Takes precedence over `icon`.",
        ),
        "fit" => (
            "shape option",
            "How an image shape fits its box: `contain` (default), `cover`, `fill`, `none`, or `scale-down`.",
        ),
        "position" => (
            "shape option",
            "Anchor position for a fitted `image` shape: `center` (default), `top-left`, `top-center`, `top-right`, `center-left`, `center-center`, `center-right`, `bottom-left`, `bottom-center`, or `bottom-right`.",
        ),
        "primary-key" => (
            "shape option",
            "Composite primary key for `shape: sql-table`: an array of at least two column names, such as `[tenant_id; project_id]`, or `[]` to clear an inherited key.",
        ),
        "numbered" => (
            "shape option",
            "Number sequence messages on `shape: sequence-diagram`. `true` or `false`.",
        ),
        "mirrored" => (
            "shape option",
            "Repeat actors at the bottom of `shape: sequence-diagram`. `true` or `false`.",
        ),
        "branched" => (
            "shape option",
            "Divide a sequence `edge-group` into named branches. `true` or `false`.",
        ),
        _ => return None,
    })
}

/// Go's shapeOptionHoverDoc. The hovered word is the option; the path before
/// it must end in `shape` and must not sit under `vars` or another holder.
fn shape_option_name(
    chain: &[Child],
    word: &d2_rs_core::ast::Shared<d2_rs_core::ast::UnquotedString>,
) -> Option<String> {
    let option = go_lowercase_text(&word.read().scalar_string());
    shape_option_doc(&option)?;
    let mut segments: Vec<(bool, String)> = Vec::new();
    let mut found = false;
    for child in chain {
        let Child::Key(key) = child else {
            continue;
        };
        let key = key.read();
        if key.edges.as_ref().is_some_and(|edges| !edges.is_empty()) || key.key.is_none() {
            return None;
        }
        let key_path = key.key.as_ref().unwrap();
        let matches_parent = matches!(
            &chain[chain.len() - 2],
            Child::KeyPath(parent) if key_path.ptr_eq(parent)
        );
        let path = key_path.read();
        let parts = path.path.as_ref()?;
        if matches_parent {
            let mut saw_word = false;
            for slot in parts.iter() {
                let boxed = slot.read();
                let Some(string) = boxed.as_ref() else {
                    return None;
                };
                let string = string.read();
                if string
                    .unquoted_string
                    .as_ref()
                    .is_some_and(|inner| inner.ptr_eq(word))
                {
                    saw_word = true;
                    break;
                }
                segments.push((string.unquoted_string.is_some(), string.scalar_string()));
            }
            if !saw_word {
                return None;
            }
            found = true;
            break;
        }
        for slot in parts.iter() {
            let boxed = slot.read();
            let Some(string) = boxed.as_ref() else {
                return None;
            };
            let string = string.read();
            segments.push((string.unquoted_string.is_some(), string.scalar_string()));
        }
    }
    if !found || segments.is_empty() {
        return None;
    }
    let (last_unquoted, last_text) = segments.last().unwrap();
    if lsp_keyword(*last_unquoted, last_text) != "shape" {
        return None;
    }
    if segments
        .iter()
        .any(|(unquoted, text)| lsp_keyword(*unquoted, text) == "vars")
    {
        return None;
    }
    if segments.len() >= 2 {
        let (unquoted, text) = &segments[segments.len() - 2];
        if matches!(
            lsp_keyword(*unquoted, text).as_str(),
            "annotation" | "icon" | "source-arrowhead" | "target-arrowhead"
        ) {
            return None;
        }
    }
    Some(option)
}

#[cfg(test)]
mod tests {
    use super::{Position, keyword_hover};
    use d2_rs_language::parse;

    fn hover_text(source: &str, needle: &str) -> Option<String> {
        let index = source.find(needle).expect("needle");
        let line = source[..index]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count() as i64;
        let column = source[..index]
            .rfind('\n')
            .map(|newline| index - newline - 1)
            .unwrap_or(index) as i64;
        let parsed = parse("", source.as_bytes(), None);
        keyword_hover(
            &parsed.map,
            Position {
                line,
                character: column,
            },
            false,
        )
        .map(|value| value["contents"]["value"].as_str().unwrap().to_string())
    }

    #[test]
    fn shape_option_hover_names_the_declared_shape_field() {
        for (source, needle, title) in [
            ("a.shape: image {\n  src: x\n}\n", "src", "shape.src"),
            ("x.shape: image\nx.shape.src: ./a.png\n", "src", "shape.src"),
            (
                "classes.thumb: {shape: image {FIT: contain}}\n",
                "FIT",
                "shape.fit",
            ),
            (
                "shape: sequence-diagram {numbered: true}\n",
                "numbered",
                "shape.numbered",
            ),
        ] {
            let text = hover_text(source, needle).unwrap_or_else(|| panic!("{source}"));
            assert!(
                text.starts_with(&format!("{title} (shape option)")),
                "{source}: {text}"
            );
        }
        for (source, needle) in [
            ("x: {src: hello}\n", "src"),
            ("vars: {shape: {src: 1}}\n", "src"),
            ("x.annotation.shape.fit: cover\n", "fit"),
            ("a -> b: {shape.fit: cover}\n", "fit"),
        ] {
            let text = hover_text(source, needle);
            assert!(
                text.as_ref()
                    .is_none_or(|value| !value.contains("(shape option)")),
                "{source}: {text:?}"
            );
        }
    }

    #[test]
    fn annotation_ink_overrides_the_style_stroke_doc() {
        let source = "x: {\n  annotation: note {\n    style.stroke: red\n  }\n}\n";
        let text = hover_text(source, "stroke").unwrap();
        assert!(text.contains("Annotation ink color"), "{text}");
        assert!(!text.contains("Line or border color"));
        let quoted = hover_text("\"annotation\".style.stroke: red\n", "stroke").unwrap();
        assert!(quoted.contains("Line or border color"), "{quoted}");
    }

    #[test]
    fn ordinary_stroke_keeps_the_style_doc() {
        let text = hover_text("x.style.stroke: red\n", "stroke").unwrap();
        assert!(text.contains("Line or border color"), "{text}");
    }
}
