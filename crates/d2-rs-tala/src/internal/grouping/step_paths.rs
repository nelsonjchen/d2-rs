// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Step-run identification, from grouping/step_paths.go (v0.10.0), and the
//! step decorations of layoutgraph/sequence.go that it checks.
//!
//! A fused row of Step shapes replaces each ordinary transition with the
//! right-pointing wedge. A run is fused only when its steps form one ordered
//! path of ordinary transitions, the row reads rightward, and no later opaque
//! face would hide a side caption or icon.

use super::*;

/// shape.STEP_WEDGE_WIDTH.
pub(super) const STEP_WEDGE_WIDTH: f64 = 35.0;

/// shape.StepWedgeWidth: a narrow step clamps its wedge to half its width.
pub(super) fn step_wedge_width(width: f64) -> f64 {
    if width <= STEP_WEDGE_WIDTH {
        width / 2.0
    } else {
        STEP_WEDGE_WIDTH
    }
}

/// layoutgraph.SequenceAdvance.
pub(super) fn step_advance(width: f64) -> f64 {
    if width <= 0.0 {
        0.0
    } else {
        width - step_wedge_width(width)
    }
}

/// adapter.go StepPaint: the renderer's paint order and whether the face can
/// cover an earlier sibling's ink. The order is the one-based export index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct StepPaint {
    pub(super) order: usize,
    pub(super) z_index: i64,
    pub(super) opaque: bool,
}

