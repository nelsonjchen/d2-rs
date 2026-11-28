//! v0.10.0 `board_groups.go` (`improveBoardGroups`) and `board_reparent.go`
//! (`movedBoardPanels`).
//!
//! After the rigid alignment, familiar descendants keep their old places
//! and each group moves with its contents, even when a newly expanded
//! sibling displaces it. A plan is accepted only when edges can be routed
//! around it without worse quality metrics than the ordinary layout.

use super::*;
use std::collections::{BTreeMap, BTreeSet};

/// `image.Rectangle` with Go's empty-rectangle rules.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct IRect {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
}

impl IRect {
    /// `image.Rect`, which canonicalizes its corners.
    fn new(x0: i64, y0: i64, x1: i64, y1: i64) -> Self {
        Self {
            min_x: x0.min(x1),
            min_y: y0.min(y1),
            max_x: x0.max(x1),
            max_y: y0.max(y1),
        }
    }

    fn dx(self) -> i64 {
        self.max_x - self.min_x
    }

    fn dy(self) -> i64 {
        self.max_y - self.min_y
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
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    fn overlaps(self, other: Self) -> bool {
        !self.empty()
            && !other.empty()
            && self.min_x < other.max_x
            && other.min_x < self.max_x
            && self.min_y < other.max_y
            && other.min_y < self.max_y
    }

    /// `Rectangle.In`: an empty rectangle is inside every rectangle.
    fn within(self, other: Self) -> bool {
        self.empty()
            || self.min_x >= other.min_x
                && self.max_x <= other.max_x
                && self.min_y >= other.min_y
                && self.max_y <= other.max_y
    }

    fn inset(self, n: i64) -> Self {
        let mut r = self;
        if r.dx() < 2 * n {
            r.min_x = (r.min_x + r.max_x) / 2;
            r.max_x = r.min_x;
        } else {
            r.min_x += n;
            r.max_x -= n;
        }
        if r.dy() < 2 * n {
            r.min_y = (r.min_y + r.max_y) / 2;
            r.max_y = r.min_y;
        } else {
            r.min_y += n;
            r.max_y -= n;
        }
        r
    }

    fn add(self, (x, y): (i64, i64)) -> Self {
        Self {
            min_x: self.min_x + x,
            min_y: self.min_y + y,
            max_x: self.max_x + x,
            max_y: self.max_y + y,
        }
    }
}

/// `boardOuterPixels`.
fn outer(rect: Rect) -> IRect {
    IRect::new(
        rect.origin.x.floor() as i64,
        rect.origin.y.floor() as i64,
        (rect.origin.x + rect.size.width).ceil() as i64,
        (rect.origin.y + rect.size.height).ceil() as i64,
    )
}

fn center(rect: Rect) -> Point {
    Point {
        x: rect.origin.x + rect.size.width / 2.0,
        y: rect.origin.y + rect.size.height / 2.0,
    }
}

/// `geo.Box.Contains`, inclusive of the border.
fn contains(rect: Rect, point: Point) -> bool {
    !(point.x < rect.origin.x
        || rect.origin.x + rect.size.width < point.x
        || point.y < rect.origin.y
        || rect.origin.y + rect.size.height < point.y)
}

/// `packBoardRect`: project the desired origin onto the clearance
/// boundaries of the surrounding rectangles and take the closest clear one.
fn pack_board_rect(rect: IRect, obstacles: &[IRect], gap: i64) -> (i64, i64) {
    let (mut xs, mut ys) = (vec![0i64], vec![0i64]);
    for obstacle in obstacles {
        let r = obstacle.inset(-gap);
        xs.extend([r.min_x - rect.max_x, r.max_x - rect.min_x]);
        ys.extend([r.min_y - rect.max_y, r.max_y - rect.min_y]);
    }
    let mut best = (0, 0);
    let mut cost = f64::INFINITY;
    for &x in &xs {
        for &y in &ys {
            let d = x as f64 * x as f64 + y as f64 * y as f64;
            if d >= cost {
                continue;
            }
            let at = rect.add((x, y));
            if !obstacles
                .iter()
                .any(|obstacle| obstacle.inset(-gap).overlaps(at))
            {
                best = (x, y);
                cost = d;
                if d == 0.0 {
                    return best;
                }
            }
        }
    }
    best
}

/// `geo.Orientation` for candidate sides and flow directions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    None,
    Right,
    Bottom,
    Left,
    Top,
}

/// `parseDirection`.
fn parse_direction(direction: &str) -> Side {
    match direction {
        "up" => Side::Top,
        "down" => Side::Bottom,
        "left" => Side::Left,
        "right" => Side::Right,
        _ => Side::None,
    }
}

