//! v0.10.0 `continueBoardLeaf` (board_continuity.go) and `placeBoardLeaf`
//! (board_leaf.go): a single-leaf edit on a root-only rectangle board keeps
//! every old box and route, and the new leaf takes a straight connection
//! from a free face of its host.

use super::*;
use std::collections::BTreeMap;

/// `layoutgraph.NodeGap`.
const NODE_GAP: i64 = 20;
/// `layoutgraph.ConnectedNodeGap`.
const CONNECTED_NODE_GAP: i64 = 60;
/// `layoutgraph.MinArrowheadClearance`.
const MIN_ARROWHEAD_CLEARANCE: i64 = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Face {
    None,
    Top,
    Right,
    Bottom,
    Left,
}

impl Face {
    fn opposite(self) -> Self {
        match self {
            Face::Top => Face::Bottom,
            Face::Bottom => Face::Top,
            Face::Left => Face::Right,
            Face::Right => Face::Left,
            Face::None => Face::None,
        }
    }

    fn horizontal(self) -> bool {
        matches!(self, Face::Left | Face::Right)
    }

    fn vertical(self) -> bool {
        matches!(self, Face::Top | Face::Bottom)
    }
}

/// Integer rectangle (`image.Rectangle`) for the exported pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Px {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
}

impl Px {
    fn rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        Self {
            min_x: x0.min(x1),
            min_y: y0.min(y1),
            max_x: x0.max(x1),
            max_y: y0.max(y1),
        }
    }

    fn empty(self) -> bool {
        self.min_x >= self.max_x || self.min_y >= self.max_y
    }

    fn union(self, other: Self) -> Self {
        if self.empty() {
            return other;
        }
        if other.empty() {
            return self;
        }
        Self::rect(
            self.min_x.min(other.min_x),
            self.min_y.min(other.min_y),
            self.max_x.max(other.max_x),
            self.max_y.max(other.max_y),
        )
    }

    fn overlaps(self, other: Self) -> bool {
        !self.empty()
            && !other.empty()
            && self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    fn inset(self, n: i64) -> Self {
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

    fn to_rect(self) -> Rect {
        Rect {
            origin: Point {
                x: self.min_x as f64,
                y: self.min_y as f64,
            },
            size: crate::Size {
                width: (self.max_x - self.min_x) as f64,
                height: (self.max_y - self.min_y) as f64,
            },
        }
    }
}

fn decoration(rect: Rect) -> Px {
    let (x0, y0, x1, y1) = decoration_pixels(rect);
    Px::rect(x0, y0, x1, y1)
}

/// `geo.IntersectionPoint(...) != nil`.
fn segments_intersect(u0: Point, u1: Point, v0: Point, v1: Point) -> bool {
    let (udx, vdx, uvdx) = (u1.x - u0.x, v1.x - v0.x, v0.x - u0.x);
    let (udy, vdy, uvdy) = (u1.y - u0.y, v1.y - v0.y, v0.y - u0.y);
    let denom = udy * vdx - udx * vdy;
    if denom == 0.0 {
        return false;
    }
    let s = (vdx * uvdy - vdy * uvdx) / denom;
    let t = (udx * uvdy - udy * uvdx) / denom;
    (0.0..=1.0).contains(&s) && (0.0..=1.0).contains(&t)
}

/// `geo.Box.Intersects(segment, 0)`: the segment crosses the boundary.
fn box_intersects(rect: Rect, a: Point, b: Point) -> bool {
    let tl = rect.origin;
    let tr = Point {
        x: tl.x + rect.size.width,
        y: tl.y,
    };
    let br = Point {
        x: tr.x,
        y: tr.y + rect.size.height,
    };
    let bl = Point { x: tl.x, y: br.y };
    [(tl, tr), (tr, br), (br, bl), (bl, tl)]
        .into_iter()
        .any(|(c, d)| segments_intersect(a, b, c, d))
}

fn box_contains(rect: Rect, point: Point) -> bool {
    !(point.x < rect.origin.x
        || rect.origin.x + rect.size.width < point.x
        || point.y < rect.origin.y
        || rect.origin.y + rect.size.height < point.y)
}

/// `boardLeafAt`.
fn board_leaf_at(host: Px, w: i64, h: i64, face: Face, gap: i64) -> Option<(Px, Point, Point)> {
    let (x, y) = (
        (host.min_x + host.max_x) as f64 / 2.0,
        (host.min_y + host.max_y) as f64 / 2.0,
    );
    let (mut left, mut top) = (
        (x - w as f64 / 2.0).round() as i64,
        (y - h as f64 / 2.0).round() as i64,
    );
    let (mut a, mut b) = (Point { x, y }, Point { x, y });
    // With differing odd/even face lengths the port on the new shape can be
    // half a pixel off center. Keep it strictly between the rendered corners.
    if face.horizontal() && h.min(host.max_y - host.min_y) < 2
        || face.vertical() && w.min(host.max_x - host.min_x) < 2
    {
        return None;
    }
    match face {
        Face::Bottom => {
            top = host.max_y + gap;
            (a.y, b.y) = (host.max_y as f64, top as f64);
        }
        Face::Right => {
            left = host.max_x + gap;
            (a.x, b.x) = (host.max_x as f64, left as f64);
        }
        Face::Top => {
            top = host.min_y - gap - h;
            (a.y, b.y) = (host.min_y as f64, (top + h) as f64);
        }
        Face::Left => {
            left = host.min_x - gap - w;
            (a.x, b.x) = (host.min_x as f64, (left + w) as f64);
        }
        Face::None => {}
    }
    Some((Px::rect(left, top, left + w, top + h), a, b))
}

/// `boardLeafFits`.
fn board_leaf_fits(
    body: Px,
    a: Point,
    b: Point,
    others: &[Px],
    segments: &[(Point, Point)],
) -> bool {
    // The new wire is axis-aligned. Reserve clearance around its whole length,
    // including both endpoint markers, and around the leaf's painted bounds.
    let corridor = Px::rect(
        a.x.min(b.x).floor() as i64,
        a.y.min(b.y).floor() as i64,
        a.x.max(b.x).ceil() as i64,
        a.y.max(b.y).ceil() as i64,
    )
    .inset(-MIN_ARROWHEAD_CLEARANCE);
    let room = body.inset(-NODE_GAP);
    if others
        .iter()
        .any(|old| room.overlaps(*old) || corridor.overlaps(*old))
    {
        return false;
    }
    for obstacle in [room.to_rect(), corridor.to_rect()] {
        for &(start, end) in segments {
            if box_contains(obstacle, start)
                || box_contains(obstacle, end)
                || box_intersects(obstacle, start, end)
            {
                return false;
            }
        }
    }
    true
}

/// `placeBoardLeaf`.
fn place_board_leaf(
    host: usize,
    leaf: Rect,
    boxes: &[Rect],
    routes: &[&Vec<Point>],
    mut preferred: Face,
    leaf_is_source: bool,
) -> Option<(Rect, Vec<Point>)> {
    let (mut host_rect, mut envelope) = (Px::default(), Px::default());
    let mut others = Vec::with_capacity(boxes.len());
    for (i, rect) in boxes.iter().enumerate() {
        // The exporter truncates shape coordinates and dimensions independently.
        let body = decoration(*rect);
        if i == host {
            host_rect = body;
        } else {
            others.push(body);
        }
        envelope = envelope.union(body);
    }
    let mut segments = Vec::new();
    for route in routes {
        for (i, p) in route.iter().enumerate() {
            envelope.min_x = envelope.min_x.min(p.x.floor() as i64);
            envelope.min_y = envelope.min_y.min(p.y.floor() as i64);
            envelope.max_x = envelope.max_x.max(p.x.ceil() as i64);
            envelope.max_y = envelope.max_y.max(p.y.ceil() as i64);
            if i > 0 {
                segments.push((route[i - 1], *p));
            }
        }
    }
    if leaf_is_source {
        preferred = preferred.opposite();
    }
    let mut faces = [Face::Bottom, Face::Right, Face::Top, Face::Left];
    if let Some(i) = faces.iter().position(|face| *face == preferred) {
        faces.swap(0, i);
    }
    let max = MAX_GRAPH_SIZE as i64;
    let mut best = None;
    let mut best_area = i64::MAX;
    // Shorter edges and the flow direction win ties in occupied area. Larger
    // gaps can place the leaf beyond a nearby obstacle while its wire stays clear.
    for gap in [48, CONNECTED_NODE_GAP, 80, 100] {
        for face in faces {
            if face == preferred.opposite() {
                continue;
            }
            let Some((body, a, b)) = board_leaf_at(
                host_rect,
                leaf.size.width as i64,
                leaf.size.height as i64,
                face,
                gap,
            ) else {
                continue;
            };
            if body.empty() {
                continue;
            }
            let bounds = envelope.union(body);
            if bounds.max_x - bounds.min_x > max
                || bounds.max_y - bounds.min_y > max
                || body.min_x < -max
                || body.min_y < -max
                || body.max_x > max
                || body.max_y > max
            {
                continue;
            }
            let area = (bounds.max_x - bounds.min_x) * (bounds.max_y - bounds.min_y);
            if area >= best_area || !board_leaf_fits(body, a, b, &others, &segments) {
                continue;
            }
            best_area = area;
            best = Some((
                Rect {
                    origin: Point {
                        x: body.min_x as f64,
                        y: body.min_y as f64,
                    },
                    size: leaf.size,
                },
                vec![a, b],
            ));
        }
    }
    if leaf_is_source && let Some((_, route)) = &mut best {
        route.swap(0, 1);
    }
    best
}

/// `boardLeafSupported`, the geometry part; the attribute part is
/// [`ContinuityBoard::leaf_supported`].
fn board_leaf_supported(board: &ContinuityBoard, layout: &LayoutResult) -> bool {
    if !board.leaf_supported || board.objects.iter().any(|object| object.parent.is_some()) {
        return false;
    }
    for object in &board.objects {
        let Some(rect) = layout.boxes.get(&object.node) else {
            return false;
        };
        if object
            .label_position
            .is_some_and(|position| position != LabelPosition::InsideMiddleCenter)
            || object.label_size.0 as f64 > rect.size.width
            || object.label_size.1 as f64 > rect.size.height
            || !object.visible
        {
            return false;
        }
    }
    board.edges.iter().all(|edge| {
        let (Some(route), Some(source), Some(target)) = (
            layout.routes.get(&edge.id),
            layout.boxes.get(&board.objects[edge.source].node),
            layout.boxes.get(&board.objects[edge.target].node),
        ) else {
            return false;
        };
        !route.is_empty()
            && board_port_touches(*source, route[0])
            && board_port_touches(*target, route[route.len() - 1])
    })
}

/// Root children by lowercase local ID (`Root.Children`).
fn root_children(board: &ContinuityBoard) -> BTreeMap<String, usize> {
    board
        .objects
        .iter()
        .enumerate()
        .filter(|(_, object)| object.parent.is_none())
        .map(|(i, object)| (object.id.to_lowercase(), i))
        .collect()
}

/// `continuityEdges`.
fn continuity_edges(board: &ContinuityBoard) -> BTreeMap<&str, usize> {
    board
        .edges
        .iter()
        .enumerate()
        .map(|(i, edge)| (edge.abs_id.as_str(), i))
        .collect()
}

/// `boardTranslation`: ordinary layout already kept every old box and
/// route up to one integer translation.
fn board_translation(
    previous: &ContinuityBoard,
    previous_layout: &LayoutResult,
    current: &ContinuityBoard,
    current_layout: &LayoutResult,
    old_edges: &BTreeMap<&str, usize>,
) -> Option<(f64, f64)> {
    let old_children = root_children(previous);
    let mut offset = None;
    for object in &current.objects {
        let Some(&old) = old_children.get(&object.id.to_lowercase()) else {
            continue;
        };
        let old = previous_layout.boxes.get(&previous.objects[old].node)?;
        let new = current_layout.boxes.get(&object.node)?;
        let (x, y) = (old.origin.x - new.origin.x, old.origin.y - new.origin.y);
        if offset.is_some_and(|(dx, dy)| x != dx || y != dy) || x != x.trunc() || y != y.trunc() {
            return None;
        }
        offset = Some((x, y));
    }
    let (dx, dy) = offset.unwrap_or((0.0, 0.0));
    for edge in &current.edges {
        if let Some(&old) = old_edges.get(edge.abs_id.as_str()) {
            let route = current_layout.routes.get(&edge.id)?;
            let old_route = previous_layout.routes.get(&previous.edges[old].id)?;
            if route.len() != old_route.len()
                || route
                    .iter()
                    .zip(old_route)
                    .any(|(a, b)| a.x + dx != b.x || a.y + dy != b.y)
            {
                return None;
            }
        }
    }
    if !can_shift(current, current_layout, dx, dy) {
        return None;
    }
    offset
}

/// `continueBoardLeaf`.
pub(super) fn continue_board_leaf(
    previous: &ContinuityBoard,
    previous_layout: &LayoutResult,
    current: &ContinuityBoard,
    current_layout: &mut LayoutResult,
) -> bool {
    let current_is_large = previous.objects.len() <= current.objects.len();
    let (small, large) = if current_is_large {
        (previous, current)
    } else {
        (current, previous)
    };
    let (small_layout, large_layout): (&LayoutResult, &LayoutResult) = if current_is_large {
        (previous_layout, current_layout)
    } else {
        (current_layout, previous_layout)
    };
    let added = large.objects.len() - small.objects.len();
    if added > 1
        || large.edges.len() as i64 - small.edges.len() as i64 != added as i64
        || !board_leaf_supported(previous, previous_layout)
        || !board_leaf_supported(current, current_layout)
    {
        return false;
    }
    let old_edges = continuity_edges(previous);
    let smaller_edges = continuity_edges(small);
    let small_children = root_children(small);
    let mut leaf = None;
    for (i, object) in large.objects.iter().enumerate() {
        match small_children.get(&object.id.to_lowercase()) {
            None => {
                if added == 0 || leaf.is_some() {
                    return false;
                }
                leaf = Some(i);
            }
            Some(&other) => {
                let other_object = &small.objects[other];
                let (Some(a), Some(b)) = (
                    small_layout.boxes.get(&other_object.node),
                    large_layout.boxes.get(&object.node),
                ) else {
                    return false;
                };
                if other_object.id != object.id
                    || a.size != b.size
                    || other_object.label != object.label
                    || other_object.label_size != object.label_size
                {
                    return false;
                }
            }
        }
    }
    let mut link = None;
    for edge in &large.edges {
        if !smaller_edges.contains_key(edge.abs_id.as_str()) {
            let Some(leaf) = leaf else {
                return false;
            };
            if link.is_some()
                || edge.source == edge.target
                || edge.source != leaf && edge.target != leaf
            {
                return false;
            }
            link = Some(edge);
        }
    }
    if leaf.is_none() != link.is_none() {
        return false;
    }

    // If ordinary layout already kept every old route and box up to a single
    // translation, keep its choice of ports and position for the new leaf too.
    let translation = board_translation(
        previous,
        previous_layout,
        current,
        current_layout,
        &old_edges,
    );
    let mut placed = None;
    if current_is_large && let (Some(leaf), Some(link), None) = (leaf, link, translation) {
        let host = if link.source == leaf {
            link.target
        } else {
            link.source
        };
        let Some(&prior_host) =
            root_children(previous).get(&current.objects[host].id.to_lowercase())
        else {
            return false;
        };
        let Some(boxes) = board_boxes(previous, previous_layout) else {
            return false;
        };
        let Some(routes) = previous
            .edges
            .iter()
            .map(|edge| previous_layout.routes.get(&edge.id))
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        let Some(&leaf_box) = current_layout.boxes.get(&current.objects[leaf].node) else {
            return false;
        };
        let direction = if link.source_arrow == link.target_arrow {
            Face::None
        } else {
            let direction = match current.direction.as_str() {
                "up" => Face::Top,
                "down" => Face::Bottom,
                "left" => Face::Left,
                "right" => Face::Right,
                _ => Face::None,
            };
            if link.source_arrow {
                direction.opposite()
            } else {
                direction
            }
        };
        placed = place_board_leaf(
            prior_host,
            leaf_box,
            &boxes,
            &routes,
            direction,
            link.source == leaf,
        );
        if placed.is_none() {
            return false;
        }
    }
    if let Some((dx, dy)) = translation {
        if dx != 0.0 || dy != 0.0 {
            shift_board(current, current_layout, dx, dy);
        }
        return true;
    }
    let old_children = root_children(previous);
    for object in &current.objects {
        let rect = match old_children.get(&object.id.to_lowercase()) {
            Some(&old) => previous_layout
                .boxes
                .get(&previous.objects[old].node)
                .copied(),
            None => placed.as_ref().map(|(rect, _)| *rect),
        };
        if let Some(rect) = rect {
            current_layout.boxes.insert(object.node, rect);
        }
    }
    for edge in &current.edges {
        let route = match old_edges.get(edge.abs_id.as_str()) {
            Some(&old) => previous_layout.routes.get(&previous.edges[old].id).cloned(),
            None => placed.as_ref().map(|(_, route)| route.clone()),
        };
        if let Some(route) = route {
            current_layout.routes.insert(edge.id, route);
        }
    }
    true
}
