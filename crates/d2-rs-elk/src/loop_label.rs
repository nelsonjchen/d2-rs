// SPDX-License-Identifier: MPL-2.0
//! ELK adapter's rounded self-loop label clearance (D2 v0.10.0).

use crate::bend_index::{Bounds, SpatialIndex};
use crate::shape_trace::{length, outside_box};
use d2_rs_core::shape_geometry::inner_box;
use d2_rs_core::{
    EdgeId, EdgeLabel, Graph, LabelPosition, LayoutResult, NodeId, Point, Rect, ShapeKind, Size,
    go_fmadd, theme,
};

const FRACTIONS: [f64; 9] = [0.5, 0.4, 0.6, 0.3, 0.7, 0.2, 0.8, 0.1, 0.9];
const MAX_ICON_SIZE: f64 = 64.0;

pub(super) fn clear_bends(graph: &Graph, result: &mut LayoutResult) {
    let mut obstacles = None;
    let square_corners = graph
        .target_theme_id
        .and_then(theme::palette)
        .is_some_and(|theme| theme.special_rules.no_corner_radius);
    for (id, edge) in graph.edges().filter(|(_, edge)| edge.source == edge.target) {
        let Some(label) = result
            .edge_labels
            .get(&id)
            .filter(|label| !label.text.is_empty() && inline(label.position))
        else {
            continue;
        };
        let Some(route) = result.routes.get(&id).filter(|route| route.len() >= 3) else {
            continue;
        };
        let connection = Connection::new(graph, id, route, square_corners);
        let Some(current) = connection.label_bounds(label, label.position, label.percentage) else {
            continue;
        };
        let mut covers_bend = false;
        connection.walk_path(|bounds, bend| covers_bend |= bend && bounds.overlaps(current));
        if covers_bend
            && let Some(center) = result.boxes.get(&edge.source).map(|rect| rect.center())
        {
            let obstacles =
                obstacles.get_or_insert_with(|| Obstacles::new(graph, result, square_corners));
            obstacles.place(graph, result, id, edge.source, center, square_corners);
        }
    }
}

fn inline(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::InsideMiddleLeft
            | LabelPosition::InsideMiddleCenter
            | LabelPosition::InsideMiddleRight
            | LabelPosition::UnlockedMiddle
    )
}

struct Connection<'a> {
    route: &'a [Point],
    border_radius: f64,
    stroke_width: f64,
    curve: bool,
    has_icon: bool,
    icon_size: f64,
    footprint: d2_rs_core::connection_icon::MovingFootprint,
    insets: [f64; 2],
}

impl<'a> Connection<'a> {
    fn new(graph: &Graph, id: EdgeId, route: &'a [Point], square_corners: bool) -> Self {
        let style = graph.edge_styles.get(id.0 as usize);
        let stroke_width = style
            .and_then(|style| style.stroke_width.as_deref())
            .map_or(2.0, |value| value.parse::<i64>().unwrap_or(0) as f64);
        let artwork = graph.connection_icon(id);
        let arrows = graph.edge_arrows(id);
        Self {
            route,
            border_radius: style
                .and_then(|style| style.border_radius.as_deref())
                .map_or(if square_corners { 0.0 } else { 10.0 }, |value| {
                    value.parse().unwrap_or(0.0)
                }),
            // Go's clearance pass reads the integral stroke field with Atoi.
            stroke_width,
            curve: graph.edge_is_curve(id),
            has_icon: artwork.has_static_icon(),
            icon_size: artwork.size(),
            footprint: artwork.moving_footprint(),
            insets: {
                let (src_stroke, dst_stroke) = graph.endpoint_stroke_widths(id);
                d2_rs_core::connection_icon::endpoint_insets(
                    stroke_width,
                    src_stroke,
                    dst_stroke,
                    arrows.source,
                    arrows.target,
                )
            },
        }
    }