/// Both boards with their object trees and current boxes.
struct Boards<'a> {
    previous: &'a ContinuityBoard,
    current: &'a ContinuityBoard,
    old: &'a [Rect],
    new: Vec<Rect>,
    old_children: Vec<Vec<usize>>,
    new_children: Vec<Vec<usize>>,
    new_root_children: Vec<usize>,
    /// `old`: previous objects by lowercase absolute ID.
    old_by_path: BTreeMap<String, usize>,
}

fn children(board: &ContinuityBoard) -> (Vec<Vec<usize>>, Vec<usize>) {
    let mut nested = vec![Vec::new(); board.objects.len()];
    let mut root = Vec::new();
    for (index, object) in board.objects.iter().enumerate() {
        match object.parent {
            Some(parent) => nested[parent].push(index),
            None => root.push(index),
        }
    }
    (nested, root)
}

impl Boards<'_> {
    fn top_level(&self, mut index: usize) -> usize {
        while let Some(parent) = self.current.objects[index].parent {
            index = parent;
        }
        index
    }

    fn anchor_offset(&self, anchor: Anchor) -> Point {
        anchor_offset(self.previous, self.old, self.current, &self.new, anchor)
    }

    /// `chooseBoardOffset`.
    fn choose_offset(&self, anchors: &[Anchor]) -> (f64, f64) {
        let offsets = anchors
            .iter()
            .map(|anchor| self.anchor_offset(*anchor))
            .collect::<Vec<_>>();
        select_offset(&offsets, full_offset_range())
    }
}

/// `groupBoardSupported`, the geometry part; the D2 attribute part is
/// [`ContinuityBoard::group_supported`].
fn group_board_supported(board: &ContinuityBoard, boxes: &[Rect]) -> bool {
    if !board.group_supported || board.objects.len() > 40 || board.edges.len() > 48 {
        return false;
    }
    for (object, rect) in board.objects.iter().zip(boxes) {
        if object.label_size.0 > rect.size.width as i64
            || object.label_size.1 > rect.size.height as i64
        {
            return false;
        }
        if let Some(position) = object.label_position {
            let allowed = if object.is_container {
                matches!(
                    position,
                    LabelPosition::InsideTopCenter | LabelPosition::InsideBottomCenter
                )
            } else {
                position == LabelPosition::InsideMiddleCenter
            };
            if !allowed {
                return false;
            }
        }
    }
    board.edges.iter().all(|edge| edge.source != edge.target)
}

type Panels = BTreeMap<usize, Vec<Anchor>>;

/// Local and full identifiers of one board (`movedBoardPanels` `index`).
struct PanelIndex {
    local: BTreeMap<String, Option<usize>>,
    paths: BTreeSet<String>,
}

impl PanelIndex {
    fn new(board: &ContinuityBoard) -> Self {
        let mut local = BTreeMap::new();
        let mut paths = BTreeSet::new();
        for (i, object) in board.objects.iter().enumerate() {
            local
                .entry(object.id.to_lowercase())
                .and_modify(|slot| *slot = None)
                .or_insert(Some(i));
            paths.insert(object.abs_id.to_lowercase());
        }
        Self { local, paths }
    }
}

/// `movedBoardPanels`: containers whose whole subtree moved to another
/// scope unchanged, and the old edge of every internal connection.
fn moved_board_panels(boards: &Boards<'_>) -> (Panels, BTreeMap<usize, usize>) {
    struct Visit<'b, 'a> {
        boards: &'b Boards<'a>,
        old: PanelIndex,
        new: PanelIndex,
        panels: Panels,
        edges: BTreeMap<usize, usize>,
    }
    impl Visit<'_, '_> {
        fn visit(&mut self, children: &[usize]) {
            let boards = self.boards;
            for &n in children {
                let object = &boards.current.objects[n];
                if !object.is_container {
                    continue;
                }
                let id = object.id.to_lowercase();
                if let Some(Some(o)) = self.old.local.get(&id).copied() {
                    let old = &boards.previous.objects[o];
                    if old.is_container
                        && self.new.local.get(&id).copied().flatten() == Some(n)
                        && !self.old.paths.contains(&object.abs_id.to_lowercase())
                        && !self.new.paths.contains(&old.abs_id.to_lowercase())
                        && let Some(pairs) = moved_panel_objects(boards, o, n)
                        && let Some(wires) = moved_panel_edges(boards, &pairs)
                    {
                        self.panels.insert(n, pairs);
                        self.edges.extend(wires);
                        // Descendants are part of this rigid unit.
                        continue;
                    }
                }
                self.visit(&boards.new_children[n]);
            }
        }
    }
    let mut visit = Visit {
        boards,
        old: PanelIndex::new(boards.previous),
        new: PanelIndex::new(boards.current),
        panels: Panels::new(),
        edges: BTreeMap::new(),
    };
    visit.visit(&boards.new_root_children);
    (visit.panels, visit.edges)
}

