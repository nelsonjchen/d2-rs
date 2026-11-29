// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! packing/score.go at v0.10.0: BinPack's lexicographic packing score.
//!
//! Readability and an attainable authored frame take precedence over
//! compactness: measured fixed exterior captions and icons that cover another
//! tile, then captions that cover each other, then the excess area outside an
//! authored grid frame, and only then the footprint.
use super::binpack_traversal::PackingNodeRef;
use super::checked_bounds::BoundsFailure;
use super::*;
use std::cmp::Ordering;

/// layoutgraph.NodeGap.
const NODE_GAP: f64 = 20.0;
/// packing.subgraphSquareDampener.
const SUBGRAPH_SQUARE_DAMPENER: f64 = 0.5;

/// Go `cmp.Compare` for float64: NaN orders before every other value and
/// equals NaN.
fn go_compare(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        _ => a.partial_cmp(&b).expect("ordered non-NaN floats"),
    }
}

/// Go math.Pow(x, 2). math.Pow handles NaN before its exponentiation path and
/// returns math.NaN()'s payload, including the infinity-minus-infinity case.
fn go_square(value: f64) -> f64 {
    if value.is_nan() {
        f64::from_bits(0x7ff8_0000_0000_0001)
    } else {
        value * value
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PackingScore {
    pub(super) decoration_body_overlaps: i64,
    pub(super) decoration_pairs: i64,
    pub(super) excess_area: f64,
    pub(super) footprint: f64,
}

impl PackingScore {
    /// worstPackingScore.
    pub(super) const WORST: Self = Self {
        decoration_body_overlaps: i64::MAX,
        decoration_pairs: i64::MAX,
        excess_area: f64::INFINITY,
        footprint: f64::INFINITY,
    };

    /// packingScore.compare.
    pub(super) fn compare(&self, other: &Self) -> Ordering {
        self.decoration_body_overlaps
            .cmp(&other.decoration_body_overlaps)
            .then(self.decoration_pairs.cmp(&other.decoration_pairs))
            .then_with(|| go_compare(self.excess_area, other.excess_area))
            .then_with(|| go_compare(self.footprint, other.footprint))
    }

    /// packingScore.usable.
    pub(super) fn usable(&self) -> bool {
        self.footprint < f64::INFINITY && self.excess_area < f64::INFINITY
    }
}

impl Default for PackingScore {
    fn default() -> Self {
        Self {
            decoration_body_overlaps: 0,
            decoration_pairs: 0,
            excess_area: 0.0,
            footprint: 0.0,
        }
    }
}

/// packedDecoration: a measured caption or icon keeps its offset from its
/// owner during rigid packing trials.
#[derive(Clone, Copy, Debug)]
struct PackedDecoration {
    owner: NodeId,
    offset: Point,
    size: Size,
}

#[derive(Clone, Debug, Default)]
struct DecorationGroup {
    bodies: Vec<NodeId>,
    decorations: Vec<PackedDecoration>,
}

#[derive(Clone, Debug, Default)]
struct DecorationComparisons {
    first: DecorationGroup,
    second: DecorationGroup,
    split: bool,
}

#[derive(Clone, Debug, Default)]
pub(super) struct PackingFrame {
    use_canvas_bounds: bool,
    decorated_canvas: bool,
    horizontal: bool,
    desired: f64,
    reserved: f64,
    grid_width: f64,
    grid_height: f64,
    decorations: DecorationComparisons,
}

/// geo.Box.Overlaps.
fn boxes_overlap(a: Point, a_size: Size, b: Point, b_size: Size) -> bool {
    a.x < b.x + b_size.width
        && a.x + a_size.width > b.x
        && a.y < b.y + b_size.height
        && a.y + a_size.height > b.y
}

impl ArenaGraph {
    fn score_label_outside(position: LabelPosition) -> bool {
        Self::label_position_is_outside(position)
    }

    fn score_rectangular(shape: ShapeKind) -> bool {
        matches!(
            shape,
            ShapeKind::Rectangle
                | ShapeKind::Square
                | ShapeKind::RealSquare
                | ShapeKind::Image
                | ShapeKind::Text
                | ShapeKind::Code
                | ShapeKind::Class
                | ShapeKind::SqlTable
        )
    }

    /// Node.HasIconDecoration.
    fn score_icon_decoration(node: &ArenaNode) -> bool {
        node.has_icon && node.shape != ShapeKind::Image
    }

    /// A fixed exterior icon: HasIconDecoration, Icon.PositionFixed and an
    /// outside Icon.Position.
    fn score_fixed_outside_icon(node: &ArenaNode) -> Option<LabelPosition> {
        if !Self::score_icon_decoration(node) || !node.icon_position_fixed {
            return None;
        }
        node.icon_position
            .filter(|&position| Self::score_label_outside(position))
    }

    /// captionTile: a fixed caption moves with its tile, including when the
    /// tile carries an icon or moves alongside a near peer in the same rigid
    /// component. Vessels are never caption tiles.
    pub(super) fn score_caption_tile(&self, node: PackingNodeRef) -> bool {
        let PackingNodeRef::Node(id) = node else {
            return false;
        };
        let n = &self.nodes[id.0 as usize];
        !n.is_container
            && n.edges.is_empty()
            && n.hierarchy.is_none()
            && n.cluster.is_none()
            && n.sequence.is_none()
            && !n.is_invisible
            && !n.is_3d
            && !n.is_multiple
            && Self::score_rectangular(n.shape)
    }

    /// plainTile.
    fn score_plain_tile(&self, node: PackingNodeRef) -> bool {
        let PackingNodeRef::Node(id) = node else {
            return false;
        };
        let n = &self.nodes[id.0 as usize];
        !n.has_icon && n.nears.is_empty() && self.score_caption_tile(node)
    }

    fn score_node(&self, node: PackingNodeRef) -> Option<(NodeId, &ArenaNode)> {
        match node {
            PackingNodeRef::Node(id) => Some((id, &self.nodes[id.0 as usize])),
            _ => None,
        }
    }

    /// The node's label as (position, fixed, size), when it has one.
    fn score_label(node: &ArenaNode) -> Option<(LabelPosition, bool, Size)> {
        node.label_size
            .map(|size| (node.label_position, node.label_position_fixed, size))
    }

    pub(super) fn score_fixed_outside_label(node: &ArenaNode) -> bool {
        Self::score_label(node)
            .is_some_and(|(position, fixed, _)| fixed && Self::score_label_outside(position))
    }

    /// packingFrame.canCompareDecorations: a frame's walls constrain label
    /// positions that are still automatic. Score its plain tiles there; the
    /// canvas can also compare icons and near groups.
    fn score_can_compare_decorations(&self, frame: &PackingFrame, node: PackingNodeRef) -> bool {
        if !self.score_caption_tile(node) {
            return false;
        }
        let PackingNodeRef::Node(id) = node else {
            return false;
        };
        let n = &self.nodes[id.0 as usize];
        frame.decorated_canvas || !n.has_icon && n.nears.is_empty()
    }

    /// newPackingFrame.
    pub(super) fn new_packing_frame(
        &self,
        root: Option<NodeId>,
        children: &[Option<PackingNodeRef>],
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<PackingFrame, limits::Error> {
        let edgeless = self.edge_order.is_empty();
        let mut frame = PackingFrame {
            use_canvas_bounds: root.is_none(),
            decorated_canvas: root.is_none() && edgeless,
            ..PackingFrame::default()
        };
        let child = |node: Option<PackingNodeRef>| {
            node.expect("runtime error: invalid memory address or nil pointer dereference")
        };
        // Fixed decorations are sufficient for comparing these positions only
        // while unplaced captions cannot compete for space around multiple
        // tiles.
        if frame.decorated_canvas {
            let mut unplaced = 0;
            for &node in children {
                guard.step()?;
                let Some((_, n)) = self.score_node(child(node)) else {
                    continue;
                };
                let Some((_, fixed, label)) = Self::score_label(n) else {
                    continue;
                };
                if !fixed && (label.width > n.rect.size.width || label.height > n.rect.size.height)
                {
                    unplaced += 1;
                    if unplaced > 1 || Self::score_fixed_outside_icon(n).is_some() {
                        frame.decorated_canvas = false;
                        break;
                    }
                }
            }
        }
        for &node in children {
            guard.step()?;
            let node = child(node);
            let metadata = self.score_node(node).map(|(_, n)| n);
            // The canvas is cropped to the visible tiles. Other components can
            // carry decorations or links that the footprint score cannot
            // protect.
            if frame.use_canvas_bounds
                && (!self.score_plain_tile(node)
                    || metadata
                        .and_then(Self::score_label)
                        .is_some_and(|(position, _, label)| {
                            let n = metadata.expect("labelled node");
                            Self::score_label_outside(position)
                                || label.width > n.rect.size.width
                                || label.height > n.rect.size.height
                        }))
            {
                frame.use_canvas_bounds = false;
            }
            if metadata.is_some_and(Self::score_fixed_outside_label)
                && self.score_can_compare_decorations(&frame, node)
            {
                let group = self.new_decoration_group(&frame, children, root, guard)?;
                frame.decorations = DecorationComparisons {
                    first: group.clone(),
                    second: group,
                    split: false,
                };
                break;
            }
        }
        let Some(root) = root else {
            return Ok(frame);
        };
        let root_node = &self.nodes[root.0 as usize];
        if root_node.desired_width.is_none() && root_node.desired_height.is_none() {
            return Ok(frame);
        }
        let both = root_node.desired_width.is_some() && root_node.desired_height.is_some();
        if !both {
            frame.horizontal = root_node.desired_width.is_some();
            frame.desired = if frame.horizontal {
                root_node.desired_width
            } else {
                root_node.desired_height
            }
            .expect("one desired dimension");
        }
        if !Self::score_rectangular(root_node.shape) || children.len() < 2 {
            return Ok(frame);
        }
        let mut needed = (children.len() - 1) as f64 * NODE_GAP;
        let first = self
            .score_node(child(children[0]))
            .map(|(_, n)| n.rect.size);
        for &node in children {
            guard.step()?;
            let node = child(node);
            if !self.score_plain_tile(node) {
                return Ok(frame);
            }
            let (_, n) = self.score_node(node).expect("plain tiles are nodes");
            if n.fixed_top_left.is_some()
                || Self::score_label(n)
                    .is_some_and(|(position, _, _)| Self::score_label_outside(position))
            {
                return Ok(frame);
            }
            let first = first.expect("the first child is a plain tile");
            if both && (n.rect.size.width != first.width || n.rect.size.height != first.height) {
                return Ok(frame);
            }
            needed += if frame.horizontal {
                n.rect.size.width
            } else {
                n.rect.size.height
            };
        }
        let padding = self.shape_fit_padding(root);
        let first = first.expect("the first child is a plain tile");
        if both {
            let width =
                root_node.desired_width.expect("desired width") - padding.left - padding.right;
            let height =
                root_node.desired_height.expect("desired height") - padding.top - padding.bottom;
            let columns = ((width + NODE_GAP) / (first.width + NODE_GAP)).floor();
            let rows = ((height + NODE_GAP) / (first.height + NODE_GAP)).floor();
            if columns >= 1.0 && rows >= 1.0 && columns * rows >= children.len() as f64 {
                frame.grid_width = width;
                frame.grid_height = height;
            }
            return Ok(frame);
        }
        let available = if frame.horizontal {
            frame.desired - padding.left - padding.right
        } else {
            frame.desired - padding.top - padding.bottom
        };
        if needed <= available {
            frame.reserved = available;
        }
        Ok(frame)
    }

    /// packingFrame.newDecorationGroup.
    fn new_decoration_group(
        &self,
        frame: &PackingFrame,
        nodes: &[Option<PackingNodeRef>],
        root: Option<NodeId>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<DecorationGroup, limits::Error> {
        let mut group = DecorationGroup::default();
        for &node in nodes {
            guard.step()?;
            let node =
                node.expect("runtime error: invalid memory address or nil pointer dereference");
            if self.packing_raw_container(node) != root.map(PackingNodeRef::Node)
                || !self.score_can_compare_decorations(frame, node)
            {
                continue;
            }
            let (id, n) = self.score_node(node).expect("caption tiles are nodes");
            let origin = self
                .position(id)
                .expect("runtime error: invalid memory address or nil pointer dereference");
            group.bodies.push(id);
            let mut add = |position: LabelPosition, size: Size| {
                let p = labels::point_on_box(
                    position,
                    Rect {
                        origin,
                        size: n.rect.size,
                    },
                    size,
                );
                group.decorations.push(PackedDecoration {
                    owner: id,
                    offset: Point {
                        x: p.x - origin.x,
                        y: p.y - origin.y,
                    },
                    size,
                });
            };
            if Self::score_fixed_outside_label(n) {
                let (position, _, size) = Self::score_label(n).expect("fixed label");
                add(position, size);
            }
            if let Some(position) = Self::score_fixed_outside_icon(n) {
                let size = labels::icon_size_for_box(n.rect.size, position).ceil();
                add(
                    position,
                    Size {
                        width: size,
                        height: size,
                    },
                );
            }
        }
        Ok(group)
    }

    /// packingFrame.forCandidates. Already packed bodies keep their relative
    /// positions; when comparing translations, only intersections between the
    /// moving and stationary sets can change.
    pub(super) fn packing_frame_for_candidates(
        &self,
        frame: &PackingFrame,
        packed: &[Option<PackingNodeRef>],
        moving: &[Option<PackingNodeRef>],
        root: Option<NodeId>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<PackingFrame, limits::Error> {
        if frame.decorations.first.decorations.is_empty() {
            return Ok(frame.clone());
        }
        let stationary = self.new_decoration_group(frame, packed, root, guard)?;
        let translated = self.new_decoration_group(frame, moving, root, guard)?;
        let mut frame = frame.clone();
        frame.decorations = DecorationComparisons {
            first: stationary,
            second: translated,
            split: true,
        };
        Ok(frame)
    }

    fn decoration_box(&self, decoration: &PackedDecoration) -> Point {
        let origin = self
            .position(decoration.owner)
            .expect("runtime error: invalid memory address or nil pointer dereference");
        Point {
            x: origin.x + decoration.offset.x,
            y: origin.y + decoration.offset.y,
        }
    }

    fn count_decoration_body_overlaps(
        &self,
        decorations: &[PackedDecoration],
        bodies: &[NodeId],
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<i64, limits::Error> {
        let mut count = 0;
        for decoration in decorations {
            guard.step()?;
            let caption = self.decoration_box(decoration);
            for &body in bodies {
                guard.step()?;
                if body == decoration.owner {
                    continue;
                }
                let origin = self
                    .position(body)
                    .expect("runtime error: invalid memory address or nil pointer dereference");
                if boxes_overlap(
                    caption,
                    decoration.size,
                    origin,
                    self.nodes[body.0 as usize].rect.size,
                ) {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// decorationComparisons.count.
    fn decoration_body_overlap_count(
        &self,
        pairs: &DecorationComparisons,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<i64, limits::Error> {
        let count = self.count_decoration_body_overlaps(
            &pairs.first.decorations,
            &pairs.second.bodies,
            guard,
        )?;
        if !pairs.split {
            return Ok(count);
        }
        let other = self.count_decoration_body_overlaps(
            &pairs.second.decorations,
            &pairs.first.bodies,
            guard,
        )?;
        Ok(count + other)
    }

    /// decorationComparisons.decorationOverlapCount: compare two measured
    /// exterior rectangles once per pair.
    fn decoration_pair_count(
        &self,
        pairs: &DecorationComparisons,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<i64, limits::Error> {
        let mut hits = 0;
        for (i, a) in pairs.first.decorations.iter().enumerate() {
            guard.step()?;
            let caption = self.decoration_box(a);
            let others = if pairs.split {
                &pairs.second.decorations[..]
            } else {
                &pairs.second.decorations[i + 1..]
            };
            for b in others {
                guard.step()?;
                if a.owner != b.owner
                    && boxes_overlap(caption, a.size, self.decoration_box(b), b.size)
                {
                    hits += 1;
                }
            }
        }
        Ok(hits)
    }

    /// packingFrame.score.
    pub(super) fn packing_frame_score_checked(
        &self,
        frame: &PackingFrame,
        nodes: &[Option<PackingNodeRef>],
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<PackingScore, BoundsFailure<PackingScore>> {
        let (low, high) = if frame.use_canvas_bounds {
            self.packing_bounds_checked(nodes, guard)
        } else {
            self.packing_fixed_bounds_checked(nodes, guard)
        }
        .map_err(|failure| failure.error)?;
        let mut width = high.x - low.x;
        let mut height = high.y - low.y;
        let mut score = PackingScore::default();
        if frame.grid_width > 0.0 {
            score.excess_area = routing::channel_solver::maximum(width, frame.grid_width)
                * routing::channel_solver::maximum(height, frame.grid_height)
                - frame.grid_width * frame.grid_height;
        }
        let extent = if frame.horizontal {
            &mut width
        } else {
            &mut height
        };
        let mut shortfall = 0.0;
        if frame.reserved > 0.0 {
            *extent = routing::channel_solver::maximum(*extent, frame.reserved);
        } else if frame.desired > 0.0 {
            shortfall = routing::channel_solver::maximum(0.0, frame.desired - *extent);
        }
        score.footprint = width * height
            + go_square(width - height) * SUBGRAPH_SQUARE_DAMPENER
            + go_square(shortfall) * SUBGRAPH_SQUARE_DAMPENER;
        score.decoration_body_overlaps =
            self.decoration_body_overlap_count(&frame.decorations, guard)?;
        score.decoration_pairs = self.decoration_pair_count(&frame.decorations, guard)?;
        guard
            .finish()
            .map(|()| score)
            .map_err(|error| BoundsFailure {
                value: score,
                error,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scores_rank_decorations_before_area_and_nan_first() {
        let base = PackingScore {
            decoration_body_overlaps: 0,
            decoration_pairs: 0,
            excess_area: 0.0,
            footprint: 100.0,
        };
        let covered = PackingScore {
            decoration_body_overlaps: 1,
            footprint: 1.0,
            ..base
        };
        let paired = PackingScore {
            decoration_pairs: 1,
            footprint: 1.0,
            ..base
        };
        assert_eq!(base.compare(&covered), Ordering::Less);
        assert_eq!(base.compare(&paired), Ordering::Less);
        assert_eq!(paired.compare(&covered), Ordering::Less);
        let excess = PackingScore {
            excess_area: 5.0,
            footprint: 1.0,
            ..base
        };
        assert_eq!(base.compare(&excess), Ordering::Less);
        let nan = PackingScore {
            footprint: f64::NAN,
            ..base
        };
        assert_eq!(nan.compare(&base), Ordering::Less);
        assert_eq!(nan.compare(&nan), Ordering::Equal);
        assert!(!nan.usable());
        assert!(base.usable());
        assert!(!PackingScore::WORST.usable());
        assert_eq!(base.compare(&PackingScore::WORST), Ordering::Less);
    }

    #[test]
    fn boxes_touching_at_an_edge_do_not_overlap() {
        let size = Size {
            width: 10.0,
            height: 10.0,
        };
        assert!(!boxes_overlap(
            Point { x: 0.0, y: 0.0 },
            size,
            Point { x: 10.0, y: 0.0 },
            size
        ));
        assert!(boxes_overlap(
            Point { x: 0.0, y: 0.0 },
            size,
            Point { x: 9.5, y: 9.5 },
            size
        ));
    }
}
