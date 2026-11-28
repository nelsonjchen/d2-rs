// SPDX-License-Identifier: MPL-2.0
//! Strike rectangle interpolation shared by SVG and the native scene builder.

struct Boundary<Color> {
    x: f64,
    y: f64,
    paint: Color,
    old: i32,
    new: i32,
}

pub struct StrikeRectangles<Color> {
    edges: std::iter::Peekable<std::vec::IntoIter<Boundary<Color>>>,
    old: i32,
    new: i32,
    progress: f64,
}

/// Sweep the old and new rectangles' boundaries in paint order.
/// Each tuple is a rectangle's left edge, top, width and color role.
pub fn tween_strike_rectangles<Color: Copy + Ord>(
    previous: impl Iterator<Item = (f64, f64, f64, Color)>,
    current: impl Iterator<Item = (f64, f64, f64, Color)>,
    progress: f64,
) -> StrikeRectangles<Color> {
    let boundaries = |(x, y, width, paint), is_old| {
        [(x, 1), (x + width, -1)].map(|(x, step)| Boundary {
            x,
            y,
            paint,
            old: if is_old { step } else { 0 },
            new: if is_old { 0 } else { step },
        })
    };
    let mut edges: Vec<_> = previous
        .flat_map(|span| boundaries(span, true))
        .chain(current.flat_map(|span| boundaries(span, false)))
        .collect();
    edges.sort_unstable_by(|a, b| {
        a.y.total_cmp(&b.y)
            .then(a.paint.cmp(&b.paint))
            .then(a.x.total_cmp(&b.x))
    });
    StrikeRectangles {
        edges: edges.into_iter().peekable(),
        old: 0,
        new: 0,
        progress,
    }
}

impl<Color> Iterator for StrikeRectangles<Color> {
    type Item = (f64, f64, f64, Color);

    fn next(&mut self) -> Option<Self::Item> {
        while let Some(edge) = self.edges.next() {
            self.old += edge.old;
            self.new += edge.new;
            let fraction = match (self.old == 0, self.new == 0) {
                (true, true) => continue,
                (true, false) => self.progress,
                (false, true) => 1.0 - self.progress,
                (false, false) => 1.0,
            };
            let width = (self.edges.peek()?.x - edge.x) * fraction;
            if width > 0.0 {
                return Some((edge.x, edge.y, width, edge.paint));
            }
        }
        None
    }
}