    fn label_bounds(
        &self,
        label: &EdgeLabel,
        position: LabelPosition,
        fraction: f64,
    ) -> Option<Bounds> {
        let insets = if self.footprint == d2_rs_core::connection_icon::MovingFootprint::None
            || label.text.is_empty()
        {
            [0.0, 0.0]
        } else {
            self.insets
        };
        let p = d2_rs_core::connection_icon::label_top_left(
            self.route,
            position,
            self.stroke_width,
            fraction,
            label.size,
            self.footprint,
            self.border_radius,
            self.curve,
            insets,
        )?;
        let mut bounds = Bounds {
            x0: p.x - 2.0,
            y0: p.y,
            x1: p.x + label.size.width + 2.0,
            y1: p.y + label.size.height,
        };
        if self.has_icon {
            bounds.x0 -= self.icon_size + 8.0;
            let extra = ((self.icon_size - label.size.height) / 2.0).max(0.0);
            bounds.y0 -= extra;
            bounds.y1 += extra;
        }
        Some(bounds)
    }

    fn walk_path(&self, mut visit: impl FnMut(Bounds, bool)) {
        let route = self.route;
        let half_stroke = self.stroke_width / 2.0;
        if self.curve {
            for cubic in route.windows(4).step_by(3) {
                let points = [cubic[0], cubic[1], cubic[2], cubic[3]];
                visit_bend(points, 2, &mut |bounds| {
                    visit(bounds.expanded(half_stroke), true)
                });
            }
            return;
        }

        // Match d2target.Connection.PathCommands with the full terminal
        // segments, including a shared cubic for two close corners.
        let mut previous = route[0];
        let last = route.len() - 1;
        let mut i = 1;
        while i < last {
            let [before, corner, after] = [route[i - 1], route[i], route[i + 1]];
            if before == corner || corner == after {
                visit(
                    Bounds::segment(previous, corner).expanded(half_stroke),
                    false,
                );
                previous = corner;
                i += 1;
                continue;
            }
            let units = self.border_radius.min(length(corner, after) / 2.0);
            let approach = tangent(before, corner, units);
            let start = Point {
                x: corner.x - approach.x,
                y: corner.y - approach.y,
            };
            visit(
                Bounds::segment(previous, start).expanded(half_stroke),
                false,
            );
            previous = start;
            let cubic = if units < self.border_radius && i < last - 1 {
                let next = route[i + 2];
                if after == next {
                    i += 1;
                    continue;
                }
                i += 1;
                let leave = tangent(after, next, units);
                [
                    start,
                    Point {
                        x: corner.x + approach.x,
                        y: corner.y + approach.y,
                    },
                    Point {
                        x: after.x - leave.x,
                        y: after.y - leave.y,
                    },
                    Point {
                        x: after.x + leave.x,
                        y: after.y + leave.y,
                    },
                ]
            } else {
                let leave = tangent(corner, after, units);
                [
                    start,
                    start,
                    corner,
                    Point {
                        x: corner.x + leave.x,
                        y: corner.y + leave.y,
                    },
                ]
            };
            visit_bend(cubic, 2, &mut |bounds| {
                visit(bounds.expanded(half_stroke), true)
            });
            previous = cubic[3];
            i += 1;
        }
        visit(
            Bounds::segment(previous, route[last]).expanded(half_stroke),
            false,
        );
    }
}

fn tangent(from: Point, to: Point, units: f64) -> Point {
    let x = to.x - from.x;
    let y = to.y - from.y;
    let inverse_length = 1.0 / go_fmadd(y, y, x * x).sqrt();
    Point {
        x: x * inverse_length * units,
        y: y * inverse_length * units,
    }
}

fn midpoint(a: Point, b: Point) -> Point {
    Point {
        x: go_fmadd(a.x, 0.5, b.x * 0.5),
        y: go_fmadd(a.y, 0.5, b.y * 0.5),
    }
}

