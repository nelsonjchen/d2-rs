// SPDX-License-Identifier: MPL-2.0
//! d2scene/aspect.go. Products are explicitly rounded in Go (float64(...)),
//! so no contraction applies.

use crate::geometry::{Box, Matrix, finite, go_max, go_min};
use crate::scene::{AspectAlign, AspectFit, AspectRatio, validate_box};

impl AspectFit {
    /// AspectFit.UniformScale. One common scale for two axis-fit ratios.
    pub fn uniform_scale(self, x: f64, y: f64) -> f64 {
        match self {
            AspectFit::SLICE => go_max(x, y),
            AspectFit::NATIVE => 1.0,
            AspectFit::SCALE_DOWN => go_min(go_min(1.0, x), y),
            _ => go_min(x, y),
        }
    }
}

/// AspectRatioMatrix: SVG preserveAspectRatio mapping of source into
/// destination.
pub fn aspect_ratio_matrix(
    source: Box,
    destination: Box,
    aspect: AspectRatio,
) -> Result<Matrix, String> {
    if validate_box(source).is_err() || source.width == 0.0 || source.height == 0.0 {
        return Err("d2scene: aspect-ratio source box must have finite positive dimensions".into());
    }
    if validate_box(destination).is_err() {
        return Err(
            "d2scene: aspect-ratio destination box must have finite non-negative dimensions".into(),
        );
    }
    if aspect.align.0 > AspectAlign::X_MAX_Y_MAX.0 || aspect.fit.0 > AspectFit::SCALE_DOWN.0 {
        return Err(format!(
            "d2scene: invalid aspect-ratio policy align={} fit={}",
            aspect.align.0, aspect.fit.0
        ));
    }
    let mut scale_x = destination.width / source.width;
    let mut scale_y = destination.height / source.height;
    if !finite(scale_x) || !finite(scale_y) {
        return Err("d2scene: aspect-ratio scale is non-finite".into());
    }
    let (mut offset_x, mut offset_y) = (destination.x, destination.y);
    if aspect.align != AspectAlign::NONE {
        let scale = aspect.fit.uniform_scale(scale_x, scale_y);
        scale_x = scale;
        scale_y = scale;
        let (align_x, align_y) = alignment_fractions(aspect.align);
        let extra_x = destination.width - source.width * scale;
        let extra_y = destination.height - source.height * scale;
        offset_x = destination.x + extra_x * align_x;
        offset_y = destination.y + extra_y * align_y;
    }
    let matrix = Matrix {
        a: scale_x,
        b: 0.0,
        c: 0.0,
        d: scale_y,
        e: offset_x - source.x * scale_x,
        f: offset_y - source.y * scale_y,
    };
    if !matrix.is_finite() {
        return Err("d2scene: aspect-ratio transform is non-finite".into());
    }
    Ok(matrix)
}

fn alignment_fractions(align: AspectAlign) -> (f64, f64) {
    match align {
        AspectAlign::X_MID_Y_MIN => (0.5, 0.0),
        AspectAlign::X_MAX_Y_MIN => (1.0, 0.0),
        AspectAlign::X_MIN_Y_MID => (0.0, 0.5),
        AspectAlign::X_MID_Y_MID => (0.5, 0.5),
        AspectAlign::X_MAX_Y_MID => (1.0, 0.5),
        AspectAlign::X_MIN_Y_MAX => (0.0, 1.0),
        AspectAlign::X_MID_Y_MAX => (0.5, 1.0),
        AspectAlign::X_MAX_Y_MAX => (1.0, 1.0),
        _ => (0.0, 0.0),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Box;
    use crate::scene::{AspectAlign, AspectFit, AspectRatio};

    #[test]
    fn scale_down_matches_v0_10_1() {
        // d2scene/aspect.go UniformScale + AspectRatioMatrix, mid alignment.
        // Source 200x100 into 50x80: scale-down and meet share 0.25.
        let source = Box {
            x: 1.0,
            y: 2.0,
            width: 200.0,
            height: 100.0,
        };
        let destination = Box {
            x: 10.0,
            y: 20.0,
            width: 50.0,
            height: 80.0,
        };
        let matrix = |fit| {
            aspect_ratio_matrix(
                source,
                destination,
                AspectRatio {
                    align: AspectAlign::X_MID_Y_MID,
                    fit,
                },
            )
            .unwrap()
        };
        let down = matrix(AspectFit::SCALE_DOWN);
        let meet = matrix(AspectFit::MEET);
        assert_eq!((down.a, down.d, down.e, down.f), (0.25, 0.25, 9.75, 47.0));
        assert_eq!(
            (down.a, down.d, down.e, down.f),
            (meet.a, meet.d, meet.e, meet.f)
        );
        let slice = matrix(AspectFit::SLICE);
        assert_eq!(
            (slice.a, slice.d, slice.e, slice.f),
            (0.8, 0.8, -45.8, 18.4)
        );
        let native = matrix(AspectFit::NATIVE);
        assert_eq!(
            (native.a, native.d, native.e, native.f),
            (1.0, 1.0, -66.0, 8.0)
        );
        // Source already fits one axis and overflows the other: scale-down
        // stays at 1 while meet shrinks.
        let fitted = aspect_ratio_matrix(
            Box {
                x: 0.0,
                y: 0.0,
                width: 50.0,
                height: 50.0,
            },
            Box {
                x: 0.0,
                y: 0.0,
                width: 200.0,
                height: 80.0,
            },
            AspectRatio {
                align: AspectAlign::X_MIN_Y_MIN,
                fit: AspectFit::SCALE_DOWN,
            },
        )
        .unwrap();
        assert_eq!((fitted.a, fitted.d), (1.0, 1.0));
        assert_eq!(AspectFit::SCALE_DOWN.uniform_scale(4.0, 1.6), 1.0);
        assert_eq!(AspectFit::MEET.uniform_scale(4.0, 1.6), 1.6);
        assert_eq!(AspectFit::SCALE_DOWN.uniform_scale(0.25, 0.8), 0.25);
        assert_eq!(AspectFit::SLICE.uniform_scale(0.25, 0.8), 0.8);
        assert_eq!(AspectFit::NATIVE.uniform_scale(0.25, 0.8), 1.0);
    }
}
