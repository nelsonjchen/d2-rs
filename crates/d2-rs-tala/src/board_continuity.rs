//! TALA board continuity (v0.10.0 `d2layouts/d2talalayout/board_continuity.go`,
//! `board_alignment.go`, `board_groups.go` and `board_reparent.go`).
//!
//! D2 lays out a step or scenario board on its own, then asks TALA to relate
//! it to the preceding board (`d2lib/d2.go` `LayoutContinuations`). When the
//! boards share visible objects, the current board is translated by one
//! integer offset so those objects keep their positions. On small
//! rectangle-only boards, familiar groups then move back to their old places
//! and the edges are rerouted around the plan (`improveBoardGroups`).
//!
//! The caller describes each board through [`ContinuityBoard`] because the
//! inputs are D2 graph attributes (identifiers, labels, paints) that the TALA
//! layout graph does not carry.
//!
//! A single-leaf edit on a root-only rectangle board instead keeps every
//! old box and route (`continueBoardLeaf`).

mod groups;
mod leaf;
pub mod source;

use crate::{EdgeId, Graph, LabelPosition, LayoutResult, NodeId, Point, Rect};

/// `limits.MaxGraphSize`.
const MAX_GRAPH_SIZE: f64 = 30_000.0;

/// One D2 object of a laid-out board.
#[derive(Clone, Debug)]
pub struct ContinuityObject {
    /// Node in the board's layout result.
    pub node: NodeId,
    /// `Object.AbsID()`.
    pub abs_id: String,
    /// `Object.ID`, the local identifier.
    pub id: String,
    /// `Object.Label.Value`.
    pub label: String,
    /// `Object.Shape.Value`, as authored (empty when unset).
    pub shape: String,
    /// `Object.IsContainer()`.
    pub is_container: bool,
    /// `visibleBoardAnchor`: not hidden by opacity, and it paints a body,
    /// an icon or a visible caption.
    pub visible: bool,
    /// False when the object has `top`, `left` or `near`, or is a grid or
    /// sequence diagram (`boardCanAlign`).
    pub alignable: bool,
    /// SQL table columns (`d2target.SQLTable`): each column's comparable
    /// value and its name label width. `None` for other shapes.
    pub sql_columns: Option<Vec<(String, i64)>>,
    /// Index of the parent object in [`ContinuityBoard::objects`], `None`
    /// for a child of the root.
    pub parent: Option<usize>,
    /// `Object.LabelDimensions` after layout (width, height).
    pub label_size: (i64, i64),
    /// `Object.LabelPosition` after layout.
    pub label_position: Option<LabelPosition>,
    /// `Object.IconPosition` after layout.
    pub icon_position: Option<LabelPosition>,
}

/// One D2 connection of a laid-out board.
#[derive(Clone, Debug)]
pub struct ContinuityEdge {
    /// Edge in the board's layout result and graph.
    pub id: EdgeId,
    /// `Edge.AbsID()`.
    pub abs_id: String,
    /// Source object index in [`ContinuityBoard::objects`].
    pub source: usize,
    /// Destination object index in [`ContinuityBoard::objects`].
    pub target: usize,
    /// `Edge.SrcArrow`.
    pub source_arrow: bool,
    /// `Edge.DstArrow`.
    pub target_arrow: bool,
    /// `Edge.Index`.
    pub index: i64,
}

/// One laid-out board, as `ContinueBoard` reads it.
#[derive(Clone, Debug, Default)]
pub struct ContinuityBoard {
    /// Root gates of `ContinueBoard`/`boardCanAlign`: a whole layout whose
    /// root has no position, near, size, grid, sequence or legend.
    pub root_alignable: bool,
    /// `Root.Direction.Value`, the authored root direction (empty when unset).
    pub direction: String,
    /// `Data["tala-seeds"]`, compared for equality.
    pub tala_seeds: Option<String>,
    /// `Graph.Objects` in order.
    pub objects: Vec<ContinuityObject>,
    /// `Graph.Edges` in order.
    pub edges: Vec<ContinuityEdge>,
    /// The D2 attribute part of `groupBoardSupported`: rectangle root and
    /// objects without direction, language, z-index, hidden opacity, sized
    /// containers or refinement styles (`supportsRefinementStyles`), and
    /// plain edges. The geometry part is checked here.
    pub group_supported: bool,
    /// The D2 attribute part of `boardLeafSupported`: the attributes of
    /// [`Self::group_supported`] plus visible connection strokes.
    pub leaf_supported: bool,
}