fn visit_bend([a, b, c, d]: [Point; 4], depth: u8, visit: &mut impl FnMut(Bounds)) {
    if depth == 0 {
        let ab = Bounds::segment(a, b);
        let cd = Bounds::segment(c, d);
        visit(Bounds {
            x0: ab.x0.min(cd.x0),
            y0: ab.y0.min(cd.y0),
            x1: ab.x1.max(cd.x1),
            y1: ab.y1.max(cd.y1),
        });
        return;
    }
    let ab = midpoint(a, b);
    let bc = midpoint(b, c);
    let cd = midpoint(c, d);
    let left = midpoint(ab, bc);
    let right = midpoint(bc, cd);
    let middle = midpoint(left, right);
    visit_bend([a, ab, left, middle], depth - 1, visit);
    visit_bend([middle, right, cd, d], depth - 1, visit);
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Obstacle {
    Body(NodeId),
    Decoration(NodeId, bool),
    Path(EdgeId, usize, bool),
    MovableLabel(EdgeId),
    FixedLabel(EdgeId),
}

#[derive(Clone, Copy)]
struct Candidate {
    position: LabelPosition,
    fraction: f64,
    bounds: Bounds,
}

fn candidates<'a>(
    connection: &'a Connection<'a>,
    label: &'a EdgeLabel,
    center: Point,
    allow_inline: bool,
) -> impl Iterator<Item = Candidate> + 'a {
    let candidate = move |position, fraction| {
        connection
            .label_bounds(label, position, fraction)
            .map(|bounds| Candidate {
                position,
                fraction,
                bounds,
            })
    };
    let distance = move |candidate: Candidate| {
        let b = candidate.bounds;
        length(
            center,
            Point {
                x: (b.x0 + b.x1) / 2.0,
                y: (b.y0 + b.y1) / 2.0,
            },
        )
    };
    FRACTIONS
        .into_iter()
        .flat_map(move |fraction| {
            let mut sides = [
                candidate(LabelPosition::UnlockedTop, fraction),
                candidate(LabelPosition::UnlockedBottom, fraction),
            ];
            if let [Some(first), Some(second)] = sides
                && distance(second) > distance(first)
            {
                sides.swap(0, 1);
            }
            sides.into_iter().flatten()
        })
        .chain(
            FRACTIONS
                .into_iter()
                .take(if allow_inline { FRACTIONS.len() } else { 0 })
                .filter_map(move |fraction| candidate(LabelPosition::UnlockedMiddle, fraction)),
        )
}

struct Obstacles(SpatialIndex<Obstacle>);

impl Obstacles {
    fn new(graph: &Graph, result: &LayoutResult, square_corners: bool) -> Self {
        let mut grid = SpatialIndex::default();
        for (id, node) in graph.nodes() {
            let Some(&body) = result.boxes.get(&id) else {
                continue;
            };
            grid.add(Obstacle::Body(id), Bounds::rect(body));
            let Some(state) = result.node_labels.get(&id) else {
                continue;
            };
            let has_label = !matches!(
                node.shape,
                ShapeKind::Text | ShapeKind::Class | ShapeKind::SqlTable | ShapeKind::Code
            ) && graph
                .node_labels
                .get(&id)
                .is_some_and(|label| !label.is_empty());
            let has_icon = node.has_icon && node.shape != ShapeKind::Image;
            // Object.ToShape uses the measured cloud label's inner aspect.
            let cloud_aspect = state
                .size
                .filter(|_| node.shape == ShapeKind::Cloud && has_label)
                .map(|size| {
                    let padding = if node.fixed_width || node.fixed_height {
                        0.0
                    } else {
                        5.0
                    };
                    let size = Size {
                        width: size.width + padding,
                        height: size.height + padding,
                    };
                    let measured = inner_box(
                        ShapeKind::Cloud,
                        Rect {
                            origin: Point::default(),
                            size,
                        },
                        0.0,
                    );
                    measured.size.width / measured.size.height
                })
                .unwrap_or(0.0);
            let interior = inner_box(node.shape, body, cloud_aspect);
            if has_label
                && let Some(size) = state.size
                && state.position != LabelPosition::Unset
            {
                let rect = decoration_box(body, interior, state.position, size);
                grid.add(Obstacle::Decoration(id, false), Bounds::rect(rect));
            }
            if has_icon && let Some(position) = state.icon_position {
                let size = Size {
                    width: MAX_ICON_SIZE,
                    height: MAX_ICON_SIZE,
                };
                let rect = decoration_box(body, interior, position, size);
                grid.add(Obstacle::Decoration(id, true), Bounds::rect(rect));
            }
        }
        for (id, edge) in graph.edges() {
            let Some(route) = result.routes.get(&id).filter(|route| route.len() >= 2) else {
                continue;
            };
            let connection = Connection::new(graph, id, route, square_corners);
            let mut segment = 0;
            connection.walk_path(|bounds, bend| {
                grid.add(Obstacle::Path(id, segment, bend), bounds);
                segment += 1;
            });
            if let Some(label) = result
                .edge_labels
                .get(&id)
                .filter(|label| !label.text.is_empty())
                && let Some(bounds) =
                    connection.label_bounds(label, label.position, label.percentage)
            {
                let obstacle = if edge.source == edge.target && inline(label.position) {
                    Obstacle::MovableLabel(id)
                } else {
                    Obstacle::FixedLabel(id)
                };
                grid.add(obstacle, bounds);
            }
        }
        Self(grid)
    }

