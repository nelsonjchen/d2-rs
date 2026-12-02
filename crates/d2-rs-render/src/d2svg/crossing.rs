// SPDX-License-Identifier: MPL-2.0
// Port of D2 v0.10.1 d2renderers/d2svg/connection_crossings.go:
// planCrossings, writeCrossings and canClip. Gap discovery stays in
// connection/crossings.rs and sequence.rs.

use std::fmt::Write as _;

use super::connection::ConnectionGap;
use super::svgtext::format_float;
use crate::target::{TargetConnection, TargetShape};

/// Circle masks compress well for a few stationary crossings. Switch to
/// paths before the masks accumulate, or immediately if a masked shaft or
/// its board will animate.
const STATIC_CROSSING_MASK_ELEMENTS: usize = 48;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CrossingEffect {
    pub(crate) id: String,
    /// True writes a mask; false writes a clipPath.
    pub(crate) mask: bool,
    /// The crossing mask covers the board, so the empty board mask is omitted.
    pub(crate) replaces_empty_mask: bool,
    label_gaps: Vec<super::sequence::LabelGap>,
}

#[derive(Clone, Copy)]
pub(crate) struct Viewport {
    pub(crate) left: i64,
    pub(crate) top: i64,
    pub(crate) width: i64,
    pub(crate) height: i64,
}

pub(super) fn plan_crossings(
    viewport: Viewport,
    board_id: &str,
    crossings: &[Vec<ConnectionGap>],
    connections: &[TargetConnection],
    shapes: &[TargetShape],
    frame: bool,
    mut label_gaps: Vec<Vec<super::sequence::LabelGap>>,
) -> Vec<Option<CrossingEffect>> {
    let default_styles = super::stylesheet::uses_default_stylesheet();
    let mut elements = 0usize;
    let mut animated = frame;
    for (i, gaps) in crossings.iter().enumerate() {
        if gaps.is_empty() {
            continue;
        }
        elements += 2 + gaps.len();
        animated |= connections
            .get(i)
            .is_some_and(|connection| connection.animated);
    }
    if elements == 0 && label_gaps.iter().all(Vec::is_empty) {
        return Vec::new();
    }
    let use_clips = default_styles && (animated || elements > STATIC_CROSSING_MASK_ELEMENTS);
    let empty_mask = default_styles
        && !shapes.iter().any(has_border_label)
        && !connections
            .iter()
            .any(|connection| has_label(connection) || has_static_icon(connection));
    let mut effects = vec![None; connections.len().max(crossings.len())];
    for (i, gaps) in crossings.iter().enumerate() {
        let label_gaps = label_gaps
            .get_mut(i)
            .map(std::mem::take)
            .unwrap_or_default();
        if gaps.is_empty() && label_gaps.is_empty() {
            continue;
        }
        let id = if default_styles {
            format!("{board_id}-cg{i}")
        } else {
            format!("crossings-{board_id}-{i}")
        };
        effects[i] = Some(CrossingEffect {
            id,
            mask: !label_gaps.is_empty() || !use_clips || !viewport.can_clip(gaps),
            replaces_empty_mask: empty_mask,
            label_gaps,
        });
    }
    effects
}