/// `ContinueBoard`: relate `current` to `previous` and report whether the
/// boards share layout coordinates (`Diagram.LayoutContinuity`).
///
/// `current_graph` is the TALA input that produced `current_layout`; group
/// moves reroute edges on it.
pub fn continue_board(
    previous: &ContinuityBoard,
    previous_layout: &LayoutResult,
    current: &ContinuityBoard,
    current_graph: &Graph,
    current_layout: &mut LayoutResult,
) -> bool {
    if previous.direction != current.direction
        || previous.tala_seeds != current.tala_seeds
        || !board_can_align(previous, previous_layout)
        || !board_can_align(current, current_layout)
    {
        return false;
    }
    if leaf::continue_board_leaf(previous, previous_layout, current, current_layout) {
        return true;
    }
    align_board(
        previous,
        previous_layout,
        current,
        current_graph,
        current_layout,
    )
}

/// `boardAnchor`: indices into the previous and current object lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Anchor {
    old: usize,
    current: usize,
}

#[derive(Clone, Copy)]
struct OffsetRange {
    min_x: f64,
    max_x: f64,
    min_y: f64,
    max_y: f64,
}

fn full_offset_range() -> OffsetRange {
    OffsetRange {
        min_x: -2.0 * MAX_GRAPH_SIZE,
        max_x: 2.0 * MAX_GRAPH_SIZE,
        min_y: -2.0 * MAX_GRAPH_SIZE,
        max_y: 2.0 * MAX_GRAPH_SIZE,
    }
}

/// The boxes of every object of `board`, in object order.
fn board_boxes(board: &ContinuityBoard, layout: &LayoutResult) -> Option<Vec<Rect>> {
    board
        .objects
        .iter()
        .map(|object| layout.boxes.get(&object.node).copied())
        .collect()
}

fn align_board(
    previous: &ContinuityBoard,
    previous_layout: &LayoutResult,
    current: &ContinuityBoard,
    current_graph: &Graph,
    current_layout: &mut LayoutResult,
) -> bool {
    let anchors = board_anchors(previous, current);
    if anchors.is_empty() {
        return false;
    }
    let (Some(old_boxes), Some(new_boxes)) = (
        board_boxes(previous, previous_layout),
        board_boxes(current, current_layout),
    ) else {
        return false;
    };
    let offsets = anchors
        .iter()
        .map(|anchor| anchor_offset(previous, &old_boxes, current, &new_boxes, *anchor))
        .collect::<Vec<_>>();
    let bounds = offset_bounds(current, current_layout);
    let (dx, dy) = select_offset(&offsets, bounds);
    let mut aligned = dx != 0.0 || dy != 0.0;
    if aligned {
        shift_board(current, current_layout, dx, dy);
    } else {
        aligned = offsets
            .iter()
            .any(|offset| offset.x == 0.0 && offset.y == 0.0);
    }
    if groups::improve_board_groups(
        previous,
        previous_layout,
        &old_boxes,
        current,
        current_graph,
        current_layout,
        &anchors,
    ) {
        return true;
    }
    aligned
}

fn board_leaf_point(point: Point) -> bool {
    point.x.abs() <= MAX_GRAPH_SIZE && point.y.abs() <= MAX_GRAPH_SIZE
}

fn board_leaf_dimension(value: f64) -> bool {
    (1.0..=MAX_GRAPH_SIZE).contains(&value)
}

/// `decorationPixels`: the exporter truncates the origin and the
/// dimensions independently (`image.Rect` canonicalizes).
fn decoration_pixels(rect: Rect) -> (i64, i64, i64, i64) {
    let (x, y) = (rect.origin.x as i64, rect.origin.y as i64);
    let (x1, y1) = (x + rect.size.width as i64, y + rect.size.height as i64);
    (x.min(x1), y.min(y1), x.max(x1), y.max(y1))
}

/// `boardPortTouches`: the port lies within one pixel of the rectangular
/// body the exporter paints.
pub(crate) fn board_port_touches(rect: Rect, point: Point) -> bool {
    let (min_x, min_y, max_x, max_y) = decoration_pixels(rect);
    let dx = (min_x as f64 - point.x).max(point.x - max_x as f64);
    let dy = (min_y as f64 - point.y).max(point.y - max_y as f64);
    dx.max(dy).abs() <= 1.0
}