    fn place(
        &mut self,
        graph: &Graph,
        result: &mut LayoutResult,
        id: EdgeId,
        owner: NodeId,
        center: Point,
        square_corners: bool,
    ) {
        let label = &result.edge_labels[&id];
        let connection = Connection::new(graph, id, &result.routes[&id], square_corners);
        let mut conflicts = Vec::new();
        let destination =
            candidates(&connection, label, center, false).find(|candidate| {
                match self.blocker(graph, result, id, owner, *candidate) {
                    Ok(None) => true,
                    Ok(Some(sibling)) => {
                        conflicts.push((*candidate, sibling));
                        false
                    }
                    Err(()) => false,
                }
            });
        if let Some(candidate) = destination {
            self.move_label(result, id, candidate);
            return;
        }

        for (candidate, sibling) in conflicts {
            let connection =
                Connection::new(graph, sibling, &result.routes[&sibling], square_corners);
            let label = &result.edge_labels[&sibling];
            let alternate = candidates(&connection, label, center, true).find(|alt| {
                !alt.bounds.overlaps(candidate.bounds)
                    && self
                        .blocker(graph, result, sibling, owner, *alt)
                        .is_ok_and(|blocker| blocker.is_none_or(|blocker| blocker == id))
            });
            if let Some(alt) = alternate {
                self.move_label(result, sibling, alt);
                self.move_label(result, id, candidate);
                return;
            }
        }
    }

    fn blocker(
        &self,
        graph: &Graph,
        result: &LayoutResult,
        id: EdgeId,
        owner: NodeId,
        candidate: Candidate,
    ) -> Result<Option<EdgeId>, ()> {
        let bounds = candidate.bounds;
        if !bounds.regular() {
            return Err(());
        }
        if let Some(parent) = graph.node(owner).and_then(|node| node.parent)
            && let Some(&parent) = result.boxes.get(&parent)
            && (bounds.x0 <= parent.origin.x
                || bounds.x1 >= parent.right()
                || bounds.y0 <= parent.origin.y
                || bounds.y1 >= parent.bottom())
        {
            return Err(());
        }

        let mut own_line_available = inline(candidate.position);
        let mut sibling = None;
        for obstacle in self.0.query(bounds) {
            match obstacle {
                Obstacle::Body(node) if is_ancestor(graph, owner, node) => {}
                Obstacle::MovableLabel(edge) | Obstacle::FixedLabel(edge) if edge == id => {}
                Obstacle::Path(edge, _, false) if own_line_available && edge == id => {
                    own_line_available = false;
                }
                Obstacle::MovableLabel(edge)
                    if sibling.is_none()
                        && graph.edge(edge).is_some_and(|edge| edge.source == owner) =>
                {
                    sibling = Some(edge);
                }
                _ => return Err(()),
            }
        }
        Ok(sibling)
    }

    fn move_label(&mut self, result: &mut LayoutResult, id: EdgeId, candidate: Candidate) {
        let label = result
            .edge_labels
            .get_mut(&id)
            .expect("label selected above");
        label.position = candidate.position;
        label.percentage = candidate.fraction;
        result.edge_label_percentage_commits.insert(id);
        self.0.remove(Obstacle::MovableLabel(id));
        self.0.add(Obstacle::FixedLabel(id), candidate.bounds);
    }
}

fn is_ancestor(graph: &Graph, node: NodeId, ancestor: NodeId) -> bool {
    let mut parent = graph.node(node).and_then(|node| node.parent);
    while let Some(id) = parent {
        if id == ancestor {
            return true;
        }
        parent = graph.node(id).and_then(|node| node.parent);
    }
    false
}

