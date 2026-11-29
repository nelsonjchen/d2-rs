// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Post-selection caption repositioning, from decoration_clearance.go
//! (v0.10.0 clearCrowdedCaptions), and the image.Rectangle arithmetic the
//! post-passes share.
use super::frame_clearance::{
    DecorationBoxes, LABEL_PADDING, is_outside, overlaps, plain_caption_spacing,
    plain_source_styles, rendered_decoration_boxes,
};
use super::{ArenaGraph, Graph, LabelPosition, NodeId, Point, Rect, ShapeKind, Size};

/// Go image.Rectangle with its Empty, Union, In and Overlaps semantics.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Pixels {
    pub(super) min_x: i64,
    pub(super) min_y: i64,
    pub(super) max_x: i64,
    pub(super) max_y: i64,
}

impl Pixels {
    pub(super) fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        // image.Rect swaps reversed coordinates.
        Self {
            min_x: x0.min(x1),
            min_y: y0.min(y1),
            max_x: x0.max(x1),
            max_y: y0.max(y1),
        }
    }

    pub(super) fn empty(self) -> bool {
        self.min_x >= self.max_x || self.min_y >= self.max_y
    }

    pub(super) fn union(self, other: Self) -> Self {
        if self.empty() {
            return other;
        }
        if other.empty() {
            return self;
        }
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    pub(super) fn within(self, other: Self) -> bool {
        if self.empty() {
            return true;
        }
        other.min_x <= self.min_x
            && self.max_x <= other.max_x
            && other.min_y <= self.min_y
            && self.max_y <= other.max_y
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        !self.empty()
            && !other.empty()
            && self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    /// image.Rectangle.Inset; a negative amount grows the rectangle.
    pub(super) fn inset(self, n: i64) -> Self {
        let mut r = self;
        if r.max_x - r.min_x < 2 * n {
            r.min_x = (r.min_x + r.max_x) / 2;
            r.max_x = r.min_x;
        } else {
            r.min_x += n;
            r.max_x -= n;
        }
        if r.max_y - r.min_y < 2 * n {
            r.min_y = (r.min_y + r.max_y) / 2;
            r.max_y = r.min_y;
        } else {
            r.min_y += n;
            r.max_y -= n;
        }
        r
    }

    pub(super) fn add(self, dx: i64, dy: i64) -> Self {
        Self {
            min_x: self.min_x + dx,
            min_y: self.min_y + dy,
            max_x: self.max_x + dx,
            max_y: self.max_y + dy,
        }
    }

    pub(super) fn dx(self) -> i64 {
        self.max_x - self.min_x
    }

    pub(super) fn dy(self) -> i64 {
        self.max_y - self.min_y
    }
}

/// decoration_clearance.go decorationPixels: Diagram.BoundingBox truncates
/// label origins before adding their dimensions.
pub(super) fn decoration_pixels(b: Rect) -> Pixels {
    let x = b.origin.x as i64;
    let y = b.origin.y as i64;
    Pixels::new(x, y, x + b.size.width as i64, y + b.size.height as i64)
}

/// layoutgraph.LabelBoxFits: outer completely contains inner.
pub(super) fn label_box_fits(outer: Rect, inner: Rect) -> bool {
    inner.origin.x >= outer.origin.x
        && inner.origin.y >= outer.origin.y
        && inner.origin.x + inner.size.width <= outer.origin.x + outer.size.width
        && inner.origin.y + inner.size.height <= outer.origin.y + outer.size.height
}

fn has_icon_decoration(graph: &ArenaGraph, id: NodeId) -> bool {
    let node = &graph.nodes[id.0 as usize];
    node.has_icon && node.shape != ShapeKind::Image
}

/// Node.Label != nil: TALA keeps a label record whenever one is measured.
fn has_label(graph: &ArenaGraph, id: NodeId) -> bool {
    graph.nodes[id.0 as usize].label_size.is_some()
}

struct Item {
    node: NodeId,
    boxes: DecorationBoxes,
}

/// nodeDecorationBoxes.obscuredBy.
fn obscured_by(graph: &ArenaGraph, owner: &Item, other: &Item, same: bool) -> bool {
    if same {
        return false;
    }
    let Some(caption) = owner.boxes.caption else {
        return false;
    };
    if let Some(icon) = other.boxes.icon
        && graph.nodes[other.node.0 as usize].icon_position_fixed
        && overlaps(caption, icon)
    {
        return true;
    }
    let sequence = graph.nodes[owner.node.0 as usize].sequence;
    sequence.is_some()
        && sequence == graph.nodes[other.node.0 as usize].sequence
        && other
            .boxes
            .caption
            .is_some_and(|other| overlaps(caption, other))
}

/// decoration_clearance.go clearCaptionPosition.
fn clear_caption_position(
    graph: &ArenaGraph,
    owner: usize,
    candidate: Rect,
    items: &[Item],
) -> bool {
    let room = Rect {
        origin: Point {
            x: candidate.origin.x - LABEL_PADDING,
            y: candidate.origin.y - LABEL_PADDING,
        },
        size: Size {
            width: candidate.size.width + 2.0 * LABEL_PADDING,
            height: candidate.size.height + 2.0 * LABEL_PADDING,
        },
    };
    // The caption's center must still identify its own tile as the nearest one.
    let center = Point {
        x: candidate.origin.x + candidate.size.width / 2.0,
        y: candidate.origin.y + candidate.size.height / 2.0,
    };
    let distance = |b: Rect| {
        let dx = 0f64
            .max(b.origin.x - center.x)
            .max(center.x - b.origin.x - b.size.width);
        let dy = 0f64
            .max(b.origin.y - center.y)
            .max(center.y - b.origin.y - b.size.height);
        dx * dx + dy * dy
    };
    let owner_item = &items[owner];
    let owner_distance = distance(owner_item.boxes.body);
    let owner_container = graph.nodes[owner_item.node.0 as usize].container;
    for (index, other) in items.iter().enumerate() {
        let same = index == owner;
        if Some(other.node) == owner_container {
            if !label_box_fits(other.boxes.body, room) {
                return false;
            }
        } else if !same
            && (overlaps(room, other.boxes.body) || distance(other.boxes.body) <= owner_distance)
        {
            return false;
        }
        if other.boxes.icon.is_some_and(|icon| overlaps(room, icon))
            || (!same
                && other
                    .boxes
                    .caption
                    .is_some_and(|caption| overlaps(room, caption)))
        {
            return false;
        }
    }
    true
}

fn shape_allowed(shape: ShapeKind) -> bool {
    // SQUARE_TYPE, STEP_TYPE and PERSON_TYPE.
    matches!(
        shape,
        ShapeKind::Rectangle
            | ShapeKind::Square
            | ShapeKind::RealSquare
            | ShapeKind::Step
            | ShapeKind::Person
    )
}

fn square_type(shape: ShapeKind) -> bool {
    matches!(
        shape,
        ShapeKind::Rectangle | ShapeKind::Square | ShapeKind::RealSquare
    )
}

/// decoration_clearance.go clearCrowdedCaptions: reposition a colliding
/// automatic caption after seed selection, when every other decoration has
/// its final location. Returns whether any caption moved.
pub(super) fn clear_crowded_captions(input: &Graph, graph: &mut ArenaGraph) -> bool {
    // Bounds the pair comparisons in this optional pass.
    const MAX_OBJECTS: usize = 16;
    let nodes = graph.node_order.clone();
    if !graph.edge_order.is_empty()
        || nodes.len() < 2
        || nodes.len() > MAX_OBJECTS
        || input.nodes.len() > MAX_OBJECTS
        || graph.root_hierarchy
        || crate::theme_rules::special_rules(input).outer_container_double_border
    {
        return false;
    }
    if !nodes.iter().any(|&n| {
        graph.nodes[n.0 as usize].sequence.is_some()
            || (has_icon_decoration(graph, n) && graph.nodes[n.0 as usize].icon_position_fixed)
    }) {
        return false;
    }
    if !nodes.iter().any(|&n| {
        let node = &graph.nodes[n.0 as usize];
        !node.is_container
            && has_label(graph, n)
            && !node.label_position_fixed
            && is_outside(node.label_position)
    }) {
        return false;
    }
    if !plain_source_styles(input) {
        return false;
    }
    let mut items = Vec::with_capacity(nodes.len());
    let mut envelope = Pixels::default();
    for &n in &nodes {
        let node = &graph.nodes[n.0 as usize];
        if !shape_allowed(node.shape)
            || node.is_invisible
            || node.force_hierarchy
            || (has_label(graph, n)
                && !plain_caption_spacing(
                    input
                        .node_labels
                        .get(&node.input_id)
                        .map_or("", String::as_str),
                ))
            || node.container.is_some_and(|container| {
                let container = &graph.nodes[container.0 as usize];
                !square_type(container.shape) || container.container.is_some()
            })
        {
            return false;
        }
        let Some(boxes) = rendered_decoration_boxes(graph, n) else {
            return false;
        };
        envelope = envelope.union(decoration_pixels(boxes.body));
        if let Some(caption) = boxes.caption
            && is_outside(node.label_position)
        {
            envelope = envelope.union(decoration_pixels(caption));
        }
        items.push(Item { node: n, boxes });
    }
    let mut moved = false;
    for owner in 0..items.len() {
        let n = items[owner].node;
        let node = &graph.nodes[n.0 as usize];
        let Some(caption) = items[owner].boxes.caption else {
            continue;
        };
        if node.is_container || node.label_position_fixed || !is_outside(node.label_position) {
            continue;
        }
        if !(0..items.len())
            .any(|other| obscured_by(graph, &items[owner], &items[other], owner == other))
        {
            continue;
        }
        for position in [
            LabelPosition::OutsideBottomCenter,
            LabelPosition::OutsideTopCenter,
            LabelPosition::OutsideBottomLeft,
            LabelPosition::OutsideTopLeft,
            LabelPosition::OutsideBottomRight,
            LabelPosition::OutsideTopRight,
            LabelPosition::OutsideLeftMiddle,
            LabelPosition::OutsideRightMiddle,
        ] {
            let size = caption.size;
            let candidate = Rect {
                origin: super::labels::point_on_box(position, items[owner].boxes.body, size),
                size,
            };
            if decoration_pixels(candidate).within(envelope)
                && clear_caption_position(graph, owner, candidate, &items)
            {
                graph.nodes[n.0 as usize].label_position = position;
                items[owner].boxes.caption = Some(candidate);
                moved = true;
                break;
            }
        }
    }
    moved
}