/// `movedPanelObjects`: pair the subtrees when shapes, captions and leaf
/// sizes agree.
fn moved_panel_objects(boards: &Boards<'_>, old: usize, current: usize) -> Option<Vec<Anchor>> {
    fn visit(boards: &Boards<'_>, o: Option<usize>, n: usize, pairs: &mut Vec<Anchor>) -> bool {
        let Some(o) = o else {
            return false;
        };
        let (old, new) = (&boards.previous.objects[o], &boards.current.objects[n]);
        if old.shape != new.shape
            || old.label != new.label
            || old.label_size != new.label_size
            || old.label_position != new.label_position
            || old.icon_position != new.icon_position
            || boards.old_children[o].len() != boards.new_children[n].len()
            || !new.is_container
                && (boards.old[o].size.width != boards.new[n].size.width
                    || boards.old[o].size.height != boards.new[n].size.height)
        {
            return false;
        }
        pairs.push(Anchor { old: o, current: n });
        for &child in &boards.new_children[n] {
            let id = boards.current.objects[child].id.to_lowercase();
            let peer = boards.old_children[o]
                .iter()
                .copied()
                .find(|&c| boards.previous.objects[c].id.to_lowercase() == id);
            if !visit(boards, peer, child, pairs) {
                return false;
            }
        }
        true
    }
    let mut pairs = Vec::new();
    visit(boards, Some(old), current, &mut pairs).then_some(pairs)
}

/// `movedPanelEdges`: match every internal connection by its old endpoint
/// identities, arrows and parallel index. The boards have passed
/// `groupBoardSupported`, so no edge carries a label, arrowhead or curve.
fn moved_panel_edges(boards: &Boards<'_>, pairs: &[Anchor]) -> Option<BTreeMap<usize, usize>> {
    let old_members = pairs
        .iter()
        .map(|pair| (pair.old, pair.old))
        .collect::<BTreeMap<_, _>>();
    let new_members = pairs
        .iter()
        .map(|pair| (pair.current, pair.old))
        .collect::<BTreeMap<_, _>>();
    let key = |members: &BTreeMap<usize, usize>, edge: &ContinuityEdge| {
        Some((
            *members.get(&edge.source)?,
            *members.get(&edge.target)?,
            edge.source_arrow,
            edge.target_arrow,
            edge.index,
        ))
    };
    let mut remaining = BTreeMap::new();
    for (i, edge) in boards.previous.edges.iter().enumerate() {
        let Some(k) = key(&old_members, edge) else {
            continue;
        };
        if remaining.insert(k, i).is_some() {
            return None;
        }
    }
    let mut matched = BTreeMap::new();
    for (i, edge) in boards.current.edges.iter().enumerate() {
        let Some(k) = key(&new_members, edge) else {
            continue;
        };
        matched.insert(i, remaining.remove(&k)?);
    }
    remaining.is_empty().then_some(matched)
}

#[derive(Clone, Debug)]
struct Group {
    root: Option<usize>,
    members: Vec<usize>,
    retained: i64,
}

struct Placement<'a> {
    boards: &'a Boards<'a>,
    moved: &'a Panels,
    plan: Vec<Rect>,
    side: Side,
    compact: bool,
    ordinary: Option<usize>,
}

