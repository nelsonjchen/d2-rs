//! d2lib `compileBoard` board continuations (d2lib/d2.go:256-263): after a
//! step or scenario board is laid out with TALA, relate it to the board it
//! follows (`d2talalayout.ContinueBoard`).
//!
//! Predecessors follow d2lib's traversal: a scenario and the first step follow
//! their parent board, a later step follows the previous step, and layers
//! have none. The predecessor is the already continued board.

use d2_rs_core::{Graph, NodeId, ShapeKind, SourceNodeStyle};
use d2_rs_tala::board_continuity::{ContinuityBoard, ContinuityObject};
use std::collections::BTreeMap;

/// The target path of the board `current` follows, `""` for the root.
pub(crate) fn predecessor_target(
    targets: &[(String, d2_rs_core::ir::NodeId)],
    current: d2_rs_core::ir::NodeId,
) -> Option<String> {
    let path = &targets.iter().find(|(_, node)| *node == current)?.0;
    let (parent, kind, _) = split_board_path(path)?;
    match kind {
        "scenarios" => Some(parent.to_owned()),
        "steps" => {
            let siblings = targets
                .iter()
                .map(|(candidate, _)| candidate)
                .filter(|candidate| {
                    split_board_path(candidate)
                        .is_some_and(|(owner, kind, _)| owner == parent && kind == "steps")
                })
                .collect::<Vec<_>>();
            let index = siblings.iter().position(|candidate| *candidate == path)?;
            Some(if index == 0 {
                parent.to_owned()
            } else {
                siblings[index - 1].clone()
            })
        }
        _ => None,
    }
}

/// `parent.kind.name` (or `kind.name` under the root), splitting on dots
/// outside quotes.
fn split_board_path(path: &str) -> Option<(&str, &str, &str)> {
    let dots = unquoted_dots(path);
    let (&last, rest) = dots.split_last()?;
    let kind_start = rest.last().map_or(0, |dot| dot + 1);
    let parent = rest.last().map_or("", |dot| &path[..*dot]);
    Some((parent, &path[kind_start..last], &path[last + 1..]))
}

fn unquoted_dots(path: &str) -> Vec<usize> {
    let mut dots = Vec::new();
    let mut quote = None;
    let mut escaped = false;
    for (index, ch) in path.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match (quote, ch) {
            (_, '\\') => escaped = true,
            (None, '"' | '\'') => quote = Some(ch),
            (Some(open), _) if ch == open => quote = None,
            (None, '.') => dots.push(index),
            _ => {}
        }
    }
    dots
}