/// `translatedBoardRoute`.
fn translated_route(route: &[Point], dx: f64, dy: f64) -> Vec<Point> {
    route
        .iter()
        .map(|point| Point {
            x: point.x + dx,
            y: point.y + dy,
        })
        .collect()
}

/// `boardCanAlign`. The D2 tree-consistency walk holds by construction for
/// a lowered board.
fn board_can_align(board: &ContinuityBoard, layout: &LayoutResult) -> bool {
    if !board.root_alignable
        || board.objects.is_empty()
        || board.objects.len() > 256
        || board.edges.len() > 256
    {
        return false;
    }
    for object in &board.objects {
        let Some(rect) = layout.boxes.get(&object.node) else {
            return false;
        };
        if !object.alignable
            || !board_leaf_point(rect.origin)
            || !board_leaf_dimension(rect.size.width)
            || !board_leaf_dimension(rect.size.height)
        {
            return false;
        }
    }
    let mut points = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    for edge in &board.edges {
        let Some(route) = layout.routes.get(&edge.id) else {
            return false;
        };
        if !seen.insert(edge.id) || route.len() < 2 || route.len() > 4096 - points {
            return false;
        }
        points += route.len();
        if !route.iter().copied().all(board_leaf_point) {
            return false;
        }
    }
    can_shift(board, layout, 0.0, 0.0)
}

/// `boardAnchors`: surviving visible leaves by full path; otherwise a
/// uniquely named, unchanged leaf that moved between containers; otherwise
/// the surviving containers.
fn board_anchors(previous: &ContinuityBoard, current: &ContinuityBoard) -> Vec<Anchor> {
    use std::collections::BTreeMap;
    let mut old = BTreeMap::new();
    let mut old_local: BTreeMap<String, Option<usize>> = BTreeMap::new();
    let mut new_local: BTreeMap<String, usize> = BTreeMap::new();
    for (index, object) in previous.objects.iter().enumerate() {
        old.insert(object.abs_id.to_lowercase(), index);
        let key = object.id.to_lowercase();
        if let Some(slot) = old_local.get_mut(&key) {
            *slot = None;
        } else {
            old_local.insert(key, Some(index));
        }
    }
    for object in &current.objects {
        *new_local.entry(object.id.to_lowercase()).or_default() += 1;
    }
    let (mut leaves, mut moved, mut containers) = (Vec::new(), Vec::new(), Vec::new());
    for (index, object) in current.objects.iter().enumerate() {
        if !object.visible {
            continue;
        }
        if let Some(peer) = old.get(&object.abs_id.to_lowercase()).copied() {
            let old_object = &previous.objects[peer];
            if !old_object.visible || object.is_container != old_object.is_container {
                continue;
            }
            let anchor = Anchor {
                old: peer,
                current: index,
            };
            if object.is_container {
                containers.push(anchor);
            } else {
                leaves.push(anchor);
            }
            continue;
        }
        let key = object.id.to_lowercase();
        if let Some(Some(peer)) = old_local.get(&key).copied() {
            let old_object = &previous.objects[peer];
            if new_local.get(&key) == Some(&1)
                && !old_object.is_container
                && !object.is_container
                && old_object.label == object.label
                && old_object.shape == object.shape
                && old_object.visible
            {
                moved.push(Anchor {
                    old: peer,
                    current: index,
                });
            }
        }
    }
    if !leaves.is_empty() {
        leaves
    } else if !moved.is_empty() {
        moved
    } else {
        containers
    }
}

/// `SQLTable.AppendsRowsTo`: `table` keeps every row of `old` and appends
/// rows no wider than the old names, at the same row pitch.
fn appends_rows_to(
    table: Option<&Vec<(String, i64)>>,
    old: Option<&Vec<(String, i64)>>,
    old_height: i64,
    new_height: i64,
) -> bool {
    let (Some(table), Some(old)) = (table, old) else {
        return false;
    };
    if table.len() <= old.len() || old_height <= 0 {
        return false;
    }
    if old_height as f64 / (old.len() + 1) as f64 != new_height as f64 / (table.len() + 1) as f64 {
        return false;
    }
    if old.is_empty() {
        return true;
    }
    if old
        .iter()
        .map(|column| &column.0)
        .ne(table[..old.len()].iter().map(|column| &column.0))
    {
        return false;
    }
    let widest = old.iter().map(|column| column.1).max().unwrap_or(0);
    table[old.len()..].iter().all(|column| column.1 <= widest)
}