impl Placement<'_> {
    fn shift(&mut self, group: &Group, (dx, dy): (i64, i64)) {
        for &member in &group.members {
            self.plan[member].origin.x += dx as f64;
            self.plan[member].origin.y += dy as f64;
        }
    }

    /// `boardPlacement.group`.
    fn group(&mut self, root: Option<usize>) -> Group {
        let boards = self.boards;
        let mut g = Group {
            root,
            members: Vec::new(),
            retained: 0,
        };
        if let Some(r) = root
            && let Some(pairs) = self.moved.get(&r)
            && !pairs.is_empty()
        {
            for pair in pairs {
                g.members.push(pair.current);
                self.plan[pair.current] = boards.old[pair.old];
            }
            let (desired, was) = (center(boards.new[r]), center(self.plan[r]));
            let offset = (
                (desired.x - was.x).round() as i64,
                (desired.y - was.y).round() as i64,
            );
            self.shift(&g, offset);
            return g;
        }
        let mut peer = None;
        if let Some(r) = root {
            g.members.push(r);
            peer = boards
                .old_by_path
                .get(&boards.current.objects[r].abs_id.to_lowercase())
                .copied();
            self.plan[r] = boards.new[r];
        }
        let children = match root {
            Some(r) => boards.new_children[r].clone(),
            None => boards.new_root_children.clone(),
        };
        if children.is_empty() {
            if let (Some(r), Some(p)) = (root, peer)
                && !boards.previous.objects[p].is_container
                && boards.old[p].size.width == boards.new[r].size.width
                && boards.old[p].size.height == boards.new[r].size.height
            {
                self.plan[r] = boards.old[p];
                g.retained = 1;
            }
            return g;
        }

        let (mut established, mut added) = (Vec::new(), Vec::new());
        let (mut fresh, mut moving) = (IRect::default(), IRect::default());
        let mut anchors = Vec::new();
        for &n in &children {
            let child = self.group(Some(n));
            g.members.extend(child.members.iter().copied());
            g.retained += child.retained;
            fresh = fresh.union(outer(boards.new[n]));
            if child.retained == 0 {
                moving = moving.union(outer(self.plan[n]));
                added.push(child);
            } else {
                if let Some(&old) = boards
                    .old_by_path
                    .get(&boards.current.objects[n].abs_id.to_lowercase())
                {
                    anchors.push(Anchor { old, current: n });
                }
                established.push(child);
            }
        }
        // Keep an intact transferred team rigid when relaxing its destination.
        let transferred = g.members.iter().any(|member| {
            self.moved
                .get(member)
                .is_some_and(|pairs| !pairs.is_empty())
        });
        if root.is_some() && root == self.ordinary && g.retained > 0 && !transferred {
            let mut anchors = Vec::new();
            for &n in &g.members {
                self.plan[n] = boards.new[n];
                let old = boards
                    .old_by_path
                    .get(&boards.current.objects[n].abs_id.to_lowercase())
                    .copied();
                if let Some(old) = old
                    && !boards.current.objects[n].is_container
                    && !boards.previous.objects[old].is_container
                {
                    anchors.push(Anchor { old, current: n });
                }
            }
            let (dx, dy) = boards.choose_offset(&anchors);
            self.shift(&g, (dx as i64, dy as i64));
            g.retained = 1;
            return g;
        }
        if established.is_empty() && !transferred {
            return g;
        }
        if established.is_empty() {
            std::mem::swap(&mut established, &mut added);
        }
        // xsort.StableFunc by descending retained count.
        established.sort_by(|a: &Group, b: &Group| b.retained.cmp(&a.retained));
        let mut occupied: Vec<IRect> = Vec::new();
        let mut content = IRect::default();
        for child in &established {
            let child_root = child.root.expect("child group root");
            let mut r = outer(self.plan[child_root]);
            // Already-placed siblings may have had a smaller gap than newly
            // placed ones. Keep it when their existing outlines remain clear.
            if occupied.iter().any(|o| o.inset(-4).overlaps(r)) {
                let offset = pack_board_rect(r, &occupied, 36);
                self.shift(child, offset);
                r = r.add(offset);
            }
            occupied.push(r);
            content = content.union(r);
        }
        if !added.is_empty() {
            let (dx, dy) = boards.choose_offset(&anchors);
            let mut desired = (dx as i64, dy as i64);
            match self.side {
                Side::Right => desired.0 = content.max_x + 40 - moving.min_x,
                Side::Left => desired.0 = content.min_x - 40 - moving.max_x,
                Side::Top => desired.1 = content.min_y - 40 - moving.max_y,
                Side::Bottom => desired.1 = content.max_y + 40 - moving.min_y,
                Side::None => {}
            }
            let packed = pack_board_rect(moving.add(desired), &occupied, 40);
            let offset = (desired.0 + packed.0, desired.1 + packed.1);
            for child in &added {
                self.shift(child, offset);
                let child_root = child.root.expect("child group root");
                content = content.union(outer(self.plan[child_root]));
            }
        }
        if let Some(r) = root {
            let frame = outer(boards.new[r]);
            let object = &boards.current.objects[r];
            // Preserve the ordinary layout's room for titles, borders and ports.
            let mut required = IRect {
                min_x: content.min_x - (fresh.min_x - frame.min_x),
                min_y: content.min_y - (fresh.min_y - frame.min_y),
                max_x: content.max_x + (frame.max_x - fresh.max_x),
                max_y: content.max_y + (frame.max_y - fresh.max_y),
            };
            if let Some(p) = peer {
                let old = &boards.previous.objects[p];
                if old.is_container
                    && (!self.compact || children.len() == boards.old_children[p].len())
                    && old.label == object.label
                    && old.label_size == object.label_size
                {
                    let prior = outer(boards.old[p]);
                    if required.within(prior) {
                        self.plan[r] = boards.old[p];
                        return g;
                    }
                    required = required.union(prior);
                }
            }
            if required.dx() < object.label_size.0 + 16 {
                required.max_x = required.min_x + object.label_size.0 + 16;
            }
            self.plan[r] = Rect {
                origin: Point {
                    x: required.min_x as f64,
                    y: required.min_y as f64,
                },
                size: crate::Size {
                    width: required.dx() as f64,
                    height: required.dy() as f64,
                },
            };
        }
        g
    }

    /// `boardPlacement.valid`.
    fn valid(&self) -> bool {
        let boards = self.boards;
        for (i, object) in boards.current.objects.iter().enumerate() {
            let b = self.plan[i];
            let end = Point {
                x: b.origin.x + b.size.width,
                y: b.origin.y + b.size.height,
            };
            if !board_leaf_point(b.origin)
                || !board_leaf_point(end)
                || !board_leaf_dimension(b.size.width)
                || !board_leaf_dimension(b.size.height)
            {
                return false;
            }
            if let Some(parent) = object.parent
                && (!contains(self.plan[parent], b.origin) || !contains(self.plan[parent], end))
            {
                return false;
            }
        }
        // A rigid transfer must also be rigid after the exporter's truncation.
        for pairs in self.moved.values() {
            let root = pairs[0];
            let trunc = |value: f64| value as i64;
            let dx = trunc(self.plan[root.current].origin.x) - trunc(boards.old[root.old].origin.x);
            let dy = trunc(self.plan[root.current].origin.y) - trunc(boards.old[root.old].origin.y);
            for pair in pairs {
                if trunc(self.plan[pair.current].origin.x) - trunc(boards.old[pair.old].origin.x)
                    != dx
                    || trunc(self.plan[pair.current].origin.y)
                        - trunc(boards.old[pair.old].origin.y)
                        != dy
                {
                    return false;
                }
            }
        }
        true
    }
}