/// Adapter inputs that step grouping reads and the arena does not otherwise
/// keep: each step's paint and caption text, and the edges the adapter keeps
/// explicit or that carry a style.
#[derive(Clone, Debug, Default)]
pub(super) struct StepGroupingInputs {
    pub(super) paints: BTreeMap<NodeId, StepPaint>,
    pub(super) label_texts: BTreeMap<NodeId, String>,
    /// Edge.KeepExplicit, or `Edge.Style != EdgeStyle{}`.
    pub(super) explicit_edges: BTreeSet<EdgeId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum StepSide {
    None,
    Top,
    Bottom,
    Left,
    Right,
}

impl StepSide {
    /// geo.Orientation.IsHorizontal: the left or right side.
    pub(super) fn is_horizontal(self) -> bool {
        matches!(self, StepSide::Left | StepSide::Right)
    }
}

/// layoutgraph.StepDecorationSide.
pub(super) fn step_decoration_side(position: LabelPosition) -> StepSide {
    match position {
        LabelPosition::OutsideTopLeft
        | LabelPosition::OutsideTopCenter
        | LabelPosition::OutsideTopRight => StepSide::Top,
        LabelPosition::OutsideBottomLeft
        | LabelPosition::OutsideBottomCenter
        | LabelPosition::OutsideBottomRight => StepSide::Bottom,
        LabelPosition::OutsideLeftTop
        | LabelPosition::OutsideLeftMiddle
        | LabelPosition::OutsideLeftBottom => StepSide::Left,
        LabelPosition::OutsideRightTop
        | LabelPosition::OutsideRightMiddle
        | LabelPosition::OutsideRightBottom => StepSide::Right,
        _ => StepSide::None,
    }
}

/// layoutgraph.StepDecoration. `rect` is None for Go's nil TopLeft.
#[derive(Clone, Copy, Debug)]
pub(super) struct StepDecoration {
    pub(super) side: StepSide,
    pub(super) rect: Option<Rect>,
    pub(super) owner: Option<NodeId>,
}

impl StepDecoration {
    const EMPTY: Self = Self {
        side: StepSide::None,
        rect: None,
        owner: None,
    };
}

/// Inputs of Node.StepDecorations for one step.
pub(super) struct StepDecorationSource<'a> {
    pub(super) label: Option<(LabelPosition, Size, &'a str)>,
    pub(super) icon: Option<LabelPosition>,
}

/// layoutgraph.Node.StepDecorations: the caption and icon painted outside
/// the step body, with a side caption narrowed to its visible middle band.
pub(super) fn step_decorations(
    owner: NodeId,
    source: &StepDecorationSource<'_>,
    body: Rect,
) -> [StepDecoration; 2] {
    let at = |position: LabelPosition, size: Size| {
        let side = step_decoration_side(position);
        if side == StepSide::None || size.width <= 0.0 || size.height <= 0.0 {
            return StepDecoration::EMPTY;
        }
        StepDecoration {
            side,
            rect: Some(Rect {
                origin: labels::point_on_box(position, body, size),
                size,
            }),
            owner: Some(owner),
        }
    };
    let mut items = [StepDecoration::EMPTY; 2];
    if let Some((position, size, text)) = source.label
        && ArenaGraph::label_position_is_outside(position)
    {
        items[0] = at(position, size);
        if let Some(b) = items[0].rect.as_mut()
            && items[0].side.is_horizontal()
        {
            // Text is centered on its measured line box. Require intrusion
            // into its middle band, away from the leading above and below.
            b.origin.y += size.height / 4.0;
            b.size.height = size.height / 2.0;
            if !frame_clearance::plain_caption_spacing(text) {
                // SVG collapses runs of spaces. One line height on both sides
                // per collapsed byte bounds the space lost.
                if text.len() > 1024 || text.contains(['\r', '\n', '\t']) {
                    items[0] = StepDecoration::EMPTY;
                } else {
                    let collapsed = go_fields_join(text);
                    let inset = (text.len() - collapsed.len()) as f64 * size.height;
                    if collapsed.is_empty() || b.size.width <= 2.0 * inset {
                        items[0] = StepDecoration::EMPTY;
                    } else {
                        b.origin.x += inset;
                        b.size.width -= 2.0 * inset;
                    }
                }
            }
        }
    }
    if let Some(position) = source.icon
        && ArenaGraph::label_position_is_outside(position)
    {
        let side = frame_clearance::icon_size(body, position);
        items[1] = at(
            position,
            Size {
                width: side,
                height: side,
            },
        );
    }
    items
}

/// Go `strings.Join(strings.Fields(text), " ")`: Unicode spaces split fields.
fn go_fields_join(text: &str) -> String {
    text.split(char::is_whitespace)
        .filter(|field| !field.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// step_paths.go laterOpaqueStep.
fn later_opaque_step(face: Option<StepPaint>, owner: Option<StepPaint>) -> bool {
    match (face, owner) {
        (Some(face), Some(owner)) => {
            face.opaque
                && (face.z_index > owner.z_index
                    || face.z_index == owner.z_index && face.order > owner.order)
        }
        _ => false,
    }
}

/// step_paths.go stepCoversDecoration: at each height the step is a strip
/// of constant width shifted by its two matching chevrons.
fn step_covers_decoration(x: f64, width: f64, height: f64, b: Rect, full_cover_only: bool) -> bool {
    let top = b.origin.y.max(0.0);
    let bottom = height.min(b.origin.y + b.size.height);
    if top >= bottom {
        return false;
    }
    let wedge = step_wedge_width(width);
    let offset = |y: f64| wedge * (1.0 - (2.0 * y / height - 1.0).abs());
    let min_offset = offset(top).min(offset(bottom));
    let max_offset = offset(bottom.min(top.max(height / 2.0)));
    if full_cover_only {
        // Leave one pixel for export rounding on every side.
        return b.origin.y >= 1.0
            && b.origin.y + b.size.height <= height - 1.0
            && b.origin.x >= x + max_offset + 1.0
            && b.origin.x + b.size.width <= x + width - wedge + min_offset - 1.0;
    }
    let left = x + min_offset;
    let right = x + width - wedge + max_offset;
    right.min(b.origin.x + b.size.width) - left.max(b.origin.x) >= 1.0
}

/// grouping.sequenceStepWidth: an automatically sized step needs room for
/// the full wedge; an explicitly sized step keeps its measured width.
pub(super) fn sequence_step_width(node: &ArenaNode) -> f64 {
    if node.desired_width.is_none() && node.rect.size.width <= STEP_WEDGE_WIDTH {
        2.0 * STEP_WEDGE_WIDTH
    } else {
        node.rect.size.width
    }
}

struct StepNetwork {
    links: BTreeMap<NodeId, Vec<EdgeId>>,
    parallel: BTreeSet<EdgeId>,
}

impl ArenaGraph {
    pub(super) fn step_decoration_source(&self, node: NodeId) -> StepDecorationSource<'_> {
        decoration_source(
            &self.nodes[node.0 as usize],
            self.step_inputs
                .label_texts
                .get(&node)
                .map_or("", String::as_str),
        )
    }

    fn step_adjacent(&self, node: NodeId, edge: EdgeId) -> NodeId {
        let record = &self.edge_records[edge.0 as usize];
        if record.from == node {
            record.to
        } else {
            record.from
        }
    }

    fn has_arrow_to(&self, edge: EdgeId, node: NodeId) -> bool {
        let record = &self.edge_records[edge.0 as usize];
        (node == record.from && record.source_arrow) || (node == record.to && record.target_arrow)
    }

    /// step_paths.go implicitStepTransition.
    pub(super) fn implicit_step_transition(&self, edge: EdgeId) -> bool {
        let e = &self.edge_records[edge.0 as usize];
        let ordinary = |head: &Option<String>| {
            head.as_deref()
                .is_none_or(|head| head.is_empty() || head == "none" || head == "triangle")
        };
        !self.step_inputs.explicit_edges.contains(&edge)
            && e.from != e.to
            && !e.is_invisible()
            && !e.is_curve
            && !e.has_table_column()
            && e.label.is_none()
            && e.source_arrowhead_label.is_none()
            && e.target_arrowhead_label.is_none()
            && ordinary(&e.source_arrowhead)
            && ordinary(&e.target_arrowhead)
            && !(e.source_arrow && e.target_arrow)
    }

    /// step_paths.go rightwardStepRow: only an explicit direction other than
    /// right on the step's own container stops a row.
    pub(super) fn rightward_step_row(&self, first: NodeId) -> bool {
        let container = self.nodes[first.0 as usize].container;
        self.scoring_directions
            .get(&container)
            .is_none_or(|direction| *direction == Direction::Right)
    }

    /// step_paths.go identifySequences over one container's candidate steps,
    /// already filtered to active, visible, movable, non-container steps.
    pub(super) fn identify_step_sequences(
        &self,
        steps: &[NodeId],
        check_path: &mut dyn FnMut(&Self, &[NodeId]) -> bool,
    ) -> Vec<Vec<NodeId>> {
        if steps.len() < 2 || !self.rightward_step_row(steps[0]) {
            return Vec::new();
        }
        let mut net = StepNetwork {
            links: steps.iter().map(|&n| (n, Vec::new())).collect(),
            parallel: BTreeSet::new(),
        };
        let mut first = BTreeMap::<(i64, i64), EdgeId>::new();
        for &n in steps {
            let edges = self.nodes[n.0 as usize].edges.read().to_vec();
            for e in edges {
                let record = &self.edge_records[e.0 as usize];
                let to = record.to;
                if record.from != n || !net.links.contains_key(&to) {
                    continue;
                }
                net.links.get_mut(&n).unwrap().push(e);
                net.links.get_mut(&to).unwrap().push(e);
                let (a, b) = (
                    self.nodes[n.0 as usize].tala_id,
                    self.nodes[to.0 as usize].tala_id,
                );
                let pair = (a.min(b), a.max(b));
                if let Some(&previous) = first.get(&pair) {
                    net.parallel.insert(previous);
                    net.parallel.insert(e);
                } else {
                    first.insert(pair, e);
                }
            }
        }
        let mut sequences = Vec::new();
        let mut seen = BTreeSet::new();
        for &seed in steps {
            if seen.contains(&seed) {
                continue;
            }
            let component = self.collect_steps(&net, seed, &mut seen, false);
            sequences.extend(self.step_paths(&net, &component, check_path));
        }
        sequences
    }

    fn collect_steps(
        &self,
        net: &StepNetwork,
        start: NodeId,
        seen: &mut BTreeSet<NodeId>,
        split: bool,
    ) -> Vec<NodeId> {
        let mut nodes = vec![start];
        seen.insert(start);
        let mut i = 0;
        while i < nodes.len() {
            let node = nodes[i];
            for &e in &net.links[&node] {
                let next = self.step_adjacent(node, e);
                if !seen.contains(&next) && !(split && net.parallel.contains(&e)) {
                    seen.insert(next);
                    nodes.push(next);
                }
            }
            i += 1;
        }
        nodes
    }

    /// step_paths.go stepNetwork.paths: multiple edges may join rows that
    /// each form a complete path; those edges stay explicit.
    fn step_paths(
        &self,
        net: &StepNetwork,
        component: &[NodeId],
        check_path: &mut dyn FnMut(&Self, &[NodeId]) -> bool,
    ) -> Vec<Vec<NodeId>> {
        if component.len() < 2 {
            return Vec::new();
        }
        if net.parallel.is_empty() {
            return self
                .ordered_step_path(net, component, check_path)
                .into_iter()
                .collect();
        }
        let mut seen = BTreeSet::new();
        let mut part = BTreeMap::new();
        let mut paths = Vec::new();
        for &node in component {
            if seen.contains(&node) {
                continue;
            }
            let group = self.collect_steps(net, node, &mut seen, true);
            let Some(path) = self.ordered_step_path(net, &group, check_path) else {
                return Vec::new();
            };
            for &member in &path {
                part.insert(member, paths.len());
            }
            paths.push(path);
        }
        for n in component {
            for &e in &net.links[n] {
                let record = &self.edge_records[e.0 as usize];
                if net.parallel.contains(&e) && part.get(&record.from) == part.get(&record.to) {
                    return Vec::new();
                }
            }
        }
        paths
    }

    /// step_paths.go stepNetwork.orderedPath.
    fn ordered_step_path(
        &self,
        net: &StepNetwork,
        group: &[NodeId],
        check_path: &mut dyn FnMut(&Self, &[NodeId]) -> bool,
    ) -> Option<Vec<NodeId>> {
        let mut ends = Vec::new();
        for n in group {
            let mut degree = 0;
            for &e in &net.links[n] {
                if net.parallel.contains(&e) {
                    continue;
                }
                if !self.implicit_step_transition(e) {
                    return None;
                }
                degree += 1;
            }
            if degree == 1 {
                ends.push(*n);
            } else if degree != 2 {
                return None;
            }
        }
        if ends.len() != 2 {
            return None;
        }
        for start in ends {
            let mut path = Vec::new();
            let mut previous = None;
            let mut current = Some(start);
            while let Some(n) = current {
                path.push(n);
                let mut next = None;
                for &e in &net.links[&n] {
                    if previous == Some(e) || net.parallel.contains(&e) {
                        continue;
                    }
                    if !self.has_arrow_to(e, n) {
                        next = Some(self.step_adjacent(n, e));
                        previous = Some(e);
                    }
                    break;
                }
                current = next;
            }
            if path.len() == group.len() {
                return check_path(self, &path).then_some(path);
            }
        }
        None
    }

    /// step_paths.go compatibleStepGeometry: a fused row shares a height and
    /// matching wedges, and no later opaque face hides a side decoration.
    pub(super) fn compatible_step_geometry(&self, steps: &[NodeId]) -> bool {
        let node = |n: NodeId| &self.nodes[n.0 as usize];
        let wedge = step_wedge_width(sequence_step_width(node(steps[0])));
        let mut max_height = 0.0_f64;
        let mut min_authored_height = f64::INFINITY;
        for &n in steps {
            let record = node(n);
            max_height = max_height.max(record.rect.size.height);
            if record.desired_height.is_some() {
                min_authored_height = min_authored_height.min(record.rect.size.height);
            }
            if max_height > min_authored_height
                || step_wedge_width(sequence_step_width(record)) != wedge
            {
                return false;
            }
        }

        let mut decorations = Vec::new();
        let mut x = 0.0;
        for (i, &n) in steps.iter().enumerate() {
            let width = sequence_step_width(node(n));
            let body = Rect {
                origin: Point { x, y: 0.0 },
                size: Size {
                    width,
                    height: max_height,
                },
            };
            let source = self.step_decoration_source(n);
            for (index, mut decoration) in
                step_decorations(n, &source, body).into_iter().enumerate()
            {
                let full_cover_only = decoration.rect.is_none();
                if full_cover_only {
                    // With multiline or heavily spaced text the glyphs cannot
                    // be located; a face covering the entire label still hides it.
                    let Some((position, size, text)) = source.label else {
                        continue;
                    };
                    if index != 0 || size.width <= 0.0 || size.height <= 0.0 {
                        continue;
                    }
                    decoration.side = step_decoration_side(position);
                    if !decoration.side.is_horizontal() || go_trim_space(text).is_empty() {
                        continue;
                    }
                    decoration.rect = Some(Rect {
                        origin: labels::point_on_box(position, body, size),
                        size,
                    });
                } else {
                    decorations.push(decoration);
                }
                if !decoration.side.is_horizontal() {
                    continue;
                }
                if self.step_face_covers(steps, i, x, max_height, decoration, full_cover_only) {
                    return false;
                }
            }
            x += step_advance(width);
        }
        // Sweep the painted rectangles from left to right. Decorations on
        // the same step cannot be separated by keeping a connector explicit.
        decorations.sort_by(|a, b| {
            let (a, b) = (a.rect.unwrap(), b.rect.unwrap());
            a.origin.x.total_cmp(&b.origin.x)
        });
        for (i, a) in decorations.iter().enumerate() {
            let ra = a.rect.unwrap();
            for b in &decorations[i + 1..] {
                let rb = b.rect.unwrap();
                if rb.origin.x >= ra.origin.x + ra.size.width {
                    break;
                }
                if a.owner != b.owner && frame_clearance::overlaps(ra, rb) {
                    return false;
                }
            }
        }
        true
    }

    /// step_paths.go stepFaceCovers.
    fn step_face_covers(
        &self,
        steps: &[NodeId],
        i: usize,
        mut x: f64,
        height: f64,
        decoration: StepDecoration,
        full_cover_only: bool,
    ) -> bool {
        let b = decoration.rect.expect("located decoration");
        let owner = self.step_inputs.paints.get(&steps[i]).copied();
        let leftward = decoration.side == StepSide::Left;
        let mut j = i as isize;
        loop {
            j += if leftward { -1 } else { 1 };
            if j < 0 || j as usize >= steps.len() {
                return false;
            }
            let other = steps[j as usize];
            let width = sequence_step_width(&self.nodes[other.0 as usize]);
            if leftward {
                x -= step_advance(width);
                if x + width <= b.origin.x {
                    return false;
                }
            } else {
                let previous = steps[j as usize - 1];
                x += step_advance(sequence_step_width(&self.nodes[previous.0 as usize]));
                if x >= b.origin.x + b.size.width {
                    return false;
                }
            }
            if later_opaque_step(self.step_inputs.paints.get(&other).copied(), owner)
                && step_covers_decoration(x, width, height, b, full_cover_only)
            {
                return true;
            }
        }
    }
}

/// Go strings.TrimSpace.
pub(super) fn go_trim_space(text: &str) -> &str {
    text.trim_matches(char::is_whitespace)
}

fn decoration_source<'a>(node: &ArenaNode, text: &'a str) -> StepDecorationSource<'a> {
    StepDecorationSource {
        label: node
            .label_size
            .map(|size| (node.label_position, size, text)),
        icon: node.has_icon.then_some(node.icon_position).flatten(),
    }
}

