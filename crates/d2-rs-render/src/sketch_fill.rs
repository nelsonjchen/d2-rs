// SPDX-License-Identifier: MPL-2.0
//! Sampled geometry and texture from upstream d2sketch/pencil_fill.go.

use std::borrow::Cow;
use std::fmt::Write as _;

use crate::go_float::{go_fmadd, go_fmsub, go_fnmsub};
use d2_rs_math::svg_color;

#[derive(Clone, Copy)]
pub struct SketchFillTransition<'a> {
    pub from: &'a str,
    pub to: &'a str,
    pub progress: f64,
}

pub struct PencilFill<'a> {
    pub paper: &'a str,
    pub ink: &'a str,
    pub graphite_opacity: f64,
    pub bands: Vec<[(f64, f64); 4]>,
}

impl<'a> SketchFillTransition<'a> {
    pub fn sample(self, width: f64, height: f64) -> Option<PencilFill<'a>> {
        if width <= 0.0 || height <= 0.0 {
            return None;
        }
        let (mut paper, mut ink, mut progress) = (self.from, self.to, self.progress);
        if ink.eq_ignore_ascii_case("transparent") || ink.eq_ignore_ascii_case("none") {
            std::mem::swap(&mut paper, &mut ink);
            progress = 1.0 - progress;
        }
        if progress <= 0.0 || progress >= 1.0 {
            return Some(PencilFill {
                paper: if progress <= 0.0 { paper } else { ink },
                ink,
                graphite_opacity: 0.0,
                bands: Vec::new(),
            });
        }
        Some(sample_bands(paper, ink, progress, width, height))
    }

    pub fn texture_paint(self) -> Cow<'a, str> {
        let progress = self.progress;
        if progress == 0.0 {
            return Cow::Borrowed(self.from);
        }
        if progress == 1.0 {
            return Cow::Borrowed(self.to);
        }
        let (Some(from), Some(to)) = (
            svg_color::parse_rgba(self.from),
            svg_color::parse_rgba(self.to),
        ) else {
            // Preserve unresolved theme tokens for both light and dark themes.
            return Cow::Borrowed(if progress < 0.5 { self.from } else { self.to });
        };
        Cow::Owned(interpolate_hex(from, to, progress))
    }
}

/// lib/color InterpolateHex over ParseRGBA bytes.
fn interpolate_hex(from: [u8; 4], to: [u8; 4], progress: f64) -> String {
    let [r1, g1, b1, a1] = from.map(f64::from);
    let [r2, g2, b2, a2] = to.map(f64::from);
    let alpha = go_fmadd(a2 - a1, progress, a1);
    let weight = if a1 != a2 && alpha > 0.0 {
        progress * a2 / alpha
    } else {
        progress
    };
    let mix = |a, b| go_fmadd(b - a, weight, a).round() as u8;
    let mut fill = format!("#{:02x}{:02x}{:02x}", mix(r1, r2), mix(g1, g2), mix(b1, b2));
    let alpha = alpha.round() as u8;
    if alpha != 255 {
        write!(fill, "{alpha:02x}").unwrap();
    }
    fill
}

fn sample_bands<'a>(
    paper: &'a str,
    ink: &'a str,
    progress: f64,
    width: f64,
    height: f64,
) -> PencilFill<'a> {
    let count = ((width + height) / 8.0).ceil().min(64.0) as usize;
    let step = (width + height) / count as f64;
    let settle = ((progress - 0.72) / 0.28).max(0.0);
    let settle_squared = settle * settle;
    let settle_weight = 3.0 - 2.0 * settle;
    // Match the Go arm64 compiler's contractions in SamplePencilFill.
    let graphite_opacity = 0.18 * go_fmsub(settle_squared, settle_weight, 1.0);
    let half_step = go_fmadd(0.32, settle_squared * settle_weight, 0.19);
    let mut bands = Vec::with_capacity(count);
    for i in 0..count {
        let center_step = i as f64 + 0.5;
        let center = center_step * step;
        let start = 0.70 * i as f64 / (count - 1).max(1) as f64;
        let length = ((progress - start) / 0.20).clamp(0.0, 1.0);
        if length == 0.0 {
            break;
        }
        let mut lo = go_fnmsub(center_step, step, width).max(0.0) - step;
        let mut hi = height.min(center) + step;
        if i % 2 == 1 {
            std::mem::swap(&mut lo, &mut hi);
        }
        let end = go_fmadd(hi - lo, length, lo);
        let lo_x = go_fnmsub(center_step, step, lo);
        let end_x = go_fnmsub(center_step, step, end);
        let mut band = [
            (go_fmsub(half_step, step, lo_x), lo),
            (go_fmadd(half_step, step, lo_x), lo),
            (go_fmadd(half_step, step, end_x), end),
            (go_fmsub(half_step, step, end_x), end),
        ];
        if i % 2 == 1 {
            band.swap(0, 2);
        }
        bands.push(band);
    }
    PencilFill {
        paper,
        ink,
        graphite_opacity,
        bands,
    }
}