/// `boardFlowEdge`: a directed connection between two root branches.
#[derive(Clone, Copy)]
struct FlowEdge {
    from: usize,
    to: usize,
    direction: Side,
}

impl FlowEdge {
    fn progress(self, boxes: &[Rect]) -> f64 {
        let (a, b) = (center(boxes[self.from]), center(boxes[self.to]));
        match self.direction {
            Side::Right => b.x - a.x,
            Side::Left => a.x - b.x,
            Side::Top => a.y - b.y,
            Side::Bottom | Side::None => b.y - a.y,
        }
    }
}

/// `boardFlow`.
fn board_flow(boards: &Boards<'_>) -> Vec<FlowEdge> {
    let board = boards.current;
    if board.direction.is_empty() {
        return Vec::new();
    }
    let direction = parse_direction(&board.direction);
    let mut flows = Vec::new();
    for edge in &board.edges {
        if edge.source_arrow == edge.target_arrow {
            continue;
        }
        let (mut a, mut b) = (edge.source, edge.target);
        if edge.source_arrow {
            std::mem::swap(&mut a, &mut b);
        }
        let flow = FlowEdge {
            from: boards.top_level(a),
            to: boards.top_level(b),
            direction,
        };
        if flow.from != flow.to && flow.progress(&boards.new) > 0.0 {
            flows.push(flow);
        }
    }
    flows
}

/// `advanceBoardFlow`: move a downstream branch along its authored flow,
/// with all of its descendants, until every flow edge progresses.
fn advance_board_flow(boards: &Boards<'_>, plan: &mut [Rect], flows: &[FlowEdge]) -> bool {
    let roots = &boards.new_root_children;
    for _ in 0..roots.len() + 1 {
        let mut changed = false;
        for flow in flows {
            let d = flow.progress(plan);
            if d >= 0.0 {
                continue;
            }
            let mut advance = (-d + 24f64.min(flow.progress(&boards.new))).ceil() as i64;
            let unit = match flow.direction {
                Side::Right => (1, 0),
                Side::Left => (-1, 0),
                Side::Top => (0, -1),
                Side::Bottom | Side::None => (0, 1),
            };
            let origin = outer(plan[flow.to]);
            // Advancing strictly in one direction passes each obstacle at most once.
            for _ in 0..roots.len() {
                let at = origin.add((unit.0 * advance, unit.1 * advance));
                let mut next = advance;
                for &other in roots {
                    if other == flow.to {
                        continue;
                    }
                    let r = outer(plan[other]).inset(-24);
                    if !at.overlaps(r) {
                        continue;
                    }
                    match flow.direction {
                        Side::Right => next = next.max(r.max_x - origin.min_x),
                        Side::Left => next = next.max(origin.max_x - r.min_x),
                        Side::Top => next = next.max(origin.max_y - r.min_y),
                        Side::Bottom => next = next.max(r.max_y - origin.min_y),
                        Side::None => {}
                    }
                }
                if next == advance {
                    break;
                }
                advance = next;
            }
            let offset = (unit.0 * advance, unit.1 * advance);
            for (i, rect) in plan.iter_mut().enumerate() {
                if boards.top_level(i) == flow.to {
                    rect.origin.x += offset.0 as f64;
                    rect.origin.y += offset.1 as f64;
                }
            }
            changed = true;
        }
        if !changed {
            return true;
        }
    }
    false
}

