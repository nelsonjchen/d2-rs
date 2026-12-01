// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, you can obtain one at https://mozilla.org/MPL/2.0/.

//! Go's refinement_style.go and layoutgraph.Edge.EquivalentStyles.
use crate::{EdgeStyle, Graph, NodeId};
use d2_rs_core::{Node, parse_d2_bool, parse_d2_float};

pub(super) const CORNER_RADIUS: f64 = 10.0;

pub(super) fn standard_stroke(value: Option<&str>) -> bool {
    number_or_unset(value, 2.0)
}

pub(super) fn standard_radius(value: Option<&str>) -> bool {
    value.is_none_or(|value| matches!(parse_d2_float(value), Some(0.0 | CORNER_RADIUS)))
}

pub(in crate::internal) fn number_or_unset(value: Option<&str>, default: f64) -> bool {
    value.is_none_or(|value| parse_d2_float(value) == Some(default))
}

pub(in crate::internal) fn has_custom_edge_paint(graph: &Graph, style: &EdgeStyle) -> bool {
    !standard_stroke(style.stroke_width.as_deref())
        || style.border_radius.as_deref().is_some_and(|radius| {
            let default = if crate::theme_rules::special_rules(graph).no_corner_radius {
                0.0
            } else {
                CORNER_RADIUS
            };
            parse_d2_float(radius) != Some(default)
        })
}

pub(super) fn equivalent_styles(a: &EdgeStyle, b: &EdgeStyle) -> bool {
    fn paint_number(a: Option<&str>, b: Option<&str>, default: f64) -> bool {
        match (a, b) {
            (None, None) => true,
            (None, Some(value)) | (Some(value), None) => parse_d2_float(value) == Some(default),
            (Some(a), Some(b)) => match (parse_d2_float(a), parse_d2_float(b)) {
                (Some(a), Some(b)) => a == b,
                _ => a == b,
            },
        }
    }

    a.stroke == b.stroke
        && a.stroke_dash == b.stroke_dash
        && a.animated == b.animated
        && paint_number(a.opacity.as_deref(), b.opacity.as_deref(), 1.0)
        && paint_number(a.stroke_width.as_deref(), b.stroke_width.as_deref(), 2.0)
}

pub(in crate::internal) fn node_style<'a>(node: &'a Node, key: &str) -> Option<&'a [u8]> {
    node.d2_authored_geometry
        .as_ref()?
        .attributes
        .as_ref()?
        .attributes
        .style
        .get(key)
        .map(Vec::as_slice)
}

pub(super) fn active_flag(value: &[u8]) -> bool {
    std::str::from_utf8(value).ok().and_then(parse_d2_bool) != Some(false)
}

pub(in crate::internal) fn has_custom_shape_paint(graph: &Graph, id: NodeId, node: &Node) -> bool {
    let custom_stroke = node_style(node, "stroke-width").is_some_and(|width| {
        let default = if graph.is_sequence_diagram(id) {
            0.0
        } else {
            2.0
        };
        std::str::from_utf8(width).ok().and_then(parse_d2_float) != Some(default)
    });
    custom_stroke
        || node_style(node, "shadow").is_some_and(active_flag)
        || node_style(node, "double-border").is_some_and(|value| {
            active_flag(value)
                || node.parent.is_none()
                    && crate::theme_rules::special_rules(graph).outer_container_double_border
                    && graph.nodes().any(|(_, child)| child.parent == Some(id))
        })
        || graph
            .source_metadata
            .as_ref()
            .and_then(|source| source.objects.get(&id))
            .and_then(|object| object.value["attributes"]["style"].get("borderRadius"))
            .filter(|radius| !radius.is_null())
            .map_or_else(
                || {
                    node.d2_tala_attributes
                        .is_some_and(|attrs| attrs.border_radius)
                },
                |radius| radius["value"].as_str().and_then(parse_d2_float) != Some(0.0),
            )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_shafts_compare_numeric_opacity_and_stroke_width() {
        let unset = EdgeStyle::default();
        let mut authored = EdgeStyle {
            opacity: Some("1.0".into()),
            stroke_width: Some("02".into()),
            ..EdgeStyle::default()
        };
        assert!(equivalent_styles(&unset, &authored));
        assert!(equivalent_styles(&authored, &unset));

        authored.stroke_width = Some("3".into());
        assert!(!equivalent_styles(&unset, &authored));
        let mut same = authored.clone();
        same.stroke_width = Some("3.0".into());
        assert!(equivalent_styles(&authored, &same));
        same.stroke_dash = Some("0".into());
        assert!(!equivalent_styles(&authored, &same));
    }
}
