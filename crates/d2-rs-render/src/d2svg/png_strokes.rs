// SPDX-License-Identifier: MPL-2.0
//! Shared-stroke planning for the raster scene builder: d2scenebuild
//! sharedStrokes (shared_strokes.go, connection.go sharedShaftCommands). The
//! planners are the d2svg ones, without the SVG-only class checks.

use std::collections::{BTreeMap, HashMap};

use super::element::Theme;
use super::geo::Point;
use super::render::connection_path;
use super::shared_shaft::{ShaftCmd, can_share_shaft, path_commands, shared_shaft_paths};
use super::shared_stroke::{collect_wire_segments, opaque_stroke_in, shape_border_plans};
use crate::target::{TargetDiagram, TargetShape, TargetThemeOverrides};

/// An absolute `M`, `L` or `C` command (`Z` only in region outlines).
#[derive(Clone, Copy, Debug)]
pub struct PlanCommand {
    pub kind: u8,
    pub control1: (f64, f64),
    pub control2: (f64, f64),
    pub end: (f64, f64),
}

/// d2target.RectBorderRegion.
#[derive(Clone, Debug)]
pub struct PlanRegion {
    pub x: i64,
    pub y: i64,
    pub width: i64,
    pub height: i64,
    pub outline: Vec<PlanCommand>,
    pub dividers: Vec<((f64, f64), (f64, f64))>,
}

/// d2target.ShapeBorder: an empty path hides the stroke.
#[derive(Clone, Debug, Default)]
pub struct PlanBorder {
    pub path: Vec<PlanCommand>,
    pub region: Option<PlanRegion>,
}

#[derive(Clone, Debug, Default)]
pub struct SharedStrokes {
    /// Connection index to its replacement shaft. Present and empty means
    /// another paint owns the shaft.
    pub shafts: HashMap<usize, Vec<PlanCommand>>,
    /// Shape id to its body path index to remaining border.
    pub borders: HashMap<String, BTreeMap<usize, PlanBorder>>,
}

fn pt(p: Point) -> (f64, f64) {
    (p.x, p.y)
}

fn from_shaft(cmd: &ShaftCmd) -> PlanCommand {
    PlanCommand {
        kind: cmd.kind,
        control1: pt(cmd.c1),
        control2: pt(cmd.c2),
        end: pt(cmd.end),
    }
}

/// `blocked[i]` is true when connection i has crossing or lifeline gaps.
/// `connection_mask` is true when the builder has a connection label mask.
pub fn plan(
    diagram_json: &[u8],
    theme_id: i64,
    overrides_json: Option<&[u8]>,
    blocked: &[bool],
    connection_mask: bool,
) -> Result<SharedStrokes, String> {
    let diagram = TargetDiagram::decode_json(diagram_json)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "null diagram".to_owned())?;
    let overrides = match overrides_json {
        Some(bytes) => Some(
            serde_json::from_slice::<TargetThemeOverrides>(bytes)
                .map_err(|error| error.to_string())?,
        ),
        None => None,
    };
    let mut theme = Theme::find(theme_id);
    theme.apply_overrides(overrides.as_ref());
    let themes = vec![theme];
    let shapes: &[TargetShape] = diagram.shapes.as_deref().map_or(&[][..], |s| s);
    let connections = diagram.connections.as_deref().map_or(&[][..], |c| c);
    let mut out = SharedStrokes::default();
    if shapes.is_empty() && connections.len() < 2 {
        return Ok(out);
    }
    let id_to_shape: HashMap<&str, &TargetShape> =
        shapes.iter().map(|s| (s.id.as_str(), s)).collect();
    let usable = |i: usize| {
        connections[i]
            .route
            .as_ref()
            .is_some_and(|route| route.len() >= 2)
    };
    let (plans, owned) = if connection_mask {
        let (plans, _) = shape_border_plans(shapes, &[], &themes, &[], &[], false);
        (plans, vec![false; connections.len()])
    } else {
        let mut wires = Vec::with_capacity(connections.len());
        for (i, connection) in connections.iter().enumerate() {
            let mut segments = Vec::new();
            if usable(i) {
                collect_wire_segments(&connection_path(connection, &id_to_shape), &mut segments);
            }
            wires.push(segments);
        }
        shape_border_plans(shapes, connections, &themes, &wires, blocked, false)
    };
    for (id, plan) in plans {
        let mut borders = BTreeMap::new();
        let convert = |path: &[super::shared_stroke::BorderPathCmd]| {
            path.iter()
                .map(|cmd| PlanCommand {
                    kind: cmd.kind,
                    control1: pt(cmd.c1),
                    control2: pt(cmd.c2),
                    end: pt(cmd.end),
                })
                .collect::<Vec<_>>()
        };
        if plan.hide || plan.region.is_some() || plan.residual.is_some() {
            let mut border = PlanBorder::default();
            if let Some(residual) = &plan.residual {
                border.path = convert(&residual.path);
            }
            if let Some(region) = &plan.region {
                border.region = Some(PlanRegion {
                    x: region.x,
                    y: region.y,
                    width: region.width,
                    height: region.height,
                    outline: region
                        .outline
                        .iter()
                        .map(|cmd| PlanCommand {
                            kind: cmd.kind,
                            control1: (0.0, 0.0),
                            control2: (0.0, 0.0),
                            end: (cmd.x, cmd.y),
                        })
                        .collect(),
                    dividers: region
                        .dividers
                        .iter()
                        .map(|(a, b)| (pt(*a), pt(*b)))
                        .collect(),
                });
            }
            borders.insert(0, border);
        }
        for (index, contour) in plan.contours.iter().enumerate() {
            if let Some(residual) = contour {
                borders.insert(
                    index,
                    PlanBorder {
                        path: convert(&residual.path),
                        region: None,
                    },
                );
            }
        }
        if !borders.is_empty() {
            out.borders.insert(id, borders);
        }
    }
    // d2scenebuild sharedShaftCommands.
    let commands: Vec<Vec<ShaftCmd>> = connections
        .iter()
        .enumerate()
        .map(|(i, c)| {
            if can_share_shaft(c) && usable(i) {
                path_commands(&connection_path(c, &id_to_shape))
            } else {
                Vec::new()
            }
        })
        .collect();
    let is_blocked = |i: usize| blocked.get(i).copied().unwrap_or(false);
    let shafts = shared_shaft_paths(connections, &commands, |i| {
        !owned[i]
            && !is_blocked(i)
            && !commands[i].is_empty()
            && opaque_stroke_in(&connections[i].stroke, &themes)
    });
    for (i, owned) in owned.iter().enumerate() {
        if *owned {
            out.shafts.insert(i, Vec::new());
        }
    }
    for (i, shaft) in shafts {
        out.shafts
            .insert(i, shaft.path.iter().map(from_shaft).collect());
    }
    Ok(out)
}