/// `anchorOffset`: the offset that keeps the exported box centre, or the
/// table top when appended rows leave the old rows in place.
fn anchor_offset(
    previous: &ContinuityBoard,
    old_boxes: &[Rect],
    current: &ContinuityBoard,
    new_boxes: &[Rect],
    anchor: Anchor,
) -> Point {
    let (old_object, new_object) = (
        &previous.objects[anchor.old],
        &current.objects[anchor.current],
    );
    let (old, new) = (old_boxes[anchor.old], new_boxes[anchor.current]);
    let trunc = |value: f64| value as i64;
    let mut dy = (trunc(old.origin.y) - trunc(new.origin.y)) as f64;
    let (old_height, new_height) = (trunc(old.size.height), trunc(new.size.height));
    let stable_rows = appends_rows_to(
        new_object.sql_columns.as_ref(),
        old_object.sql_columns.as_ref(),
        old_height,
        new_height,
    ) || appends_rows_to(
        old_object.sql_columns.as_ref(),
        new_object.sql_columns.as_ref(),
        new_height,
        old_height,
    );
    if trunc(old.size.width) != trunc(new.size.width) || !stable_rows {
        dy += (old_height - new_height) as f64 / 2.0;
    }
    Point {
        x: (trunc(old.origin.x) - trunc(new.origin.x)) as f64
            + (trunc(old.size.width) - trunc(new.size.width)) as f64 / 2.0,
        y: dy,
    }
}

/// `selectBoardOffset`: prefer the candidate that keeps the most anchor
/// centres fixed within the original travel, then less travel, then the
/// smaller shift.
fn select_offset(offsets: &[Point], bounds: OffsetRange) -> (f64, f64) {
    if offsets.is_empty() {
        return (0.0, 0.0);
    }
    let original = offsets
        .iter()
        .map(|offset| offset.x.abs() + offset.y.abs())
        .sum::<f64>();
    if original == 0.0 {
        return (0.0, 0.0);
    }
    let mut xs = offsets.iter().map(|offset| offset.x).collect::<Vec<_>>();
    let mut ys = offsets.iter().map(|offset| offset.y).collect::<Vec<_>>();
    xs.sort_by(f64::total_cmp);
    ys.sort_by(f64::total_cmp);
    let mid =
        |values: &[f64]| values[(values.len() - 1) / 2].max(values[values.len() / 2].min(0.0));
    let (mx, my) = (mid(&xs), mid(&ys));
    let mut candidates = vec![Point::default()];
    for x in [mx.floor(), mx.ceil()] {
        for y in [my.floor(), my.ceil()] {
            candidates.push(Point { x, y });
        }
    }
    for offset in offsets {
        if offset.x == offset.x.trunc() && offset.y == offset.y.trunc() {
            candidates.push(*offset);
        }
    }
    let (mut dx, mut dy) = (0.0f64, 0.0f64);
    let (mut best_fixed, mut best_travel) = (-1i64, original);
    for candidate in candidates {
        let x = bounds.min_x.max(bounds.max_x.min(candidate.x));
        let y = bounds.min_y.max(bounds.max_y.min(candidate.y));
        let mut fixed = 0i64;
        let mut total = 0.0;
        for offset in offsets {
            if offset.x == x && offset.y == y {
                fixed += 1;
            }
            total += (offset.x - x).abs() + (offset.y - y).abs();
        }
        if total > original {
            continue;
        }
        let (shift, best_shift) = (x.abs() + y.abs(), dx.abs() + dy.abs());
        if fixed > best_fixed
            || fixed == best_fixed
                && (total < best_travel
                    || total == best_travel
                        && (shift < best_shift
                            || shift == best_shift && (x < dx || x == dx && y < dy)))
        {
            (best_fixed, best_travel, dx, dy) = (fixed, total, x, y);
        }
    }
    (dx, dy)
}