/// adapter.go: explicit steps can be placed in either order on a row. An
/// edge between two steps keeps room for both facing overhangs of each fixed
/// caption and icon above or below them.
pub(super) fn adapter_step_min_width(
    a: &ArenaNode,
    a_text: &str,
    b: &ArenaNode,
    b_text: &str,
) -> Option<f64> {
    if a.shape != ShapeKind::Step || b.shape != ShapeKind::Step {
        return None;
    }
    let body = |node: &ArenaNode| Rect {
        origin: Point::default(),
        size: node.rect.size,
    };
    let ae = step_decorations(NodeId(0), &decoration_source(a, a_text), body(a));
    let be = step_decorations(NodeId(0), &decoration_source(b, b_text), body(b));
    let mut min_width = None::<f64>;
    for left in ae {
        if !matches!(left.side, StepSide::Top | StepSide::Bottom) {
            continue;
        }
        for right in be {
            if right.side != left.side {
                continue;
            }
            let (l, r) = (left.rect.unwrap(), right.rect.unwrap());
            let gap = (l.origin.x + l.size.width - a.rect.size.width - r.origin.x)
                .max(r.origin.x + r.size.width - b.rect.size.width - l.origin.x)
                + frame_clearance::LABEL_PADDING;
            let gap = gap.ceil();
            min_width = Some(min_width.map_or(gap, |width| width.max(gap)));
        }
    }
    min_width
}