/// `betterBoardPlan`: more anchors fixed, or less travel, or a rigid copy
/// of a transferred team whose ordinary spacing changed.
fn better_board_plan(
    boards: &Boards<'_>,
    anchors: &[Anchor],
    plan: &[Rect],
    moved: &Panels,
) -> bool {
    let (mut old_fixed, mut new_fixed) = (0, 0);
    let (mut old_travel, mut new_travel) = (0.0, 0.0);
    let trunc = |value: f64| value as i64;
    for anchor in anchors {
        let o = boards.old[anchor.old];
        let dist = |b: Rect| {
            ((trunc(b.origin.x) - trunc(o.origin.x)) as f64
                + (trunc(b.size.width) - trunc(o.size.width)) as f64 / 2.0)
                .abs()
                + ((trunc(b.origin.y) - trunc(o.origin.y)) as f64
                    + (trunc(b.size.height) - trunc(o.size.height)) as f64 / 2.0)
                    .abs()
        };
        let (base, trial) = (dist(boards.new[anchor.current]), dist(plan[anchor.current]));
        old_travel += base;
        new_travel += trial;
        if base == 0.0 {
            old_fixed += 1;
        }
        if trial == 0.0 {
            new_fixed += 1;
        }
    }
    if new_fixed < old_fixed || new_travel > old_travel {
        return false;
    }
    if new_fixed > old_fixed || new_travel < old_travel {
        return true;
    }
    // Surrounding landmarks can already be fixed while a transferred team's
    // internal spacing changes. A rigid copy can improve that tie.
    for pairs in moved.values() {
        let root = pairs[0];
        let (current, old) = (boards.new[root.current], boards.old[root.old]);
        let (dx, dy) = (
            current.origin.x - old.origin.x,
            current.origin.y - old.origin.y,
        );
        for pair in pairs {
            let (current, old) = (boards.new[pair.current], boards.old[pair.old]);
            if current.origin.x - old.origin.x != dx
                || current.origin.y - old.origin.y != dy
                || current.size.width != old.size.width
                || current.size.height != old.size.height
            {
                return true;
            }
        }
    }
    false
}

/// `routeBoardPlan`: reuse routes whose endpoints moved together, reroute
/// the rest on the plan and accept it when quality does not degrade.
fn route_board_plan(
    boards: &Boards<'_>,
    previous_layout: &LayoutResult,
    graph: &Graph,
    layout: &mut LayoutResult,
    plan: &[Rect],
    moved_wires: &BTreeMap<usize, usize>,
) -> bool {
    let (mut fresh, mut planned) = (IRect::default(), IRect::default());
    for (i, rect) in plan.iter().enumerate() {
        fresh = fresh.union(outer(boards.new[i]));
        planned = planned.union(outer(*rect));
    }
    if planned.dx() * planned.dy() > 2 * fresh.dx() * fresh.dy() {
        return false;
    }
    let old_edges = boards
        .previous
        .edges
        .iter()
        .enumerate()
        .map(|(i, edge)| (edge.abs_id.as_str(), i))
        .collect::<BTreeMap<_, _>>();
    let mut routes = BTreeMap::new();
    let mut changed = Vec::new();
    for (i, edge) in boards.current.edges.iter().enumerate() {
        let (from, to) = (plan[edge.source], plan[edge.target]);
        // Reuse a path only if its endpoints undergo the same shift in
        // world coordinates and in the integer boxes used by the exporter.
        let preserve = |route: &[Point], source: Rect, target: Rect| -> Option<Vec<Point>> {
            if source.size != from.size
                || target.size != to.size
                || !board_port_touches(source, *route.first()?)
                || !board_port_touches(target, *route.last()?)
            {
                return None;
            }
            let x = from.origin.x - source.origin.x;
            let y = from.origin.y - source.origin.y;
            let trunc = |value: f64| value as i64;
            if x != to.origin.x - target.origin.x
                || y != to.origin.y - target.origin.y
                || x != (trunc(from.origin.x) - trunc(source.origin.x)) as f64
                || y != (trunc(from.origin.y) - trunc(source.origin.y)) as f64
                || x != (trunc(to.origin.x) - trunc(target.origin.x)) as f64
                || y != (trunc(to.origin.y) - trunc(target.origin.y)) as f64
            {
                return None;
            }
            Some(translated_route(route, x, y))
        };
        let old_edge = |index: usize| {
            let old = &boards.previous.edges[index];
            let route = previous_layout.routes.get(&old.id)?;
            preserve(route, boards.old[old.source], boards.old[old.target])
        };
        let current_route = layout.routes.get(&edge.id).cloned().unwrap_or_default();
        let kept = old_edges
            .get(edge.abs_id.as_str())
            .and_then(|&index| old_edge(index))
            .or_else(|| moved_wires.get(&i).and_then(|&index| old_edge(index)))
            .or_else(|| {
                preserve(
                    &current_route,
                    boards.new[edge.source],
                    boards.new[edge.target],
                )
            });
        match kept {
            Some(route) => {
                routes.insert(edge.id, route);
            }
            None => {
                changed.push(edge.id);
                routes.insert(edge.id, current_route);
            }
        }
    }
    let plan_boxes = boards
        .current
        .objects
        .iter()
        .zip(plan)
        .map(|(object, rect)| (object.node, *rect))
        .collect::<BTreeMap<_, _>>();
    let Some(routed) =
        crate::engine::route_board_plan(graph, layout, &plan_boxes, &routes, &changed)
    else {
        return false;
    };
    for (node, rect) in plan_boxes {
        layout.boxes.insert(node, rect);
    }
    for (edge, route) in routed {
        layout.routes.insert(edge, route);
    }
    true
}