fn decoration_box(body: Rect, interior: Rect, position: LabelPosition, size: Size) -> Rect {
    use LabelPosition::*;
    if let Some(rect) = outside_box(body, position, size) {
        return rect;
    }
    let Rect {
        origin: top_left,
        size: body_size,
    } = interior;
    let center = interior.center();
    let x = match position {
        InsideTopLeft | InsideMiddleLeft | InsideBottomLeft | BorderTopLeft | BorderBottomLeft => {
            top_left.x + 5.0
        }
        InsideTopCenter | InsideMiddleCenter | InsideBottomCenter | BorderTopCenter
        | BorderBottomCenter => center.x - size.width / 2.0,
        InsideTopRight | InsideMiddleRight | InsideBottomRight | BorderTopRight
        | BorderBottomRight => top_left.x + (body_size.width - size.width - 5.0),
        BorderLeftTop | BorderLeftMiddle | BorderLeftBottom => top_left.x - size.width / 2.0,
        BorderRightTop | BorderRightMiddle | BorderRightBottom => {
            top_left.x + (body_size.width - size.width / 2.0)
        }
        _ => top_left.x,
    };
    let y = match position {
        InsideTopLeft | InsideTopCenter | InsideTopRight | BorderLeftTop | BorderRightTop => {
            top_left.y + 5.0
        }
        InsideMiddleLeft | InsideMiddleCenter | InsideMiddleRight | BorderLeftMiddle
        | BorderRightMiddle => center.y - size.height / 2.0,
        InsideBottomLeft | InsideBottomCenter | InsideBottomRight | BorderLeftBottom
        | BorderRightBottom => top_left.y + (body_size.height - size.height - 5.0),
        BorderTopLeft | BorderTopCenter | BorderTopRight => top_left.y - size.height / 2.0,
        BorderBottomLeft | BorderBottomCenter | BorderBottomRight => {
            top_left.y + (body_size.height - size.height / 2.0)
        }
        _ => top_left.y,
    };
    Rect {
        origin: Point { x, y },
        size,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use d2_rs_core::{Edge, LayoutOptions, Node};

    #[test]
    fn crowded_bend_moves_only_an_inline_label_on_a_sibling_loop() {
        // D2 v0.10.0 TestSelfLoopLabelCanMoveOneSibling.
        use LabelPosition::{InsideMiddleCenter, UnlockedBottom, UnlockedMiddle};
        for ordinary_edge in [false, true] {
            let mut graph = Graph::default();
            let owner = graph.add_node(Node::new(
                "owner",
                Size {
                    width: 83.0,
                    height: 160.0,
                },
            ));
            let neighbor = graph.add_node(Node::new(
                "neighbor",
                Size {
                    width: 8.0,
                    height: 16.0,
                },
            ));
            let mut result = crate::layout(&graph, &LayoutOptions::default()).unwrap();
            result.boxes.get_mut(&owner).unwrap().origin = Point { x: 298.0, y: 295.0 };
            if ordinary_edge {
                result.boxes.get_mut(&neighbor).unwrap().origin = Point { x: 286.0, y: 402.0 };
            } else {
                result.boxes.remove(&neighbor);
            }
            let mut ids = Vec::new();
            for (width, x, top, bottom, target) in [
                (67.0, 248.0, 364.0, 387.0, owner),
                (
                    86.0,
                    162.0,
                    342.0,
                    410.0,
                    if ordinary_edge { neighbor } else { owner },
                ),
                (59.0, 80.0, 319.0, 433.0, owner),
            ] {
                let id = graph.add_edge(Edge {
                    source: owner,
                    target,
                });
                ids.push(id);
                result.routes.insert(
                    id,
                    vec![
                        Point { x: 298.0, y: top },
                        Point { x, y: top },
                        Point { x, y: bottom },
                        Point {
                            x: result.boxes[&target].origin.x,
                            y: bottom,
                        },
                    ],
                );
                result.edge_labels.insert(
                    id,
                    EdgeLabel {
                        text: "loop label".into(),
                        size: Size {
                            width,
                            height: 21.0,
                        },
                        position: InsideMiddleCenter,
                        percentage: 0.0,
                    },
                );
            }
            clear_bends(&graph, &mut result);
            let placement = |id| {
                let label = &result.edge_labels[&id];
                (label.position, label.percentage)
            };
            let initial = (InsideMiddleCenter, 0.0);
            let expected = if ordinary_edge {
                [initial; 3]
            } else {
                [(UnlockedBottom, 0.5), (UnlockedMiddle, 0.2), initial]
            };
            assert_eq!(
                [placement(ids[0]), placement(ids[1]), placement(ids[2])],
                expected
            );
            assert_eq!(
                result.edge_label_percentage_commits.len(),
                if ordinary_edge { 0 } else { 2 }
            );
        }
    }

    #[test]
    fn animated_self_loop_label_uses_the_moving_icon_shift() {
        // loopLabelConnection feeds IconSize and IconLabelInsets into the same
        // LabelTopLeft the grid route bounds use. Inside positions stay put.
        let mut graph = Graph::default();
        let owner = graph.add_node(Node::new(
            "owner",
            Size {
                width: 40.0,
                height: 40.0,
            },
        ));
        let id = graph.add_edge(Edge {
            source: owner,
            target: owner,
        });
        graph.set_edge_icon_shape(id, Some("circle".to_string()));
        graph.set_edge_icon_animation(
            id,
            Some(d2_rs_core::connection_icon::ConnectionIconAnimation {
                rate: Some(2.0),
                duration_ms: 0,
            }),
        );
        let route = [
            Point { x: 0.0, y: 0.0 },
            Point { x: 0.0, y: -80.0 },
            Point { x: 120.0, y: -80.0 },
            Point { x: 120.0, y: 0.0 },
        ];
        let connection = Connection::new(&graph, id, &route, false);
        let label = EdgeLabel {
            text: "retry".into(),
            size: Size {
                width: 40.0,
                height: 16.0,
            },
            position: LabelPosition::OutsideTopCenter,
            percentage: 0.0,
        };
        let bounds = connection
            .label_bounds(&label, LabelPosition::OutsideTopCenter, 0.0)
            .unwrap();
        let shifted = d2_rs_core::connection_icon::label_top_left(
            &route,
            LabelPosition::OutsideTopCenter,
            2.0,
            0.0,
            label.size,
            d2_rs_core::connection_icon::MovingFootprint::Circle,
            10.0,
            false,
            d2_rs_core::connection_icon::endpoint_insets(2.0, 2.0, 2.0, false, false),
        )
        .unwrap();
        assert_eq!(bounds.x0, shifted.x - 2.0);
        assert_eq!(bounds.y0, shifted.y);
        assert!((shifted.x - 40.0).abs() > 1e-6 || (shifted.y - -88.0).abs() > 1e-6);
    }

    #[test]
    fn short_elbow_caption_uses_endpoint_shape_strokes() {
        // G2137 endpoint witness. Go places the caption at (152, 310) when both
        // shapes have a 15px stroke. Hardcoded 2px endpoint strokes place it
        // at (152, 303.5).
        use d2_rs_core::{EdgeArrows, EdgeStyle};
        let mut graph = Graph::default();
        let source = graph.add_node(Node::new(
            "a",
            Size {
                width: 40.0,
                height: 40.0,
            },
        ));
        let target = graph.add_node(Node::new(
            "b",
            Size {
                width: 40.0,
                height: 40.0,
            },
        ));
        graph.set_node_shape_stroke(source, 15, 0.0);
        graph.set_node_shape_stroke(target, 15, 0.0);
        let id = graph.add_edge(Edge { source, target });
        graph.set_edge_style(
            id,
            EdgeStyle {
                stroke_width: Some("15".into()),
                ..EdgeStyle::default()
            },
        );
        graph.set_edge_arrows(
            id,
            EdgeArrows {
                source: false,
                target: true,
            },
        );
        graph.set_edge_icon(id, Some("icon.svg".into()), None, 0.0);
        graph.set_edge_icon_animation(
            id,
            Some(d2_rs_core::connection_icon::ConnectionIconAnimation {
                rate: Some(2.0),
                duration_ms: 0,
            }),
        );
        let route = [
            Point { x: 129.0, y: 278.0 },
            Point { x: 202.0, y: 278.0 },
            Point { x: 202.0, y: 259.0 },
        ];
        let connection = Connection::new(&graph, id, &route, false);
        let label = EdgeLabel {
            text: "Data in".into(),
            size: Size {
                width: 47.0,
                height: 21.0,
            },
            position: LabelPosition::OutsideBottomCenter,
            percentage: 0.0,
        };
        let bounds = connection
            .label_bounds(&label, LabelPosition::OutsideBottomCenter, 0.0)
            .unwrap();
        // label_bounds applies the 2px text mask on x only.
        assert_eq!(bounds.x0, 150.0);
        assert_eq!(bounds.y0, 310.0);
    }
}