impl StepGroupingInputs {
    /// adapter.go's StepPaint, unpaintedSteps and KeepExplicit translation.
    pub(super) fn from_input(input: &Graph) -> Self {
        // StepPaint.Order is the one-based index in d2graph's Objects.
        let order: Vec<NodeId> = if !input.source_object_order.is_empty() {
            input.source_object_order.clone()
        } else if !input.node_order_override.is_empty() {
            input.node_order_override.clone()
        } else {
            input.nodes().map(|(id, _)| id).collect()
        };
        let mut inputs = Self::default();
        let mut unpainted = BTreeSet::new();
        let patterns = crate::theme_rules::ThemeFillPatterns::of(input);
        let is_step = |id: NodeId| {
            input
                .node(id)
                .is_some_and(|node| node.shape == ShapeKind::Step)
        };
        for (index, &id) in order.iter().enumerate() {
            let Some(node) = input.node(id) else {
                continue;
            };
            if node.shape != ShapeKind::Step {
                continue;
            }
            if let Some(attrs) = node.d2_tala_attributes {
                inputs.paints.insert(
                    id,
                    StepPaint {
                        order: index + 1,
                        z_index: 0,
                        opaque: attrs.opaque_face,
                    },
                );
                if crate::theme_rules::unpainted_body(&attrs, patterns.as_ref(), id) {
                    unpainted.insert(id);
                }
            }
            if let Some(text) = input.node_labels.get(&id) {
                inputs.label_texts.insert(id, text.clone());
            }
        }
        for (id, edge) in input.edges() {
            let declarations = input.edge_arrowhead_declarations(id);
            let keep_explicit = input.edge_tooltip(id).is_some()
                || input.edge_link(id).is_some()
                || input.connection_icon(id).has_icon()
                || input
                    .target_edge_classes
                    .get(&id)
                    .is_some_and(|classes| !classes.is_empty())
                || declarations.source.is_some()
                || declarations.target.is_some()
                // The text or icon may be visible even when the wedge is not.
                || is_step(edge.source)
                    && is_step(edge.target)
                    && (unpainted.contains(&edge.source) || unpainted.contains(&edge.target));
            // The explicit EdgeStyle strings, plus the validated numeric and
            // boolean scalars the lowered style does not keep.
            let style_declared = crate::EdgeStyle {
                language: None,
                ..input.edge_style(id)
            } != crate::EdgeStyle::default()
                || input
                    .d2_edge_validation(id)
                    .is_some_and(|validation| !validation.attributes.style.is_empty());
            if keep_explicit || style_declared {
                inputs.explicit_edges.insert(id);
            }
        }
        inputs
    }
}