/// `boardOffsetBounds`: keep everything inside the canvas limits and never
/// move a fractional box origin across zero, where the exporter's
/// truncation would separate it from its routes.
fn offset_bounds(board: &ContinuityBoard, layout: &LayoutResult) -> OffsetRange {
    let mut range = full_offset_range();
    fn include(value: f64, extent: f64, shape: bool, low: &mut f64, high: &mut f64) {
        *low = low.max((-MAX_GRAPH_SIZE - value).ceil());
        *high = high.min((MAX_GRAPH_SIZE - value - extent).floor());
        if shape && value.trunc() != value {
            if value > 0.0 {
                *low = low.max(-value.floor());
            } else {
                *high = high.min(-value.ceil());
            }
        }
    }
    for object in &board.objects {
        if let Some(rect) = layout.boxes.get(&object.node) {
            include(
                rect.origin.x,
                rect.size.width,
                true,
                &mut range.min_x,
                &mut range.max_x,
            );
            include(
                rect.origin.y,
                rect.size.height,
                true,
                &mut range.min_y,
                &mut range.max_y,
            );
        }
    }
    for edge in &board.edges {
        for point in layout.routes.get(&edge.id).into_iter().flatten() {
            include(point.x, 0.0, false, &mut range.min_x, &mut range.max_x);
            include(point.y, 0.0, false, &mut range.min_y, &mut range.max_y);
        }
    }
    range
}

fn can_shift(board: &ContinuityBoard, layout: &LayoutResult, dx: f64, dy: f64) -> bool {
    let range = offset_bounds(board, layout);
    dx == dx.trunc()
        && dy == dy.trunc()
        && dx >= range.min_x
        && dx <= range.max_x
        && dy >= range.min_y
        && dy <= range.max_y
}