/// d2 `color.ParseRGBA` alpha for the paints that can be transparent.
fn paint_alpha(value: &str) -> u8 {
    let value = value.trim().to_ascii_lowercase();
    if value == "transparent" {
        return 0;
    }
    if let Some(hex) = value.strip_prefix('#') {
        return match hex.len() {
            4 => u8::from_str_radix(&hex[3..4], 16).map_or(255, |a| a * 17),
            8 => u8::from_str_radix(&hex[6..8], 16).unwrap_or(255),
            _ => 255,
        };
    }
    if let Some(body) = value
        .strip_prefix("rgba(")
        .and_then(|rest| rest.strip_suffix(')'))
        && let Some(alpha) = body.split(',').nth(3)
    {
        let alpha = alpha.trim();
        let fraction = alpha
            .strip_suffix('%')
            .and_then(|percent| percent.parse::<f64>().ok().map(|p| p / 100.0))
            .or_else(|| alpha.parse::<f64>().ok());
        if let Some(fraction) = fraction {
            return (fraction.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
    255
}

/// `paintAlphaRange`: the most opaque part of a paint. Gradients are taken
/// as painted.
fn paint_visible(paint: Option<&String>) -> bool {
    paint.is_none_or(|paint| paint.contains("gradient(") || paint_alpha(paint) != 0)
}

/// `continuityHidden`.
fn hidden(opacity: Option<&String>) -> bool {
    opacity.is_some_and(|value| {
        value
            .trim()
            .parse::<f64>()
            .map_or(true, |value| value <= 0.0)
    })
}

/// `unpaintedBody`. Theme fill patterns (`ContainerDots`, `AllPaper`) are not
/// consulted.
fn unpainted_body(style: &SourceNodeStyle) -> bool {
    let invisible_outline = style
        .stroke_width
        .as_deref()
        .and_then(|width| width.trim().parse::<i64>().ok())
        .is_some_and(|width| width <= 0)
        || !paint_visible(style.stroke.as_ref());
    let fill_pattern = style
        .fill_pattern
        .as_deref()
        .is_some_and(|pattern| !pattern.is_empty() && !pattern.eq_ignore_ascii_case("none"));
    !paint_visible(style.fill.as_ref()) && invisible_outline && !fill_pattern
}

fn local_id(abs_id: &str) -> &str {
    unquoted_dots(abs_id)
        .last()
        .map_or(abs_id, |dot| &abs_id[dot + 1..])
}

/// Describe a laid-out board for `ContinueBoard`.
pub(crate) fn continuity_board(
    graph: &Graph,
    result: &d2_rs_tala::LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
) -> ContinuityBoard {
    let default_style = SourceNodeStyle::default();
    let root_alignable = graph.legend.is_none()
        && !graph.root_sequence_diagram
        && graph.root_grid_rows.is_none()
        && graph.root_grid_columns.is_none()
        && graph.root_object.as_ref().is_none_or(|root| {
            root.locked_position.is_none()
                && root.d2_near_key.is_none()
                && root.canvas_position.is_none()
                && root.declared_size.is_none()
        });
    let parents = graph
        .nodes()
        .filter_map(|(_, node)| node.parent)
        .collect::<std::collections::BTreeSet<_>>();
    let objects = graph
        .nodes()
        .map(|(id, node)| {
            let style = styles.get(&id).unwrap_or(&default_style);
            let label = labels.get(&id).cloned().unwrap_or_default();
            let plain_text = node.shape == ShapeKind::Text && style.language.is_none();
            let visible = !hidden(style.opacity.as_ref())
                && (node.has_icon
                    || !plain_text && !unpainted_body(style)
                    || paint_visible(style.font_color.as_ref()) && !label.trim().is_empty());
            ContinuityObject {
                node: id,
                abs_id: node.external_id.clone(),
                id: local_id(&node.external_id).to_owned(),
                label,
                shape: format!("{:?}", node.shape),
                is_container: parents.contains(&id),
                visible,
                alignable: node.locked_position.is_none()
                    && node.constrained_x.is_none()
                    && node.constrained_y.is_none()
                    && node.d2_near_key.is_none()
                    && node.near.is_none()
                    && node.canvas_position.is_none()
                    && node.grid_rows.is_none()
                    && node.grid_columns.is_none()
                    && !graph.is_sequence_diagram(id),
                sql_columns: (node.shape == ShapeKind::SqlTable).then(|| {
                    style
                        .table_target_columns
                        .iter()
                        .map(|column| (format!("{column:?}"), i64::from(column.name.label_width)))
                        .collect()
                }),
            }
        })
        .collect();
    ContinuityBoard {
        root_alignable,
        direction: format!("{:?}", graph.direction),
        tala_seeds: graph
            .tala_seed_data
            .as_ref()
            .map(|seeds| format!("{seeds:?}")),
        objects,
        // TALA consumes step-sequence edges; Go removes them from Graph.Edges.
        edges: graph
            .edges()
            .map(|(id, _)| id)
            .filter(|id| !result.removed_edges.contains(id))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_paths_split_outside_quotes() {
        assert_eq!(split_board_path("steps.s0"), Some(("", "steps", "s0")));
        assert_eq!(
            split_board_path("layers.l.steps.\"a.b\""),
            Some(("layers.l", "steps", "\"a.b\""))
        );
        assert_eq!(split_board_path("root"), None);
    }

    #[test]
    fn paints_report_transparency() {
        for (paint, alpha) in [
            ("transparent", 0),
            ("#00000000", 0),
            ("#0000", 0),
            ("rgba(1, 2, 3, 0)", 0),
            ("rgba(1, 2, 3, 0.5)", 128),
            ("red", 255),
        ] {
            assert_eq!(paint_alpha(paint), alpha, "{paint}");
        }
    }
}
