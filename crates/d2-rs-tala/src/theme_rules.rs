//! Graph-level theme special rules.
//!
//! d2lib compileBoard calls `g.ApplyTheme(*renderOpts.ThemeID)` before layout,
//! so the TALA adapter reads `g.Theme.SpecialRules` of the render theme
//! (theme 0 when none is requested).

use std::collections::BTreeSet;

use d2_rs_core::theme::SpecialRules;
use d2_rs_core::{D2TalaObjectAttributes, Graph, NodeId};

/// `g.Theme.SpecialRules` for the board's render theme.
pub(crate) fn special_rules(graph: &Graph) -> SpecialRules {
    d2_rs_core::theme::palette(graph.target_theme_id.unwrap_or(0))
        .map_or_else(SpecialRules::default, |palette| palette.special_rules)
}

/// The theme branch of adapter.go `hasFillPattern`, for objects without an
/// authored `style.fill-pattern`: `ContainerDots` patterns every object with
/// children, and `AllPaper` every object.
pub(crate) struct ThemeFillPatterns {
    container_dots: bool,
    parents: BTreeSet<NodeId>,
}

impl ThemeFillPatterns {
    /// Returns `None` when the theme paints no fill pattern.
    pub(crate) fn of(graph: &Graph) -> Option<Self> {
        let rules = special_rules(graph);
        if rules.container_dots {
            Some(Self {
                container_dots: true,
                parents: graph.nodes().filter_map(|(_, node)| node.parent).collect(),
            })
        } else if rules.all_paper {
            Some(Self {
                container_dots: false,
                parents: BTreeSet::new(),
            })
        } else {
            None
        }
    }

    /// Whether the theme paints a pattern on an object without an authored
    /// `style.fill-pattern`.
    pub(crate) fn patterns(&self, id: NodeId) -> bool {
        !self.container_dots || self.parents.contains(&id)
    }
}

/// adapter.go `unpaintedBody`, with the theme branch of `hasFillPattern`.
pub(crate) fn unpainted_body(
    attrs: &D2TalaObjectAttributes,
    patterns: Option<&ThemeFillPatterns>,
    id: NodeId,
) -> bool {
    attrs.unpainted_body && (attrs.fill_pattern || !patterns.is_some_and(|p| p.patterns(id)))
}

/// adapter.go `n.IsInvisible`: zero opacity, or no label, no icon and an
/// unpainted body. The lowered flag omits the theme fill pattern; a themed
/// pattern leaves only the opacity rule.
pub(crate) fn node_is_invisible(
    graph: &Graph,
    patterns: Option<&ThemeFillPatterns>,
    id: NodeId,
) -> bool {
    let invisible = graph.node_is_invisible(id);
    match (
        patterns,
        graph.node(id).and_then(|node| node.d2_tala_attributes),
    ) {
        (Some(patterns), Some(attrs))
            if invisible && !attrs.fill_pattern && patterns.patterns(id) =>
        {
            attrs.zero_opacity
        }
        _ => invisible,
    }
}