/// `shiftBoardObjects`.
fn shift_board(board: &ContinuityBoard, layout: &mut LayoutResult, dx: f64, dy: f64) {
    for object in &board.objects {
        if let Some(rect) = layout.boxes.get_mut(&object.node) {
            rect.origin.x += dx;
            rect.origin.y += dy;
        }
    }
    for edge in &board.edges {
        for point in layout.routes.get_mut(&edge.id).into_iter().flatten() {
            point.x += dx;
            point.y += dy;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Size;

    pub(super) fn object(node: u32, abs_id: &str) -> ContinuityObject {
        ContinuityObject {
            node: NodeId(node),
            abs_id: abs_id.into(),
            id: abs_id.rsplit('.').next().unwrap().into(),
            label: String::new(),
            shape: String::new(),
            is_container: false,
            visible: true,
            alignable: true,
            sql_columns: None,
            parent: None,
            label_size: (0, 0),
            label_position: None,
            icon_position: None,
        }
    }

    pub(super) fn empty() -> LayoutResult {
        LayoutResult {
            node_motion_offsets: Default::default(),
            content_aspect_ratios: Default::default(),
            removed_edges: Default::default(),
            source_edge_storage: Default::default(),
            synthetic_root: None,
            route_curves: Default::default(),
            sequence_lifelines: Vec::new(),
            sequence_v2: Default::default(),
            edge_label_percentage_commits: Default::default(),
            boxes: Default::default(),
            routes: Default::default(),
            edge_labels: Default::default(),
            node_labels: Default::default(),
            report: crate::LayoutReport {
                selected_seed: 0,
                selected_pass: 0,
                score: Default::default(),
                improvement_passes: 0,
                candidates: Vec::new(),
                warnings: Vec::new(),
            },
        }
    }

    // TestBoardOffsetVotingAndRounding (board_alignment_test.go).
    #[test]
    fn board_offset_voting_and_rounding() {
        for (offsets, want) in [
            (vec![25.0f64, -500.0, 25.0], 25.0),
            (vec![0.0, 1.0, 2.0, 3.0, 1000.0, 1000.0], 2.0),
            (vec![-2.5, -2.5, 90.5], -2.0),
            (vec![9.0, -9.0], -9.0),
            (vec![-1.5, 1.5], 0.0),
        ] {
            let mut old_boxes = Vec::new();
            let mut new_boxes = Vec::new();
            let mut board = ContinuityBoard::default();
            for (index, offset) in offsets.iter().copied().enumerate() {
                old_boxes.push(Rect {
                    origin: Point {
                        x: offset.trunc(),
                        y: 0.0,
                    },
                    size: Size {
                        width: 20.0 + 2.0 * (offset - offset.trunc()),
                        height: 20.0,
                    },
                });
                new_boxes.push(Rect {
                    origin: Point::default(),
                    size: Size {
                        width: 20.0,
                        height: 20.0,
                    },
                });
                board
                    .objects
                    .push(object(index as u32, &format!("n{index}")));
            }
            for reversed in [false, true] {
                let mut pairs = (0..offsets.len())
                    .map(|index| Anchor {
                        old: index,
                        current: index,
                    })
                    .collect::<Vec<_>>();
                if reversed {
                    pairs.reverse();
                }
                let offsets = pairs
                    .iter()
                    .map(|anchor| anchor_offset(&board, &old_boxes, &board, &new_boxes, *anchor))
                    .collect::<Vec<_>>();
                assert_eq!(
                    select_offset(&offsets, full_offset_range()),
                    (want, 0.0),
                    "{offsets:?}"
                );
            }
        }
    }

    // TestBoardAnchorsPreferScopedIdentity, reduced to the identity rules.
    #[test]
    fn board_anchors_prefer_scoped_identity() {
        let mut old_worker = object(1, "source.Worker");
        let mut new_worker = object(1, "target.worker");
        old_worker.label = "Process order".into();
        new_worker.label = "Process order".into();
        let mut previous = ContinuityBoard {
            objects: vec![object(0, "source"), old_worker],
            ..ContinuityBoard::default()
        };
        let mut current = ContinuityBoard {
            objects: vec![object(0, "target"), new_worker],
            ..ContinuityBoard::default()
        };
        previous.objects[0].is_container = true;
        current.objects[0].is_container = true;
        let anchors = board_anchors(&previous, &current);
        assert_eq!(anchors.len(), 1);
        assert_eq!(previous.objects[anchors[0].old].abs_id, "source.Worker");
        current.objects[1].label = "Different job".into();
        assert!(board_anchors(&previous, &current).is_empty());
        current.objects[1].label = "Process order".into();
        previous.objects.push(object(2, "other.worker"));
        assert!(board_anchors(&previous, &current).is_empty());
        previous.objects.push(object(3, "API"));
        current.objects.push(object(3, "api"));
        let anchors = board_anchors(&previous, &current);
        assert_eq!(anchors.len(), 1);
        assert_eq!(current.objects[anchors[0].current].abs_id, "api");
        current.objects[2].visible = false;
        assert!(board_anchors(&previous, &current).is_empty());
    }

    #[test]
    fn rigid_alignment_translates_boxes_and_routes() {
        let rect = |x: f64, y: f64| Rect {
            origin: Point { x, y },
            size: Size {
                width: 40.0,
                height: 30.0,
            },
        };
        let mut previous_layout = empty();
        previous_layout.boxes.insert(NodeId(0), rect(100.0, 50.0));
        let mut current_layout = empty();
        current_layout.boxes.insert(NodeId(0), rect(0.0, 0.0));
        current_layout.boxes.insert(NodeId(1), rect(0.0, 100.0));
        current_layout.routes.insert(
            EdgeId(0),
            vec![Point { x: 20.0, y: 30.0 }, Point { x: 20.0, y: 100.0 }],
        );
        let previous = ContinuityBoard {
            root_alignable: true,
            objects: vec![object(0, "a")],
            ..ContinuityBoard::default()
        };
        let current = ContinuityBoard {
            root_alignable: true,
            objects: vec![object(0, "a"), object(1, "b")],
            edges: vec![ContinuityEdge {
                id: EdgeId(0),
                abs_id: "(a -> b)[0]".into(),
                source: 0,
                target: 1,
                source_arrow: false,
                target_arrow: true,
                index: 0,
            }],
            ..ContinuityBoard::default()
        };
        assert!(continue_board(
            &previous,
            &previous_layout,
            &current,
            &Graph::default(),
            &mut current_layout
        ));
        assert_eq!(
            current_layout.boxes[&NodeId(1)].origin,
            Point { x: 100.0, y: 150.0 }
        );
        assert_eq!(
            current_layout.routes[&EdgeId(0)][0],
            Point { x: 120.0, y: 80.0 }
        );
    }

    #[test]
    fn port_touch_uses_exported_pixels() {
        let rect = Rect {
            origin: Point { x: 10.6, y: 20.2 },
            size: Size {
                width: 30.9,
                height: 10.0,
            },
        };
        // Exported body: (10, 20) to (40, 30).
        assert!(board_port_touches(rect, Point { x: 41.0, y: 25.0 }));
        assert!(!board_port_touches(rect, Point { x: 41.5, y: 25.0 }));
        assert!(board_port_touches(rect, Point { x: 25.0, y: 19.0 }));
        assert!(!board_port_touches(rect, Point { x: 25.0, y: 25.0 }));
    }
}
