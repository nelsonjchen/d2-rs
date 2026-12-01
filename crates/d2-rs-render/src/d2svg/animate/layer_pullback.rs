// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/layer_pullback.go and frame pullback playback.

use std::fmt::Write as _;

use super::super::geo::{go_fmadd, go_fmsub, go_fnmsub, gomath};
use super::layer_camera::{FrameLeg, Pose, Rect, Window, number, write_visibility};

pub(super) fn is_pullback(legs: &[FrameLeg]) -> bool {
    legs.len() >= 2 && legs.iter().all(|leg| !leg.zoom.inward)
}

pub(super) struct Pullback {
    portals: Vec<Rect>,
    knots: Vec<f64>,
}

impl Pullback {
    pub fn new(legs: &[FrameLeg]) -> Option<Self> {
        if !is_pullback(legs) {
            return None;
        }
        let portals = legs.iter().map(|leg| leg.zoom.portal).collect();
        let mut knots = Vec::with_capacity(legs.len() + 1);
        knots.push(0.);
        for i in 1..legs.len() {
            let (mut lo, mut hi) = (knots[i - 1], 1.);
            for _ in 0..40 {
                let mid = (lo + hi) / 2.;
                if position(legs.len(), mid).0 < i {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            knots.push((lo + hi) / 2.);
        }
        knots.push(1.);
        Some(Self { portals, knots })
    }

    pub fn portal(&self, i: Option<usize>) -> Option<Rect> {
        self.portals.get(i?).copied()
    }

    pub fn write(
        &self,
        css: &mut String,
        size: [i64; 2],
        pos: usize,
        window: Window,
        playback: bool,
    ) {
        const INTERVALS: usize = 8;
        let last_leg = self.portals.len() - 1;
        for leg in pos.saturating_sub(1)..=pos.min(last_leg) {
            let [first, last] = [self.knots[leg], self.knots[leg + 1]];
            for i in 0..=INTERVALS {
                if pos == leg && leg > 0 && i == 0 {
                    continue;
                }
                let progress = go_fmadd((last - first) * i as f64, 1. / INTERVALS as f64, first);
                let local = if (1..INTERVALS).contains(&i) {
                    position(self.portals.len(), progress).1
                } else {
                    i as f64 / INTERVALS as f64
                };
                let (parent, child) = poses(
                    size,
                    self.portal(leg.checked_sub(1)),
                    self.portals[leg],
                    self.portal(Some(leg + 1)),
                    local,
                );
                let (pose, blur) = if pos == leg { child } else { parent };
                pose.write(css, &window.at(progress));
                css.push_str(";filter:");
                if blur > 0. {
                    write!(css, "blur({}px)", number(blur / pose.scale, 8)).unwrap();
                } else {
                    css.push_str("none");
                }
                if i < INTERVALS || pos == leg + 1 && pos < self.portals.len() {
                    css.push_str(";animation-timing-function:linear");
                }
                css.push(';');
                let visible = pose.opacity != 0.;
                let interactive = visible && (pos == 0 || pos == self.portals.len());
                write_visibility(css, playback, visible, interactive);
                css.push('}');
            }
        }
    }
}

fn position(legs: usize, progress: f64) -> (usize, f64) {
    let t = progress.clamp(0., 1.);
    let travel = t * t * t * go_fmadd(t, go_fnmsub(t, 6., 15.), 10.);
    let leg = ((travel * legs as f64) as usize).min(legs - 1);
    (leg, go_fnmsub(travel, legs as f64, leg as f64))
}
pub(super) fn pullback_position(legs: usize, progress: f64) -> (usize, f64) {
    if legs == 0 {
        return (0, 0.0);
    }
    position(legs, progress)
}

pub(super) fn pullback_camera_poses(
    size: [i64; 2],
    previous: Option<Rect>,
    portal: Rect,
    next: Option<Rect>,
    local: f64,
) -> (Pose, f64, Pose, f64) {
    let ((parent, parent_blur), (child, child_blur)) = poses(size, previous, portal, next, local);
    (parent, parent_blur, child, child_blur)
}

struct Portal {
    x: f64,
    y: f64,
    scale: f64,
    depth: f64,
}

impl Portal {
    fn fit([width, height]: [i64; 2], rect: Rect) -> Self {
        let ratio = (rect.width as f64 / width.max(1) as f64)
            .min(rect.height as f64 / height.max(1) as f64)
            .clamp(1. / 8., 0.85);
        Self {
            x: rect.x as f64 + (rect.width - width) as f64 / 2.,
            y: rect.y as f64 + (rect.height - height) as f64 / 2.,
            scale: ratio,
            depth: -gomath::log(ratio),
        }
    }
}

fn poses(
    size: [i64; 2],
    previous: Option<Rect>,
    portal: Rect,
    next: Option<Rect>,
    local: f64,
) -> ((Pose, f64), (Pose, f64)) {
    let t = local.clamp(0., 1.);
    let current = Portal::fit(size, portal);
    let (from_x, from_y, from_depth) =
        previous.map_or((-current.x, -current.y, current.depth), |previous| {
            let p = Portal::fit(size, previous);
            (-p.x * current.scale, -p.y * current.scale, p.depth)
        });
    let (to_x, to_y, to_depth) = next.map_or((-current.x, -current.y, current.depth), |next| {
        let n = Portal::fit(size, next);
        (-n.x / n.scale, -n.y / n.scale, n.depth)
    });
    let x = curve(
        current.x,
        tangent(from_x, -current.x),
        tangent(-current.x, to_x),
        t,
    );
    let y = curve(
        current.y,
        tangent(from_y, -current.y),
        tangent(-current.y, to_y),
        t,
    );
    let depth = curve(
        current.depth,
        -tangent(from_depth, current.depth),
        -tangent(current.depth, to_depth),
        t,
    );
    let zoom = gomath::exp(depth);
    let child_zoom = zoom * current.scale;
    let [cx, cy] = size.map(|dimension| dimension as f64 / 2.);
    let cross = ((t - 0.12) / 0.76).clamp(0., 1.);
    let cross = cross * cross * (3. - 2. * cross);
    let mut parent = Pose {
        scale: zoom,
        dx: go_fmsub(zoom, x, (1. - zoom) * cx),
        dy: go_fmsub(zoom, y, (1. - zoom) * cy),
        opacity: cross,
    };
    let child_shrink = go_fmsub(zoom, current.scale, 1.);
    let mut child = Pose {
        scale: child_zoom,
        dx: go_fmadd(child_shrink, cx, zoom * (current.x - x)),
        dy: go_fmadd(child_shrink, cy, zoom * (current.y - y)),
        opacity: 1. - cross,
    };
    if t == 0. {
        (child.scale, child.dx, child.dy) = (1., 0., 0.);
    }
    if t == 1. {
        (parent.scale, parent.dx, parent.dy) = (1., 0., 0.);
    }
    let mut parent_blur = 0.;
    let mut child_blur = 0.;
    if previous.is_some() {
        child.opacity *= 0.55;
        child_blur = 1.2;
    }
    if next.is_some() {
        parent.opacity *= 0.55;
        parent_blur = 1.2;
    }
    ((parent, parent_blur), (child, child_blur))
}

fn tangent(before: f64, after: f64) -> f64 {
    if before == 0. || after == 0. || before.is_sign_negative() != after.is_sign_negative() {
        0.
    } else {
        2. * before * after / (before + after)
    }
}

fn curve(from: f64, from_tangent: f64, to_tangent: f64, t: f64) -> f64 {
    let t2 = t * t;
    let t3 = t * t * t;
    // Go arm64 contracts the repeated products in the Hermite bases as well
    // as the weighted sum. Keep the destination's zero term for signed zero.
    let from_basis = go_fmsub(3., t2, go_fmadd(t, t2, t3)) + 1.;
    let start_tangent_basis = go_fnmsub(t, t2, go_fmadd(t, t, t2)) + t;
    let to_basis = go_fmadd(3., t2, -2. * t3);
    let end_tangent_basis = go_fmsub(t, t, t3);
    let weighted = go_fmadd(from_basis, from, start_tangent_basis * from_tangent);
    let weighted = go_fmadd(to_basis, 0., weighted);
    go_fmadd(end_tangent_basis, to_tangent, weighted)
}