/// Write definitions in connection order even when z-index changes paint order.
pub(crate) fn write_crossings(
    buf: &mut String,
    effects: &[Option<CrossingEffect>],
    crossings: &[Vec<ConnectionGap>],
    viewport: Viewport,
) {
    if effects.iter().all(Option::is_none) {
        return;
    }
    let Viewport {
        left,
        top,
        width,
        height,
    } = viewport;
    let mut backdrop = String::new();
    let mut shell = String::new();
    for (i, gaps) in crossings.iter().enumerate() {
        let Some(effect) = effects.get(i).and_then(Option::as_ref) else {
            continue;
        };
        if effect.mask {
            if backdrop.is_empty() {
                write!(
                    backdrop,
                    r#"<rect x="{left}" y="{top}" width="{width}" height="{height}" fill="white"/>"#
                )
                .unwrap();
            }
            write!(
                buf,
                r#"<mask id="{}" maskUnits="userSpaceOnUse" x="{left}" y="{top}" width="{width}" height="{height}">{backdrop}"#,
                effect.id
            )
            .unwrap();
            for gap in gaps {
                write!(
                    buf,
                    r#"<circle cx="{}" cy="{}" r="{}" fill="black"/>"#,
                    format_float(gap.center.x),
                    format_float(gap.center.y),
                    format_float(gap.radius)
                )
                .unwrap();
            }
            for gap in &effect.label_gaps {
                write!(
                    buf,
                    r#"<rect x="{}" y="{}" width="{}" height="{}" fill="black""#,
                    format_float(gap.x),
                    format_float(gap.y),
                    format_float(gap.width),
                    format_float(gap.height)
                )
                .unwrap();
                if gap.opacity != 1.0 {
                    write!(buf, r#" opacity="{}""#, format_float(gap.opacity)).unwrap();
                }
                buf.push_str("/>");
            }
            buf.push_str("</mask>");
            continue;
        }
        if shell.is_empty() {
            write!(shell, "M{left} {top}h{width}v{height}H{left}Z").unwrap();
        }
        write_crossing_clip(buf, &effect.id, &shell, gaps);
    }
}

fn write_crossing_clip(buf: &mut String, id: &str, shell: &str, gaps: &[ConnectionGap]) {
    let mut path = String::from(shell);
    for gap in gaps {
        // SVG scales undersized circular arc radii to half the distance
        // between their endpoints. Only the diameter needs to vary per gap.
        let radius = format_float(gap.radius.min(1.0));
        let diameter = format_float(2.0 * gap.radius);
        let arc = format!("{radius} {radius} 0 0 0 ");
        path.push('M');
        path.push_str(&format_float(gap.center.x - gap.radius));
        path.push(' ');
        path.push_str(&format_float(gap.center.y));
        path.push('a');
        path.push_str(&arc);
        path.push_str(&diameter);
        path.push_str(" 0 ");
        path.push_str(&arc);
        path.push('-');
        path.push_str(&diameter);
        path.push_str(" 0Z");
    }
    write!(buf, r#"<clipPath id="{id}"><path d="{path}"/></clipPath>"#).unwrap();
}

impl Viewport {
    fn can_clip(&self, gaps: &[ConnectionGap]) -> bool {
        let first = gaps[0].center;
        let (mut xmin, mut xmax, mut ymin, mut ymax) = (first.x, first.x, first.y, first.y);
        let (left, top) = (self.left as f64, self.top as f64);
        let (right, bottom) = (left + self.width as f64, top + self.height as f64);
        for gap in gaps {
            let (x, y, radius) = (gap.center.x, gap.center.y, gap.radius);
            // A hole outside the shell would add visible area beyond the viewport.
            if x - radius < left || x + radius > right || y - radius < top || y + radius > bottom {
                return false;
            }
            xmin = xmin.min(x);
            xmax = xmax.max(x);
            ymin = ymin.min(y);
            ymax = ymax.max(y);
        }
        if gaps.len() < 2 {
            return true;
        }
        let vertical = ymax - ymin > xmax - xmin;
        let start = |gap: &ConnectionGap| {
            if vertical {
                gap.center.y - gap.radius
            } else {
                gap.center.x - gap.radius
            }
        };
        let mut sorted = gaps.to_vec();
        sorted.sort_unstable_by(|a, b| go_cmp(start(a), start(b)));
        let mut budget = 16 * sorted.len();
        for (i, a) in sorted.iter().enumerate() {
            let end = start(a) + 2.0 * a.radius;
            for b in &sorted[i + 1..] {
                if start(b) >= end {
                    break;
                }
                budget -= 1;
                if budget == 0
                    || (a.center.x - b.center.x).hypot(a.center.y - b.center.y)
                        < a.radius + b.radius
                {
                    return false;
                }
            }
        }
        true
    }
}

/// cmp.Compare for f64: NaN is less than every non-NaN, and -0 equals 0.
fn go_cmp(a: f64, b: f64) -> std::cmp::Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal),
    }
}