/// `improveBoardGroups`.
pub(super) fn improve_board_groups(
    previous: &ContinuityBoard,
    previous_layout: &LayoutResult,
    old_boxes: &[Rect],
    current: &ContinuityBoard,
    graph: &Graph,
    layout: &mut LayoutResult,
    anchors: &[Anchor],
) -> bool {
    let Some(new_boxes) = board_boxes(current, layout) else {
        return false;
    };
    if !group_board_supported(current, &new_boxes)
        || !group_board_supported(previous, old_boxes)
        || !layout.removed_edges.is_empty()
        || graph.nodes.len() != current.objects.len()
        || graph.edges.len() != current.edges.len()
    {
        return false;
    }
    let (old_children, _) = children(previous);
    let (new_children, new_root_children) = children(current);
    let boards = Boards {
        previous,
        current,
        old: old_boxes,
        new: new_boxes,
        old_children,
        new_children,
        new_root_children,
        old_by_path: previous
            .objects
            .iter()
            .enumerate()
            .map(|(i, object)| (object.abs_id.to_lowercase(), i))
            .collect(),
    };
    let (moved, moved_wires) = moved_board_panels(&boards);
    // With every landmark already in place, the only remaining improvement
    // is to restore the internal spacing of a transferred panel.
    if moved.is_empty()
        && !anchors.iter().any(|anchor| {
            let offset = boards.anchor_offset(*anchor);
            offset.x != 0.0 || offset.y != 0.0
        })
    {
        return false;
    }
    let flows = board_flow(&boards);
    let mut candidates = vec![(Side::None, false, None)];
    for side in [Side::None, Side::Right, Side::Bottom, Side::Left, Side::Top] {
        candidates.push((side, true, None));
    }
    // If retaining every member gives poor routes, let one panel use its new
    // internal layout while the surrounding groups keep their landmarks.
    for &root in &boards.new_root_children {
        if candidates.len() == 10 {
            break;
        }
        if current.objects[root].is_container {
            candidates.push((Side::None, true, Some(root)));
        }
    }
    let mut tried: Vec<Vec<[f64; 4]>> = Vec::new();
    for (side, compact, ordinary) in candidates {
        let mut placement = Placement {
            boards: &boards,
            moved: &moved,
            plan: boards.new.clone(),
            side,
            compact,
            ordinary,
        };
        placement.group(None);
        if !advance_board_flow(&boards, &mut placement.plan, &flows)
            || !placement.valid()
            || !better_board_plan(&boards, anchors, &placement.plan, &moved)
        {
            continue;
        }
        // Different sides can yield the same plan, especially after deleting
        // a node. Inspect and route each distinct geometry only once.
        let snapshot = placement
            .plan
            .iter()
            .map(|b| [b.origin.x, b.origin.y, b.size.width, b.size.height])
            .collect::<Vec<_>>();
        if tried.contains(&snapshot) {
            continue;
        }
        tried.push(snapshot);
        if route_board_plan(
            &boards,
            previous_layout,
            graph,
            layout,
            &placement.plan,
            &moved_wires,
        ) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::super::tests::object;
    use super::*;
    use crate::Size;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            origin: Point { x, y },
            size: Size { width, height },
        }
    }

    #[test]
    fn image_rectangle_rules() {
        let empty = IRect::default();
        let a = IRect::new(10, 10, 0, 0);
        assert_eq!(a, IRect::new(0, 0, 10, 10));
        assert_eq!(empty.union(a), a);
        assert_eq!(a.union(empty), a);
        assert!(!empty.overlaps(a));
        assert!(empty.within(a));
        assert!(!a.within(IRect::new(1, 0, 10, 10)));
        assert_eq!(a.inset(-4), IRect::new(-4, -4, 14, 14));
        assert_eq!(a.inset(6), IRect::new(5, 5, 5, 5));
        assert_eq!(
            outer(rect(0.5, -0.5, 10.0, 10.0)),
            IRect::new(0, -1, 11, 10)
        );
    }

    #[test]
    fn pack_projects_onto_clearance_boundaries() {
        let obstacle = IRect::new(0, 0, 100, 100);
        let rect = IRect::new(50, 50, 70, 70);
        // Nearest clear position on the 40px clearance boundary: below.
        assert_eq!(pack_board_rect(rect, &[obstacle], 40), (0, 90));
        assert_eq!(
            pack_board_rect(IRect::new(300, 0, 320, 20), &[obstacle], 40),
            (0, 0)
        );
    }

    fn panel_board(parent: &str, gap: f64) -> (ContinuityBoard, Vec<Rect>) {
        let mut scope = object(0, parent);
        scope.is_container = true;
        let mut panel = object(1, &format!("{parent}.telemetry"));
        panel.is_container = true;
        panel.parent = Some(0);
        panel.label = "Telemetry".into();
        let mut a = object(2, &format!("{parent}.telemetry.ingest"));
        a.parent = Some(1);
        let mut b = object(3, &format!("{parent}.telemetry.index"));
        b.parent = Some(1);
        let edge = |id: u32, source: usize, target: usize, index: i64| ContinuityEdge {
            id: EdgeId(id),
            abs_id: format!("({source} -> {target})[{index}]"),
            source,
            target,
            source_arrow: false,
            target_arrow: true,
            index,
        };
        let board = ContinuityBoard {
            objects: vec![scope, panel, a, b],
            edges: vec![edge(0, 2, 3, 0), edge(1, 2, 3, 1), edge(2, 0, 3, 0)],
            ..ContinuityBoard::default()
        };
        let boxes = vec![
            rect(0.0, 0.0, gap + 200.0, 200.0),
            rect(0.0, 0.0, gap + 100.0, 90.0),
            rect(15.0, 0.0, 50.0, 40.0),
            rect(15.0 + gap, 0.0, 50.0, 40.0),
        ];
        (board, boxes)
    }

    fn boards<'a>(
        previous: &'a ContinuityBoard,
        old: &'a [Rect],
        current: &'a ContinuityBoard,
        new: &[Rect],
    ) -> Boards<'a> {
        let (old_children, _) = children(previous);
        let (new_children, new_root_children) = children(current);
        Boards {
            previous,
            current,
            old,
            new: new.to_vec(),
            old_children,
            new_children,
            new_root_children,
            old_by_path: previous
                .objects
                .iter()
                .enumerate()
                .map(|(i, object)| (object.abs_id.to_lowercase(), i))
                .collect(),
        }
    }

    // TestMovedBoardPanels (board_reparent_test.go).
    #[test]
    fn moved_board_panels_pair_transferred_subtrees() {
        let (old, old_boxes) = panel_board("platform", 100.0);
        let (mut cur, cur_boxes) = panel_board("operations", 210.0);
        cur.edges[2].source = 2;
        cur.edges[2].target = 0;
        cur.edges.swap(0, 1);
        let b = boards(&old, &old_boxes, &cur, &cur_boxes);
        let (panels, wires) = moved_board_panels(&b);
        assert_eq!(panels.len(), 1);
        assert_eq!(
            panels[&1],
            vec![
                Anchor { old: 1, current: 1 },
                Anchor { old: 2, current: 2 },
                Anchor { old: 3, current: 3 }
            ]
        );
        assert_eq!(wires, BTreeMap::from([(0, 1), (1, 0)]));

        type Edit = fn(&mut ContinuityBoard, &mut ContinuityBoard, &mut Vec<Rect>);
        let edits: [(&str, Edit); 9] = [
            ("ambiguous on old board", |old, _, _| {
                let mut other = object(9, "other.telemetry");
                other.is_container = true;
                old.objects.push(other);
            }),
            ("new panel title", |_, cur, _| {
                cur.objects[1].label = "Other service".into()
            }),
            ("different label dimensions", |_, cur, _| {
                cur.objects[2].label_size.0 += 1
            }),
            ("different label placement", |_, cur, _| {
                cur.objects[2].label_position = Some(LabelPosition::InsideTopCenter)
            }),
            ("different shape", |_, cur, _| {
                cur.objects[2].shape = "square".into()
            }),
            ("resized leaf", |_, _, boxes| boxes[2].size.height += 1.0),
            ("changed endpoints", |_, cur, _| {
                (cur.edges[0].source, cur.edges[0].target) = (3, 2)
            }),
            ("lost parallel edge", |_, cur, _| {
                cur.edges.remove(0);
            }),
            ("repeated parallel index", |_, cur, _| {
                cur.edges[1].index = 0
            }),
        ];
        for (name, edit) in edits {
            let (mut old, old_boxes) = panel_board("platform", 100.0);
            let (mut cur, mut cur_boxes) = panel_board("operations", 210.0);
            edit(&mut old, &mut cur, &mut cur_boxes);
            let b = boards(&old, &old_boxes, &cur, &cur_boxes);
            let (panels, wires) = moved_board_panels(&b);
            assert!(panels.is_empty() && wires.is_empty(), "{name}");
        }
        let (old, old_boxes) = panel_board("same", 100.0);
        let (cur, cur_boxes) = panel_board("same", 210.0);
        let b = boards(&old, &old_boxes, &cur, &cur_boxes);
        assert!(moved_board_panels(&b).0.is_empty());
    }
}
