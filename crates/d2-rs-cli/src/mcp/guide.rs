// SPDX-License-Identifier: MPL-2.0
//! D2 d2cli/mcp_guide.go.
use super::{command_line, text};
use d2_rs_core::{ast::keywords::*, theme};
use serde_json::{Value, json};
use std::fmt::Write as _;

const STYLES: &[(&str, &str)] = &[
    ("opacity", "number from 0 to 1"),
    ("stroke", "color: a CSS name, a hex code, or a gradient"),
    ("fill", "color: a CSS name, a hex code, or a gradient"),
    ("fill-pattern", "one of the fill patterns below"),
    ("stroke-width", "integer from 0 to 15"),
    ("stroke-dash", "integer from 0 to 10"),
    ("border-radius", "integer, 0 or greater"),
    ("font", "`default` or `mono`"),
    ("font-size", "integer from 8 to 100"),
    ("font-color", "color"),
    ("bold", "`true` or `false`"),
    ("italic", "`true` or `false`"),
    ("underline", "`true` or `false`"),
    ("text-transform", "one of the text transforms below"),
    ("shadow", "`true` or `false`, shapes only"),
    ("multiple", "`true` or `false`, shapes only"),
    (
        "double-border",
        "`true` or `false`, on squares, rectangles, circles, and ovals",
    ),
    (
        "3d",
        "`true` or `false`, on squares, rectangles, and hexagons",
    ),
    (
        "animated",
        "`true` or `false`. Makes a shape float or animates the dashes on a connection",
    ),
    ("filled", "`true` or `false`, connections only"),
];

pub(super) fn guide(args: &Value) -> Value {
    let version = command_line::CLI_VERSION.trim_end();
    let content = if args["topic"] == "reference" {
        reference(version)
    } else {
        let (_, body) = include_str!("guide.md").split_once('\n').unwrap();
        format!("# D2 guide (D2 {version})\n{body}")
    };
    json!({"content":[text(content)]})
}

fn reference(version: &str) -> String {
    let mut guide = format!("# D2 reference (D2 {version})\n");
    // d2target.Shapes. sequence_diagram stays beside sequence-diagram: it is
    // not an alias. Target constants still use the compiled underscore names.
    list(
        &mut guide,
        "Shapes",
        &[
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
        ],
    );
    list(
        &mut guide,
        "Arrowhead shapes",
        &[
            "arrow",
            "box",
            "cf-many",
            "cf-many-required",
            "cf-one",
            "cf-one-required",
            "circle",
            "cross",
            "diamond",
            "none",
            "triangle",
        ],
    );
    guide.push_str(
        "\n## Style keywords\nWrite these under `style`, for example `style.fill: \"#fff\"`.\n",
    );
    let mut styles = STYLE_KEYWORDS.to_vec();
    styles.sort_unstable();
    for key in styles {
        let description = STYLES
            .iter()
            .find_map(|(name, text)| (*name == key).then_some(*text))
            .unwrap_or("see https://d2lang.com/tour/style");
        let _ = writeln!(guide, "{key}: {description}");
    }
    list(&mut guide, "Fill patterns", FILL_PATTERNS);
    list(&mut guide, "Text transforms", TEXT_TRANSFORMS);
    list(
        &mut guide,
        "Positions for `near` on a top-level shape",
        NEAR_CONSTANTS,
    );
    list(
        &mut guide,
        "Positions for `label.near` and `icon.near`",
        LABEL_POSITIONS,
    );
    guide.push_str("\n## Themes\nSet with `vars.d2-config.theme` or the render tool's `theme`.\n");
    for theme in theme::LIGHT_CATALOG.iter().chain(theme::DARK_CATALOG) {
        let _ = writeln!(guide, "{} {}", theme.id, theme.name);
    }
    guide.push_str("\n## Layout engines\ndagre, elk, tala. Default: dagre.\n");
    guide.push_str("\n## Reserved keywords\nQuote these words when using them as shape names. Inside a container, layers, scenarios, and steps may be unquoted.\n");
    let mut reserved: Vec<_> = SIMPLE_RESERVED_KEYWORDS
        .iter()
        .chain(COMPOSITE_RESERVED_KEYWORDS)
        .chain(STYLE_KEYWORDS)
        .copied()
        .chain(["annotation"])
        .collect();
    reserved.sort_unstable();
    reserved.dedup();
    guide.push_str(&reserved.join(", "));
    guide.push_str("\n\n## d2-config keys\nSet under `vars.d2-config`.\n");
    guide.push_str("layout-engine, theme, dark-theme, sketch, pad, center, scale, animate-interval, animate-duration, animate-progress, animate-progress-color, force-appendix, theme-overrides, dark-theme-overrides, data\n");
    guide
}

fn list(out: &mut String, title: &str, values: &[&str]) {
    let _ = writeln!(out, "\n## {title}\n{}", values.join(", "));
}
