//! Describe a laid-out D2 board for [`super::continue_board`], shared by the
//! CLI and the WASM SDK, which both port d2lib `compileBoard` board
//! continuations (d2lib/d2.go:256-263): after a
//! step or scenario board is laid out with TALA, relate it to the board it
//! follows (`d2talalayout.ContinueBoard`).
//!
//! Predecessors follow d2lib's traversal: a scenario and the first step follow
//! their parent board, a later step follows the previous step, and layers
//! have none. The predecessor is the already continued board.

use super::{ContinuityBoard, ContinuityEdge, ContinuityObject};
use d2_rs_core::{Direction, Graph, LabelPosition, NodeId, ShapeKind, SourceNodeStyle};
use std::collections::BTreeMap;

/// The target path of the board `current` follows, `""` for the root.
pub fn predecessor_target(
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

/// `unpaintedBody`. `themed` is the theme branch of `hasFillPattern`, which
/// applies only without an authored `style.fill-pattern`.
fn unpainted_body(style: &SourceNodeStyle, themed: bool) -> bool {
    if themed && style.fill_pattern.is_none() {
        return false;
    }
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

/// `Edge.AbsID()`: the common scope of both endpoints, then
/// `(src arrow dst)[index]`.
fn edge_abs_id(source: &str, target: &str, arrow: &str, index: usize) -> String {
    let split = |path: &str| {
        let mut parts = Vec::new();
        let mut start = 0;
        for dot in unquoted_dots(path) {
            parts.push(path[start..dot].to_owned());
            start = dot + 1;
        }
        parts.push(path[start..].to_owned());
        parts
    };
    let (source, target) = (split(source), split(target));
    let mut common = 0;
    while source.len() - common > 1
        && target.len() - common > 1
        && source[common].to_lowercase() == target[common].to_lowercase()
    {
        common += 1;
    }
    let mut id = String::new();
    for part in &source[..common] {
        id.push_str(part);
        id.push('.');
    }
    id.push('(');
    id.push_str(&source[common..].join("."));
    id.push(' ');
    id.push_str(arrow);
    id.push(' ');
    id.push_str(&target[common..].join("."));
    id.push_str(&format!(")[{index}]"));
    id
}

fn set(value: Option<&String>) -> bool {
    value.is_some()
}

fn source_root_attributes(graph: &Graph) -> Option<&serde_json::Value> {
    graph.source_root.as_ref()?.get("attributes")
}

/// The D2 attribute part of `groupBoardSupported` (board_groups.go) with
/// `supportsRefinementStyles` (selected_routes.go).
fn group_styles_supported(
    graph: &Graph,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    parents: &std::collections::BTreeSet<NodeId>,
) -> bool {
    if source_root_attributes(graph)
        .and_then(|attrs| attrs["shape"]["value"].as_str())
        .is_some_and(|shape| !matches!(shape, "" | "rectangle"))
        || graph
            .root_object
            .as_ref()
            .is_some_and(|root| root.shape != ShapeKind::Rectangle)
    {
        return false;
    }
    let default_style = SourceNodeStyle::default();
    for (id, node) in graph.nodes() {
        let style = styles.get(&id).unwrap_or(&default_style);
        let container = parents.contains(&id);
        // The source adapter lowers an authored D2 square to RealSquare.
        let square = matches!(node.shape, ShapeKind::Square | ShapeKind::RealSquare);
        if node.shape != ShapeKind::Rectangle && !square
            || node.direction.is_some()
            || style.language.is_some()
            || style.markdown
            || hidden(style.opacity.as_ref())
            || container && (node.fixed_width || node.fixed_height || square)
            || node.has_icon
            || set(style.link.as_ref())
            || set(style.tooltip.as_ref())
            || set(style.border_radius.as_ref())
            || set(style.double_border.as_ref())
            || set(style.stroke_width.as_ref())
            || set(style.shadow.as_ref())
            || set(style.three_dee.as_ref())
            || set(style.multiple.as_ref())
        {
            return false;
        }
    }
    graph.edges().all(|(id, _)| {
        let edge_style = graph.edge_style(id);
        let declarations = graph.edge_arrowhead_declarations(id);
        graph
            .edge_label(id)
            .is_none_or(|label| label.text.is_empty())
            && !graph.edge_is_curve(id)
            && declarations.source.is_none()
            && declarations.target.is_none()
            && !hidden(edge_style.opacity.as_ref())
            && graph.edge_icon(id).is_none()
            && graph.edge_tooltip(id).is_none()
            && graph.edge_link(id).is_none()
            && !graph
                .d2_edge_validation(id)
                .is_some_and(|edge| edge.attributes.style.contains_key("shadow"))
            && edge_style.border_radius.is_none()
            && edge_style
                .stroke_width
                .as_deref()
                .is_none_or(|width| width == "2")
    })
}

/// Describe a laid-out board for `ContinueBoard`.
pub fn continuity_board(
    graph: &Graph,
    result: &crate::LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
) -> ContinuityBoard {
    let default_style = SourceNodeStyle::default();
    let root_alignable = graph.legend.is_none()
        && !graph.root_sequence_diagram
        && graph.root_grid_rows.is_none()
        && graph.root_grid_columns.is_none()
        && !source_root_attributes(graph)
            .is_some_and(|attrs| !attrs["width"].is_null() || !attrs["height"].is_null())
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
    let index_of = graph
        .nodes()
        .enumerate()
        .map(|(index, (id, _))| (id, index))
        .collect::<BTreeMap<_, _>>();
    let fill_patterns = crate::theme_rules::ThemeFillPatterns::of(graph);
    let objects = graph
        .nodes()
        .map(|(id, node)| {
            let style = styles.get(&id).unwrap_or(&default_style);
            let label = labels.get(&id).cloned().unwrap_or_default();
            let plain_text = node.shape == ShapeKind::Text && style.language.is_none();
            // Source lowering already evaluates gradient stops and stroke
            // width tween offsets for the adapter's unpaintedBody rule.
            let body_unpainted = || {
                node.d2_tala_attributes.as_ref().map_or_else(
                    || {
                        unpainted_body(
                            style,
                            fill_patterns.as_ref().is_some_and(|p| p.patterns(id)),
                        )
                    },
                    |attrs| crate::theme_rules::unpainted_body(attrs, fill_patterns.as_ref(), id),
                )
            };
            let visible = !hidden(style.opacity.as_ref())
                && (node.has_icon
                    || !plain_text && !body_unpainted()
                    || paint_visible(style.font_color.as_ref()) && !label.trim().is_empty());
            let state = result.node_labels.get(&id);
            let label_size = state
                .and_then(|state| state.size)
                .or(node.label_size)
                .map_or((0, 0), |size| (size.width as i64, size.height as i64));
            let label_position = state.map_or(node.label_position, |state| state.position);
            ContinuityObject {
                node: id,
                abs_id: node.external_id.clone(),
                id: local_id(&node.external_id).to_owned(),
                label: label.clone(),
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
                parent: node
                    .parent
                    .and_then(|parent| index_of.get(&parent).copied()),
                label_size,
                // TALA commits a label position for every labelled object.
                label_position: (!label.is_empty() && label_position != LabelPosition::Unset)
                    .then_some(label_position),
                icon_position: if node.has_icon {
                    state
                        .and_then(|state| state.icon_position)
                        .or(node.icon_position)
                } else {
                    None
                },
            }
        })
        .collect::<Vec<_>>();
    // TALA consumes step-sequence edges; Go removes them from Graph.Edges.
    let edges = graph
        .edges()
        .filter(|(id, _)| !result.removed_edges.contains(id))
        .map(|(id, edge)| {
            let arrows = graph.edge_arrows(id);
            let arrow = match (arrows.source, arrows.target) {
                (true, true) => "<->",
                (true, false) => "<-",
                (false, true) => "->",
                (false, false) => "--",
            };
            let index = graph.edge_index(id).unwrap_or(0);
            let endpoint = |node: NodeId| graph.node(node).map_or("", |n| n.external_id.as_str());
            ContinuityEdge {
                id,
                abs_id: edge_abs_id(endpoint(edge.source), endpoint(edge.target), arrow, index),
                source: index_of.get(&edge.source).copied().unwrap_or(0),
                target: index_of.get(&edge.target).copied().unwrap_or(0),
                source_arrow: arrows.source,
                target_arrow: arrows.target,
                index: index as i64,
            }
        })
        .collect();
    let group_supported = group_styles_supported(graph, styles, &parents);
    ContinuityBoard {
        root_alignable,
        // Go compares the authored root direction string.
        direction: match graph.explicit_direction {
            None => String::new(),
            Some(Direction::Up) => "up".into(),
            Some(Direction::Down) => "down".into(),
            Some(Direction::Left) => "left".into(),
            Some(Direction::Right) => "right".into(),
        },
        tala_seeds: graph
            .tala_seed_data
            .as_ref()
            .map(|seeds| format!("{seeds:?}")),
        group_supported,
        leaf_supported: group_supported
            && graph
                .edges()
                .all(|(id, _)| paint_visible(graph.edge_style(id).stroke.as_ref())),
        objects,
        edges,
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
    fn edge_ids_strip_the_common_scope() {
        assert_eq!(edge_abs_id("a", "b", "->", 0), "(a -> b)[0]");
        assert_eq!(edge_abs_id("c.a", "c.b", "--", 1), "c.(a -- b)[1]");
        assert_eq!(edge_abs_id("c.a", "d.e", "->", 0), "(c.a -> d.e)[0]");
        assert_eq!(edge_abs_id("c", "c.a", "<-", 0), "(c <- c.a)[0]");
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

    #[test]
    fn authored_squares_allow_continuity_as_leaves_only() {
        let mut graph = Graph::default();
        let size = crate::Size {
            width: 66.0,
            height: 66.0,
        };
        let mut square = crate::Node::new("square", size);
        square.shape = ShapeKind::RealSquare;
        let square_id = graph.add_node(square);
        let styles = BTreeMap::new();
        assert!(group_styles_supported(&graph, &styles, &Default::default()));

        let mut child = crate::Node::new("square.child", size);
        child.parent = Some(square_id);
        graph.add_node(child);
        assert!(!group_styles_supported(
            &graph,
            &styles,
            &[square_id].into()
        ));
    }

    #[test]
    fn anchor_visibility_uses_projected_gradient_alpha() {
        let mut graph = Graph::default();
        let mut node = crate::Node::new("anchor", crate::Size::default());
        node.d2_tala_attributes = Some(crate::D2TalaObjectAttributes {
            unpainted_body: true,
            ..Default::default()
        });
        let id = graph.add_node(node);
        let styles = BTreeMap::from([(
            id,
            SourceNodeStyle {
                fill: Some("linear-gradient(90deg, transparent, transparent)".into()),
                stroke: Some("transparent".into()),
                ..Default::default()
            },
        )]);
        let result = super::super::tests::empty();
        assert!(!continuity_board(&graph, &result, &BTreeMap::new(), &styles).objects[0].visible);
        let labels = BTreeMap::from([(id, "Visible caption".into())]);
        assert!(continuity_board(&graph, &result, &labels, &styles).objects[0].visible);
    }

    #[test]
    fn source_root_attributes_and_edge_shadow_gate_continuity() {
        let mut graph = Graph::default();
        let a = graph.add_node(crate::Node::new("a", crate::Size::default()));
        let b = graph.add_node(crate::Node::new("b", crate::Size::default()));
        let edge = graph.add_edge(crate::Edge {
            source: a,
            target: b,
        });
        let result = super::super::tests::empty();
        let describe =
            |graph: &Graph| continuity_board(graph, &result, &BTreeMap::new(), &BTreeMap::new());

        let plain = describe(&graph);
        assert!(plain.root_alignable && plain.group_supported);
        graph.source_root = Some(serde_json::json!({"attributes": {"width": {"value": "240"}}}));
        assert!(!describe(&graph).root_alignable);
        graph.source_root = Some(serde_json::json!({"attributes": {"shape": {"value": "circle"}}}));
        assert!(!describe(&graph).group_supported);
        graph.source_root = None;

        graph.set_d2_edge_validation(
            edge,
            crate::D2EdgeValidation {
                attributes: crate::D2ValidationAttributes {
                    style: BTreeMap::from([("shadow".into(), b"false".to_vec())]),
                    ..Default::default()
                },
                ..Default::default()
            },
        );
        assert!(!describe(&graph).group_supported);
    }
}