fn has_border_label(shape: &TargetShape) -> bool {
    !shape.label.is_empty()
        && super::label::Position::from_string(shape.label_position.as_deref().unwrap_or(""))
            .is_border()
}

fn has_label(connection: &TargetConnection) -> bool {
    !connection.label.is_empty() || connection.sequence_number > 0
}

fn has_static_icon(connection: &TargetConnection) -> bool {
    connection.icon.is_some()
}

#[cfg(test)]
mod tests {
    use super::super::geo::Point;
    use super::*;

    fn gap(x: f64, y: f64, radius: f64) -> ConnectionGap {
        ConnectionGap {
            center: Point::new(x, y),
            radius,
        }
    }

    fn animated() -> TargetConnection {
        TargetConnection {
            animated: true,
            ..TargetConnection::default()
        }
    }

    #[test]
    fn clip_fallback_matches_go() {
        let viewport = Viewport {
            left: 0,
            top: 0,
            width: 100,
            height: 100,
        };
        let cases = [
            (
                "separate",
                vec![gap(15.0, 20.0, 6.0), gap(15.0, 40.0, 6.0)],
                false,
            ),
            (
                "tangent",
                vec![gap(20.0, 20.0, 5.0), gap(30.0, 20.0, 5.0)],
                false,
            ),
            ("outside viewport", vec![gap(98.0, 20.0, 3.0)], true),
            (
                "nonadjacent overlap",
                vec![
                    gap(20.0, 40.0, 10.0),
                    gap(19.0, 60.0, 5.0),
                    gap(24.0, 40.0, 4.0),
                    gap(90.0, 40.0, 2.0),
                ],
                true,
            ),
        ];
        for (name, gaps, want_mask) in cases {
            let connections = vec![animated()];
            let effects = plan_crossings(
                viewport,
                "board",
                std::slice::from_ref(&gaps),
                &connections,
                &[],
                false,
                Vec::new(),
            );
            let effect = effects[0].as_ref().unwrap_or_else(|| panic!("{name}"));
            assert_eq!(effect.mask, want_mask, "{name}");
            assert_eq!(effect.id, "board-cg0");
            assert!(effect.replaces_empty_mask, "{name}");
            let mut defs = String::new();
            write_crossings(&mut defs, &effects, std::slice::from_ref(&gaps), viewport);
            if want_mask {
                assert!(defs.starts_with("<mask "), "{name}: {defs}");
                assert_eq!(defs.matches("<circle ").count(), gaps.len(), "{name}");
                assert!(!defs.contains(" />"), "{name}");
            } else {
                assert!(defs.starts_with("<clipPath "), "{name}: {defs}");
            }
        }
    }

    #[test]
    fn dense_sweep_falls_back_to_mask() {
        let mut gaps = Vec::new();
        for col in 0..64 {
            for row in 0..64 {
                gaps.push(gap(f64::from(3 * col + 1), f64::from(3 * row + 1), 1.0));
            }
        }
        let viewport = Viewport {
            left: 0,
            top: 0,
            width: 200,
            height: 200,
        };
        assert!(!viewport.can_clip(&gaps));
    }

    #[test]
    fn label_keeps_the_board_mask() {
        let mut labeled = TargetConnection::default();
        labeled.label = "caption".into();
        let effects = plan_crossings(
            Viewport {
                left: 0,
                top: 0,
                width: 10,
                height: 10,
            },
            "d2-1",
            &[vec![gap(1.0, 1.0, 2.0)]],
            &[labeled],
            &[],
            false,
            Vec::new(),
        );
        let effect = effects[0].as_ref().unwrap();
        assert!(!effect.replaces_empty_mask);
        assert!(effect.mask);
        assert_eq!(effect.id, "d2-1-cg0");
    }
}
