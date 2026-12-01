// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Sequence diagrams v2.
//!
//! Port of `d2layouts/d2sequence2/sequencediagram.go` at upstream v0.10.1
//! (`0efc17b2d`). Participant placement, the source-ordered timeline,
//! activation extents, and frame geometry stay separate passes, as in Go.
//!
//! `lib.rs` does not call this module yet. The hyphenated shape needs a v2
//! bit the compiler lane owns; folding it into `is_sequence_diagram` would
//! send v2 boards through `sequence.rs`.
#![allow(dead_code)]

use d2_rs_core::LabelPosition;
use std::collections::HashMap;

const PADDING: f64 = 24.0;
const FRAME_PADDING: f64 = 10.0;
const DEFAULT_HORIZONTAL_GAP: f64 = 16.0;
const DEFAULT_LANE_STEP: f64 = 122.0;
const DEFAULT_VERTICAL_GAP: f64 = 12.0;
const DEFAULT_ROW_STEP: f64 = 46.0;
const SPAN_WIDTH: f64 = 10.0;
const SPAN_PADDING: f64 = 10.0;
const LABEL_PADDING: f64 = 5.0;
const LEFT_LABEL_POSITION: f64 = 1.0 / 4.0;
const CENTER_LABEL_POSITION: f64 = 2.0 / 4.0;
const RIGHT_LABEL_POSITION: f64 = 3.0 / 4.0;
const SEQUENCE_ACTIVATION_Z: i32 = 4;
const LIFELINE_END_SUFFIX: &str = "-lifeline-end";
const N3: &str = "N3";
const MAX_ICON_SIZE: f64 = 64.0;
const THREE_DEE_OFFSET: f64 = 15.0;
const MULTIPLE_OFFSET: f64 = 10.0;
const MIN_ARROWHEAD_STROKE_WIDTH: f64 = 2.0;
const ARROWHEAD_PADDING: f64 = 2.0;

const SHAPE_SEQUENCE_V2: &str = "sequence-diagram";
const SHAPE_SEQUENCE_V1: &str = "sequence_diagram";
const SHAPE_EDGE_GROUP: &str = "edge-group";
const SHAPE_ACTOR_GROUP: &str = "actor-group";
const SHAPE_CHECKPOINT: &str = "sequence-diagram-checkpoint";
const SHAPE_ACTOR: &str = "actor";
const SHAPE_PAGE: &str = "page";
const SHAPE_HEXAGON: &str = "hexagon";

type Id = usize;

/// One measured sequence-diagram graph, in the shape `Layout` mutates.
///
/// The compiler adapter fills this from a D2 graph. Tests build it from a
/// captured pre-layout snapshot. `layout` then writes the same boxes, routes,
/// and generated lifelines Go writes.
pub(crate) struct Diagram {
    pub(crate) objects: Vec<Obj>,
    pub(crate) edges: Vec<Edg>,
    root: Id,
    mirrored: bool,
    actors: Vec<Id>,
    lanes: Vec<Id>,
    spans: Vec<Id>,
    events: Vec<Id>,
    groups: Vec<Id>,
    actor_groups: Vec<Id>,
    checkpoints: Vec<Id>,
    owner: HashMap<Id, Id>,
    rank: HashMap<Id, usize>,
    depth: HashMap<Id, i32>,
    timeline: Vec<Item>,
    empty_spans: HashMap<Id, f64>,
    frame_top: HashMap<Id, f64>,
    frame_bottom: HashMap<Id, f64>,
    hgap: f64,
    vgap: f64,
}

/// A participant, span, note, frame, or generated repeat.
pub(crate) struct Obj {
    pub(crate) id: String,
    pub(crate) id_val: String,
    pub(crate) abs: String,
    pub(crate) parent: Option<Id>,
    pub(crate) shape: String,
    pub(crate) children: Vec<Id>,
    /// Lowercase formatted id, matching Go's `Children` map key.
    child_keys: Vec<String>,
    pub(crate) order: Vec<u64>,
    pub(crate) decl: i64,
    /// Declaration-reference scopes, in reference order. `None` is the diagram root.
    pub(crate) ref_scopes: Vec<Option<Id>>,
    pub(crate) vgap: Option<f64>,
    pub(crate) hgap: Option<f64>,
    pub(crate) ggap: Option<f64>,
    pub(crate) w_attr: Option<f64>,
    pub(crate) h_attr: Option<f64>,
    pub(crate) label: String,
    pub(crate) lw: i32,
    pub(crate) lh: i32,
    pub(crate) label_pos: Option<LabelPosition>,
    pub(crate) icon: bool,
    /// Resolved icon position. `actorAppearance` fills `inside-middle-center`
    /// when unset (`sequencediagram.go:208-211`). Spacing reads this, not the
    /// label position (`d2graph.go:2387-2414`).
    pub(crate) icon_pos: Option<LabelPosition>,
    pub(crate) branched: bool,
    pub(crate) is_3d: bool,
    pub(crate) multiple: bool,
    pub(crate) x: f64,
    pub(crate) y: f64,
    pub(crate) w: f64,
    pub(crate) h: f64,
    pub(crate) z: i32,
    pub(crate) stroke: Option<String>,
    pub(crate) stroke_dash: Option<String>,
}

/// A message, divider, or generated lifeline segment.
pub(crate) struct Edg {
    pub(crate) src: Id,
    /// Real destination. Lifelines have none; their id is [`Edg::lifeline_id`].
    pub(crate) dst: Option<Id>,
    pub(crate) lifeline: bool,
    pub(crate) lifeline_id: String,
    pub(crate) order: Vec<u64>,
    pub(crate) decl: i64,
    pub(crate) number: i32,
    pub(crate) vgap: Option<f64>,
    pub(crate) label: String,
    pub(crate) lw: i32,
    pub(crate) lh: i32,
    /// Authored `label.near` keyword, not the resolved position.
    pub(crate) near_keyword: Option<String>,
    pub(crate) label_pos: Option<LabelPosition>,
    pub(crate) label_pct: Option<f64>,
    pub(crate) src_arrow: bool,
    pub(crate) dst_arrow: bool,
    pub(crate) src_arrow_shape: String,
    pub(crate) dst_arrow_shape: String,
    /// `style.filled` on the arrowhead, when the compiler set it. Unset stays the shape default.
    pub(crate) src_filled: Option<bool>,
    pub(crate) dst_filled: Option<bool>,
    pub(crate) src_label: String,
    pub(crate) dst_label: String,
    pub(crate) src_lw: i32,
    pub(crate) src_lh: i32,
    pub(crate) dst_lw: i32,
    pub(crate) dst_lh: i32,
    pub(crate) ref_scopes: Vec<Option<Id>>,
    pub(crate) route: Vec<(f64, f64)>,
    pub(crate) z: i32,
    pub(crate) stroke_width: Option<i32>,
    pub(crate) stroke_width_offset: f64,
    pub(crate) stroke: Option<String>,
    pub(crate) stroke_dash: Option<String>,
}

struct Item {
    frame: Option<Id>,
    object: Option<Id>,
    edge: Option<usize>,
    after_gap: Option<f64>,
    pos: Vec<u64>,
    above: f64,
    below: f64,
    loop_height: f64,
    span_minimums: Vec<SpanMinimum>,
    y: f64,
}

struct SpanMinimum {
    first: usize,
    height: f64,
}

struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

struct Spacing {
    top: f64,
    right: f64,
    bottom: f64,
    left: f64,
}

impl Diagram {
    /// Places one sequence diagram. `cancelled` is Go's `ctx.Err` check.
    pub(crate) fn layout(&mut self, cancelled: impl Fn() -> bool) -> Result<(), String> {
        if cancelled() {
            return Err("layout cancelled".to_owned());
        }
        self.hgap = gap(
            self.objects[self.root].hgap,
            gap(self.objects[self.root].ggap, DEFAULT_HORIZONTAL_GAP),
        );
        self.vgap = gap(
            self.objects[self.root].vgap,
            gap(self.objects[self.root].ggap, DEFAULT_VERTICAL_GAP),
        );
        self.collect(self.root, None, 0)?;
        for (i, actor) in self.lanes.clone().into_iter().enumerate() {
            self.rank.insert(actor, i);
        }
        self.build_timeline();
        self.place_actors(&HashMap::new());
        if cancelled() {
            return Err("layout cancelled".to_owned());
        }
        self.place_timeline();
        self.place_spans();
        self.place_notes();
        self.place_checkpoints();
        self.route_endpoints();
        self.place_message_groups();
        self.finish_actors();
        self.place_actor_groups();
        self.fit_root();
        Ok(())
    }

    fn collect(&mut self, parent: Id, actor: Option<Id>, depth: i32) -> Result<(), String> {
        let children = self.sequence_children(parent);
        for o in children {
            // A nil box is the unmeasured default. An authored 0×0 box stays 0 (`width: 0; height: 0`).
            if self.objects[o].w == 0.0
                && self.objects[o].h == 0.0
                && self.objects[o].w_attr.is_none()
                && self.objects[o].h_attr.is_none()
            {
                self.objects[o].w = 100.0;
                self.objects[o].h = 60.0;
            }
            if self.is_sequence_diagram(o) {
                return Err(format!(
                    "actors in sequence diagrams cannot themselves be sequence diagrams: {}",
                    self.objects[o].abs
                ));
            }
            if self.objects[o].shape == SHAPE_EDGE_GROUP || self.is_branch(o) {
                self.groups.push(o);
                set_position(&mut self.objects[o].label_pos, LabelPosition::InsideTopLeft);
                self.collect(o, actor, depth)?;
                continue;
            }
            if self.objects[o].shape == SHAPE_CHECKPOINT {
                self.checkpoints.push(o);
                continue;
            }
            if self.objects[o].shape == SHAPE_ACTOR_GROUP {
                self.actor_groups.push(o);
                if self.objects[o].children.is_empty() {
                    self.lanes.push(o);
                }
                set_position(
                    &mut self.objects[o].label_pos,
                    LabelPosition::InsideTopCenter,
                );
                self.collect(o, None, 0)?;
                continue;
            }
            if actor.is_none() {
                self.actors.push(o);
                self.lanes.push(o);
                self.owner.insert(o, o);
                self.actor_appearance(o);
                self.collect(o, Some(o), 0)?;
            } else {
                let actor = actor.expect("actor");
                self.owner.insert(o, actor);
                if self.objects[o].shape.is_empty() {
                    self.spans.push(o);
                    self.depth.insert(o, depth);
                    if self.has_label(o) {
                        set_position(
                            &mut self.objects[o].label_pos,
                            LabelPosition::OutsideRightMiddle,
                        );
                    }
                    self.collect(o, Some(actor), depth + 1)?;
                } else {
                    if self.objects[o].shape == SHAPE_ACTOR {
                        // `o.Attributes = actor.Attributes`, then restore order,
                        // declaration, and vertical gap (`sequencediagram.go:183-193`).
                        // Box size, label, icon position, and style come from the actor.
                        let order = self.objects[o].order.clone();
                        let declaration = self.objects[o].decl;
                        let after_gap = self.objects[o].vgap;
                        let src = &self.objects[actor];
                        let label = src.label.clone();
                        let lw = src.lw;
                        let lh = src.lh;
                        let icon = src.icon;
                        let icon_pos = src.icon_pos;
                        let label_pos = src.label_pos;
                        let (w, h) = (src.w, src.h);
                        let is_3d = src.is_3d;
                        let multiple = src.multiple;
                        let stroke = src.stroke.clone();
                        let stroke_dash = src.stroke_dash.clone();
                        let hgap = src.hgap;
                        let ggap = src.ggap;
                        let w_attr = src.w_attr;
                        let h_attr = src.h_attr;
                        let dst = &mut self.objects[o];
                        dst.label = label;
                        dst.lw = lw;
                        dst.lh = lh;
                        dst.icon = icon;
                        dst.icon_pos = icon_pos;
                        dst.order = order;
                        dst.decl = declaration;
                        dst.vgap = after_gap;
                        dst.shape = SHAPE_ACTOR.to_owned();
                        dst.w = w;
                        dst.h = h;
                        dst.label_pos = label_pos;
                        dst.is_3d = is_3d;
                        dst.multiple = multiple;
                        dst.stroke = stroke;
                        dst.stroke_dash = stroke_dash;
                        dst.hgap = hgap;
                        dst.ggap = ggap;
                        dst.w_attr = w_attr;
                        dst.h_attr = h_attr;
                    } else {
                        set_position(
                            &mut self.objects[o].label_pos,
                            LabelPosition::InsideMiddleCenter,
                        );
                    }
                    self.events.push(o);
                    self.collect(o, Some(actor), depth)?;
                }
            }
        }
        Ok(())
    }

    fn actor_appearance(&mut self, o: Id) {
        if self.objects[o].icon && self.objects[o].shape != "image" {
            set_position(
                &mut self.objects[o].label_pos,
                LabelPosition::OutsideTopCenter,
            );
            set_position(
                &mut self.objects[o].icon_pos,
                LabelPosition::InsideMiddleCenter,
            );
        } else if self.has_outside_bottom_label(o) {
            set_position(
                &mut self.objects[o].label_pos,
                LabelPosition::OutsideBottomCenter,
            );
        } else {
            set_position(
                &mut self.objects[o].label_pos,
                LabelPosition::InsideMiddleCenter,
            );
        }
    }

    fn build_timeline(&mut self) {
        let edges: Vec<usize> = self
            .edges
            .iter()
            .enumerate()
            .filter(|(_, e)| !e.lifeline)
            .map(|(i, _)| i)
            .collect();
        let events = self.events.clone();
        let checkpoints = self.checkpoints.clone();
        let spans = self.spans.clone();
        let groups = self.groups.clone();
        let mut items = Vec::new();
        let mut used_spans = vec![false; self.objects.len()];
        let mut used_frames = vec![false; self.objects.len()];
        let mark_spans = |objects: &Vec<Obj>, start: Option<Id>, used: &mut [bool]| {
            let mut p = start;
            while let Some(id) = p {
                if objects[id].shape.is_empty() && self.depth.contains_key(&id) && !used[id] {
                    used[id] = true;
                    p = objects[id].parent;
                } else {
                    break;
                }
            }
        };
        let add = |items: &mut Vec<Item>, objects: &Vec<Obj>, used: &mut [bool], it: Item| {
            let mut f = it.frame;
            while let Some(id) = f {
                if used[id] {
                    break;
                }
                used[id] = true;
                f = containing_frame(objects, objects[id].parent);
            }
            items.push(it);
        };
        for e in edges {
            mark_spans(&self.objects, Some(self.edges[e].src), &mut used_spans);
            if let Some(dst) = self.edges[e].dst {
                mark_spans(&self.objects, Some(dst), &mut used_spans);
            }
            let frame = self.declaration_frame_edge(e);
            let it = Item {
                frame,
                object: None,
                edge: Some(e),
                after_gap: self.edges[e].vgap,
                pos: self.edges[e].order.clone(),
                above: 0.0,
                below: 0.0,
                loop_height: 0.0,
                span_minimums: Vec::new(),
                y: 0.0,
            };
            add(&mut items, &self.objects, &mut used_frames, it);
        }
        for o in events.into_iter().chain(checkpoints) {
            mark_spans(&self.objects, self.objects[o].parent, &mut used_spans);
            let mut frame = containing_frame(&self.objects, self.objects[o].parent);
            if let Some(scope) = self.declaration_scope_obj(o) {
                if frame.is_none() {
                    frame = containing_frame(&self.objects, scope);
                }
            }
            let it = Item {
                frame,
                object: Some(o),
                edge: None,
                after_gap: self.objects[o].vgap,
                pos: self.objects[o].order.clone(),
                above: 0.0,
                below: 0.0,
                loop_height: 0.0,
                span_minimums: Vec::new(),
                y: 0.0,
            };
            add(&mut items, &self.objects, &mut used_frames, it);
        }
        for o in spans {
            if used_spans[o] {
                continue;
            }
            let mut frame = containing_frame(&self.objects, self.objects[o].parent);
            if let Some(scope) = self.declaration_scope_obj(o) {
                if frame.is_none() {
                    frame = containing_frame(&self.objects, scope);
                }
            }
            add(
                &mut items,
                &self.objects,
                &mut used_frames,
                Item {
                    frame,
                    object: Some(o),
                    edge: None,
                    after_gap: None,
                    pos: self.objects[o].order.clone(),
                    above: 0.0,
                    below: 0.0,
                    loop_height: 0.0,
                    span_minimums: Vec::new(),
                    y: 0.0,
                },
            );
        }
        for f in groups.into_iter().rev() {
            if used_frames[f] {
                continue;
            }
            let mut frame = containing_frame(&self.objects, self.objects[f].parent);
            if let Some(scope) = self.declaration_scope_obj(f) {
                if frame.is_none() {
                    frame = containing_frame(&self.objects, scope);
                }
            }
            add(
                &mut items,
                &self.objects,
                &mut used_frames,
                Item {
                    frame,
                    object: Some(f),
                    edge: None,
                    after_gap: None,
                    pos: self.objects[f].order.clone(),
                    above: 0.0,
                    below: 0.0,
                    loop_height: 0.0,
                    span_minimums: Vec::new(),
                    y: 0.0,
                },
            );
        }
        items.sort_by(|a, b| a.pos.cmp(&b.pos));
        for it in &mut items {
            if let Some(o) = it.object {
                if self.is_group(o) || self.is_branch(o) {
                    it.below = go_max(40.0, f64::from(self.objects[o].lh) + FRAME_PADDING * 2.0);
                } else if self.objects[o].shape == SHAPE_CHECKPOINT {
                    for actor in &self.actors {
                        let (margin, _) = self.spacing(*actor);
                        it.above = go_max(it.above, self.objects[*actor].h / 2.0 + margin.top);
                        it.below = go_max(it.below, self.objects[*actor].h / 2.0 + margin.bottom);
                    }
                } else if self.depth.contains_key(&o) {
                    it.above = SPAN_PADDING;
                    it.below = SPAN_PADDING;
                } else {
                    let (margin, _) = self.spacing(o);
                    it.above = self.objects[o].h / 2.0 + margin.top;
                    it.below = self.objects[o].h / 2.0 + margin.bottom;
                }
                continue;
            }
            let e = it.edge.expect("edge item");
            let h = f64::from(self.edges[e].lh) / 2.0;
            it.above = h;
            it.below = h;
            if self.same_owner_edge(e) {
                it.loop_height = go_max(32.0, f64::from(self.edges[e].lh) + 12.0);
                it.below = it.loop_height + h;
            }
            let position = message_label_position(&self.edges[e]);
            if position.is_outside()
                && (!self.edges[e].label.is_empty() || self.edges[e].number > 0)
            {
                let extent = f64::from(self.edges[e].lh)
                    + LABEL_PADDING
                    + message_stroke_width(&self.edges[e]) / 2.0;
                if bottom_message_label(position) {
                    it.above = 0.0;
                    it.below = it.loop_height + extent;
                } else {
                    it.above = extent;
                    it.below = it.loop_height;
                }
            }
            if has_endpoint_labels(&self.edges[e]) {
                let reversed = self.rank[&self.owner[&self.edges[e].src]]
                    > self.rank[&self.owner[&self.edges[e].dst.expect("dst")]];
                let mut run = message_label_run(&self.edges[e], reversed);
                if reversed {
                    run = -run;
                }
                let mut route = vec![(0.0, 0.0), (run, 0.0)];
                if it.loop_height > 0.0 {
                    route.push((run, it.loop_height));
                    route.push((0.0, it.loop_height));
                }
                let b = endpoint_label_bounds(&self.edges[e], &route);
                it.above = go_max(it.above, -b.min_y);
                it.below = go_max(it.below, b.max_y);
            }
        }
        self.timeline = items;
        self.reserve_span_extents();
    }

    fn reserve_span_extents(&mut self) {
        let mut first = HashMap::<Id, usize>::new();
        let mut last = HashMap::<Id, usize>::new();
        for s in self.spans.clone() {
            for (i, it) in self.timeline.iter().enumerate() {
                let inside = if let Some(e) = it.edge {
                    self.is_descendant(self.edges[e].src, s)
                        || self.edges[e]
                            .dst
                            .is_some_and(|dst| self.is_descendant(dst, s))
                } else {
                    it.object.is_some_and(|o| self.is_descendant(o, s))
                };
                if inside {
                    first.entry(s).or_insert(i);
                    last.insert(s, i);
                }
            }
        }
        let n = self.timeline.len();
        let mut above = vec![0.0; n];
        let mut below = vec![0.0; n];
        for s in self.spans.clone() {
            let Some(start) = first.get(&s).copied() else {
                continue;
            };
            let end = last[&s];
            let mut top = 0.0;
            let mut bottom = 0.0;
            let mut p = Some(s);
            let owner = self.owner[&s];
            while let Some(id) = p {
                if id == owner {
                    break;
                }
                if self.depth.contains_key(&id) {
                    let mut t = SPAN_PADDING;
                    let mut b = SPAN_PADDING;
                    if self.has_label(id)
                        && let Some(pos) = self.objects[id].label_pos
                    {
                        match pos {
                            LabelPosition::InsideTopLeft
                            | LabelPosition::InsideTopCenter
                            | LabelPosition::InsideTopRight
                            | LabelPosition::OutsideTopLeft
                            | LabelPosition::OutsideTopCenter
                            | LabelPosition::OutsideTopRight => {
                                t += f64::from(self.objects[id].lh) + LABEL_PADDING * 2.0;
                            }
                            LabelPosition::InsideBottomLeft
                            | LabelPosition::InsideBottomCenter
                            | LabelPosition::InsideBottomRight
                            | LabelPosition::OutsideBottomLeft
                            | LabelPosition::OutsideBottomCenter
                            | LabelPosition::OutsideBottomRight => {
                                b += f64::from(self.objects[id].lh) + LABEL_PADDING * 2.0;
                            }
                            _ => {}
                        }
                    }
                    if first.get(&id) == Some(&start) {
                        top += t;
                    }
                    if last.get(&id) == Some(&end) {
                        bottom += b;
                    }
                }
                p = self.objects[id].parent;
            }
            if self.objects[s].h_attr.is_some() {
                let loop_height = self.timeline[start].loop_height;
                let height = gap(self.objects[s].h_attr, 0.0) + loop_height - SPAN_PADDING + bottom;
                self.timeline[end].span_minimums.push(SpanMinimum {
                    first: start,
                    height,
                });
            }
            above[start] = go_max(above[start], top);
            below[end] = go_max(below[end], bottom);
        }
        for i in 0..n {
            if self.timeline[i].edge.is_some() {
                self.timeline[i].above = go_max(self.timeline[i].above, above[i]);
                self.timeline[i].below = go_max(
                    self.timeline[i].below,
                    self.timeline[i].loop_height + below[i],
                );
            } else {
                self.timeline[i].above += above[i];
                self.timeline[i].below += below[i];
            }
        }
    }

    fn actor_group_depth(&self, actor: Id) -> f64 {
        let mut v = 0.0;
        let mut p = self.objects[actor].parent;
        while let Some(id) = p {
            if id == self.root {
                break;
            }
            if self.objects[id].shape == SHAPE_ACTOR_GROUP {
                v += FRAME_PADDING + f64::from(self.objects[id].lh) + LABEL_PADDING * 2.0;
            }
            p = self.objects[id].parent;
        }
        v
    }

    fn place_actors(&mut self, note_offsets: &HashMap<Id, f64>) {
        let n = self.lanes.len();
        if n == 0 {
            return;
        }
        let mut left = vec![0.0; n];
        let mut right = vec![0.0; n];
        let mut header_height = 0.0;
        for (i, a) in self.lanes.clone().into_iter().enumerate() {
            let (margin, _) = self.spacing(a);
            left[i] = self.objects[a].w / 2.0 + margin.left;
            right[i] = self.objects[a].w / 2.0 + margin.right;
            if let Some(pos) = self.objects[a].label_pos {
                if pos == LabelPosition::OutsideTopCenter
                    || pos == LabelPosition::OutsideBottomCenter
                {
                    left[i] = go_max(left[i], f64::from(self.objects[a].lw) / 2.0);
                    right[i] = go_max(right[i], f64::from(self.objects[a].lw) / 2.0);
                }
            }
            header_height = go_max(
                header_height,
                self.objects[a].h + margin.top + margin.bottom + self.actor_group_depth(a),
            );
        }
        for o in self.events.clone() {
            let i = self.rank[&self.owner[&o]];
            let (m, _) = self.spacing(o);
            left[i] = go_max(left[i], self.objects[o].w / 2.0 + m.left);
            right[i] = go_max(
                right[i],
                note_offsets.get(&o).copied().unwrap_or(0.0) + self.objects[o].w / 2.0 + m.right,
            );
        }
        for s in self.spans.clone() {
            let i = self.rank[&self.owner[&s]];
            let offset = f64::from(self.depth[&s]) * SPAN_WIDTH / 2.0;
            let half_width = self.activation_width(s) / 2.0;
            left[i] = go_max(left[i], half_width - offset);
            right[i] = go_max(right[i], half_width + offset);
            let w = SPAN_WIDTH + offset;
            left[i] = go_max(left[i], w);
            right[i] = go_max(right[i], w);
            if self.has_label(s) {
                let width = f64::from(self.objects[s].lw);
                let at = get_point_on_box(
                    self.objects[s].label_pos.unwrap_or(LabelPosition::Unset),
                    offset - half_width,
                    0.0,
                    2.0 * half_width,
                    0.0,
                    LABEL_PADDING,
                    width,
                    f64::from(self.objects[s].lh),
                );
                left[i] = go_max(left[i], -at.0);
                right[i] = go_max(right[i], at.0 + width);
            }
        }
        let timeline_len = self.timeline.len();
        for ti in 0..timeline_len {
            let Some(e) = self.timeline[ti].edge else {
                continue;
            };
            if !self.same_owner_edge(e) {
                continue;
            }
            let i = self.rank[&self.owner[&self.edges[e].src]];
            let mut offset = 0.0;
            for endpoint in [Some(self.edges[e].src), self.edges[e].dst]
                .into_iter()
                .flatten()
            {
                if let Some(depth) = self.depth.get(&endpoint).copied() {
                    offset = go_max(
                        offset,
                        f64::from(depth) * SPAN_WIDTH / 2.0 + self.activation_width(endpoint) / 2.0,
                    );
                }
            }
            right[i] = go_max(
                right[i],
                offset
                    + self_travel(&self.edges[e])
                    + f64::from(self.edges[e].lw) / 2.0
                    + SPAN_WIDTH,
            );
        }
        for (i, a) in self.lanes.clone().into_iter().enumerate() {
            let mut p = self.objects[a].parent;
            while let Some(id) = p {
                if id == self.root {
                    break;
                }
                if self.actor_groups.contains(&id) {
                    left[i] += FRAME_PADDING;
                    right[i] += FRAME_PADDING;
                    left[i] = go_max(
                        left[i],
                        f64::from(self.objects[id].lw) / 2.0 + FRAME_PADDING,
                    );
                    right[i] = go_max(
                        right[i],
                        f64::from(self.objects[id].lw) / 2.0 + FRAME_PADDING,
                    );
                }
                p = self.objects[id].parent;
            }
        }
        let mut steps = vec![0.0; n.saturating_sub(1)];
        let root_h = self.objects[self.root].hgap;
        let root_g = self.objects[self.root].ggap;
        for i in 0..steps.len() {
            steps[i] = right[i] + left[i + 1] + self.hgap;
            if root_h.is_none() && root_g.is_none() {
                steps[i] = go_max(steps[i], DEFAULT_LANE_STEP);
            }
        }
        for ti in 0..timeline_len {
            let Some(e) = self.timeline[ti].edge else {
                continue;
            };
            let src_owner = self.owner[&self.edges[e].src];
            let dst_owner = self.owner[&self.edges[e].dst.expect("message dst")];
            let mut lo = self.rank[&src_owner];
            let mut hi = self.rank[&dst_owner];
            if lo > hi {
                std::mem::swap(&mut lo, &mut hi);
            }
            if lo == hi {
                continue;
            }
            let mut want = message_label_run(&self.edges[e], self.rank[&src_owner] == hi);
            for endpoint in [self.edges[e].src, self.edges[e].dst.expect("dst")] {
                if let Some(depth) = self.depth.get(&endpoint).copied() {
                    let mut offset = f64::from(depth) * SPAN_WIDTH / 2.0;
                    if self.rank[&self.owner[&endpoint]] == hi {
                        offset = -offset;
                    }
                    want += self.activation_width(endpoint) / 2.0 + offset;
                }
            }
            let mut have = 0.0;
            for step in steps.iter().take(hi).skip(lo) {
                have += step;
            }
            if want > have {
                let extra = (want - have) / (hi - lo) as f64;
                for step in steps.iter_mut().take(hi).skip(lo) {
                    *step += extra;
                }
            }
        }
        let mut x = left[0];
        let title_height = if self.has_label(self.root) {
            f64::from(self.objects[self.root].lh) + PADDING
        } else {
            0.0
        };
        for (i, a) in self.lanes.clone().into_iter().enumerate() {
            let (margin, _) = self.spacing(a);
            self.objects[a].x = x - self.objects[a].w / 2.0;
            self.objects[a].y = title_height + header_height - self.objects[a].h - margin.bottom;
            self.objects[a].z = 3;
            if i < steps.len() {
                x += steps[i];
            }
        }
    }

    fn place_timeline(&mut self) {
        let groups = self.groups.clone();
        let mut first = HashMap::<Id, i32>::new();
        let mut last = HashMap::<Id, usize>::new();
        for g in &groups {
            first.insert(*g, -1);
            for (i, it) in self.timeline.iter().enumerate() {
                if self.in_group(it, *g) {
                    if first[g] < 0 {
                        first.insert(*g, i as i32);
                    }
                    last.insert(*g, i);
                }
            }
        }
        let n = self.timeline.len();
        let mut boundary = vec![false; n + 1];
        let mut opening = vec![Vec::<Id>::new(); n];
        let mut closing = vec![Vec::<Id>::new(); n];
        for g in &groups {
            if first[g] >= 0 {
                let start = first[g] as usize;
                let end = last[g];
                boundary[start] = true;
                boundary[end + 1] = true;
                opening[start].push(*g);
                closing[end].push(*g);
            }
        }
        for i in 0..n {
            if let Some(o) = self.timeline[i].object {
                if self.groups.contains(&o) {
                    boundary[i] = true;
                    boundary[i + 1] = true;
                }
            }
        }
        for i in (0..n.saturating_sub(1)).rev() {
            if !boundary[i + 1]
                && self.timeline[i].after_gap.is_some()
                && gap(self.timeline[i].after_gap, -1.0) == 0.0
            {
                let next_above = self.timeline[i + 1].above;
                let loop_height = self.timeline[i].loop_height;
                self.timeline[i].above = go_max(self.timeline[i].above, next_above - loop_height);
            }
        }
        let mut header_bottom = 0.0;
        for a in self.lanes.clone() {
            header_bottom = go_max(header_bottom, self.object_bounds(a).max_y);
        }
        let mut end = header_bottom;
        let mut bottom = header_bottom;
        let mut next_gap = self.vgap;
        let mut explicit = false;
        let mut frame_gap: Option<f64> = None;
        let root_v = self.objects[self.root].vgap;
        let root_g = self.objects[self.root].ggap;
        for i in 0..n {
            let mut y = end + next_gap;
            if let Some(gap_value) = frame_gap {
                y = bottom + gap(Some(gap_value), self.vgap) + self.timeline[i].above;
            } else if !explicit {
                y = go_max(y, bottom + self.vgap + self.timeline[i].above);
                if i > 0 && root_v.is_none() && root_g.is_none() {
                    y = go_max(y, end + DEFAULT_ROW_STEP);
                }
            } else if boundary[i] {
                y = go_max(y, bottom + self.timeline[i].above + FRAME_PADDING);
            }
            for g in opening[i].clone() {
                let top = y - self.timeline[i].above;
                self.frame_top.insert(g, top);
                if self.is_branch(g)
                    && first[&self.objects[g].parent.expect("branch parent")] == i as i32
                    && self.inline_guard(self.objects[g].parent.expect("parent"), g)
                {
                    y += go_max(
                        0.0,
                        f64::from(
                            self.objects[g].lh
                                - self.objects[self.objects[g].parent.expect("parent")].lh,
                        ),
                    );
                    continue;
                }
                y += FRAME_PADDING + f64::from(self.objects[g].lh) + LABEL_PADDING * 2.0;
            }
            self.timeline[i].y = y;
            if let Some(e) = self.timeline[i].edge {
                let sx = self.center_x(self.owner[&self.edges[e].src]);
                let dx = self.center_x(self.owner[&self.edges[e].dst.expect("dst")]);
                if self.same_owner_edge(e) {
                    let by = y + self.timeline[i].loop_height;
                    let travel = self_travel(&self.edges[e]);
                    self.edges[e].route =
                        vec![(sx, y), (sx + travel, y), (sx + travel, by), (dx, by)];
                    end = by;
                } else {
                    self.edges[e].route = vec![(sx, y), (dx, y)];
                    end = y;
                }
                self.edges[e].z = 5;
            } else {
                let o = self.timeline[i].object.expect("object item");
                if self.groups.contains(&o) {
                    self.frame_top.insert(o, y);
                    self.frame_bottom.insert(o, y + self.timeline[i].below);
                } else if self.depth.contains_key(&o) {
                    self.empty_spans.insert(o, y);
                } else if self.objects[o].shape != SHAPE_CHECKPOINT {
                    let owner = self.owner[&o];
                    self.objects[o].x = self.center_x(owner) - self.objects[o].w / 2.0;
                    self.objects[o].y = y - self.objects[o].h / 2.0;
                    self.objects[o].z = 6;
                }
                end = y;
                if self.groups.contains(&o) {
                    end += self.timeline[i].below;
                }
            }
            bottom = go_max(bottom, y + self.timeline[i].below);
            for min in &self.timeline[i].span_minimums {
                bottom = go_max(bottom, self.timeline[min.first].y + min.height);
            }
            frame_gap = None;
            if let Some(o) = self.timeline[i].object {
                if self.is_group(o) {
                    frame_gap = self.objects[o].vgap;
                }
            }
            for g in closing[i].iter().rev() {
                bottom += FRAME_PADDING;
                self.frame_bottom.insert(*g, bottom);
                if self.objects[*g].vgap.is_some() {
                    frame_gap = self.objects[*g].vgap;
                }
            }
            explicit = self.timeline[i].after_gap.is_some();
            next_gap = gap(self.timeline[i].after_gap, self.vgap);
        }
        for g in groups {
            if self.frame_top.contains_key(&g) || first[&g] >= 0 {
                continue;
            }
            let mut y = header_bottom + self.vgap;
            let pos = self.objects[g].order.clone();
            for it in &self.timeline {
                if it.pos < pos {
                    y = go_max(y, it.y + it.below + FRAME_PADDING);
                }
            }
            self.frame_top.insert(g, y);
            self.frame_bottom.insert(
                g,
                y + go_max(40.0, f64::from(self.objects[g].lh) + FRAME_PADDING * 2.0),
            );
        }
    }

    fn place_spans(&mut self) {
        let mut spans = self.spans.clone();
        spans.sort_by(|a, b| self.level(*b).cmp(&self.level(*a)));
        for s in spans {
            let mut min_y = f64::INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for it in &self.timeline {
                let Some(e) = it.edge else {
                    continue;
                };
                if self.is_descendant(self.edges[e].src, s) {
                    min_y = go_min(min_y, self.edges[e].route[0].1);
                    max_y = go_max(max_y, self.edges[e].route[0].1);
                }
                if self.edges[e]
                    .dst
                    .is_some_and(|dst| self.is_descendant(dst, s))
                {
                    let y = self.edges[e].route.last().expect("route").1;
                    min_y = go_min(min_y, y);
                    max_y = go_max(max_y, y);
                }
            }
            for child in self.objects[s].children.clone() {
                if !self.groups.contains(&child) {
                    let b = self.object_bounds(child);
                    min_y = go_min(min_y, b.min_y);
                    max_y = go_max(max_y, b.max_y);
                }
            }
            if let Some(y) = self.empty_spans.get(&s).copied() {
                min_y = go_min(min_y, y);
                max_y = go_max(max_y, y);
            }
            if min_y.is_infinite() && min_y.is_sign_positive() {
                let owner = self.owner[&s];
                min_y = self.objects[owner].y + self.objects[owner].h + self.vgap;
                max_y = min_y;
            }
            min_y -= SPAN_PADDING;
            max_y += SPAN_PADDING;
            if self.has_label(s)
                && let Some(p) = self.objects[s].label_pos
            {
                match p {
                    LabelPosition::InsideTopLeft
                    | LabelPosition::InsideTopCenter
                    | LabelPosition::InsideTopRight => {
                        min_y -= f64::from(self.objects[s].lh) + LABEL_PADDING * 2.0;
                    }
                    LabelPosition::InsideBottomLeft
                    | LabelPosition::InsideBottomCenter
                    | LabelPosition::InsideBottomRight => {
                        max_y += f64::from(self.objects[s].lh) + LABEL_PADDING * 2.0;
                    }
                    _ => {}
                }
            }
            let mut h = go_max(32.0, max_y - min_y);
            let w = self.activation_width(s);
            if self.objects[s].h_attr.is_some() {
                h = go_max(h, gap(self.objects[s].h_attr, h));
            }
            let owner = self.owner[&s];
            self.objects[s].x =
                self.center_x(owner) + f64::from(self.depth[&s]) * SPAN_WIDTH / 2.0 - w / 2.0;
            self.objects[s].y = min_y;
            self.objects[s].w = w;
            self.objects[s].h = h;
            self.objects[s].z = SEQUENCE_ACTIVATION_Z;
        }
    }

    fn place_notes(&mut self) {
        let mut offsets = HashMap::<Id, f64>::new();
        for note in self.events.clone() {
            if !self.is_note(note) {
                continue;
            }
            let body = self.object_bounds(note);
            let mut right = f64::NEG_INFINITY;
            for span in self.spans.clone() {
                if self.owner[&span] != self.owner[&note] {
                    continue;
                }
                let bar = self.object_bounds(span);
                if bar.min_y < body.max_y && body.min_y < bar.max_y && bar.max_x > body.min_x {
                    right = go_max(right, bar.max_x);
                }
            }
            if right.is_finite() {
                let offset = right + FRAME_PADDING - body.min_x;
                offsets.insert(note, offset);
                self.objects[note].x += offset;
            }
        }
        if offsets.is_empty() {
            return;
        }
        let mut delta = HashMap::<Id, f64>::new();
        for actor in &self.actors {
            delta.insert(*actor, self.objects[*actor].x);
        }
        self.place_actors(&offsets);
        for actor in self.actors.clone() {
            delta.insert(actor, self.objects[actor].x - delta[&actor]);
        }
        let owned: Vec<(Id, Id)> = self.owner.iter().map(|(o, a)| (*o, *a)).collect();
        for (obj, actor) in owned {
            if obj != actor {
                self.objects[obj].x += delta[&actor];
            }
        }
        for it in &self.timeline {
            if let Some(e) = it.edge {
                let src_delta = delta[&self.owner[&self.edges[e].src]];
                let dst_delta = delta[&self.owner[&self.edges[e].dst.expect("dst")]];
                let last = self.edges[e].route.len() - 1;
                self.edges[e].route[0].0 += src_delta;
                self.edges[e].route[last].0 += dst_delta;
            }
        }
    }

    fn activation_width(&self, s: Id) -> f64 {
        let mut w = SPAN_WIDTH;
        if self.has_label(s)
            && let Some(pos) = self.objects[s].label_pos
        {
            if !pos.is_outside() {
                w = go_max(w, f64::from(self.objects[s].lw) + LABEL_PADDING * 2.0);
            }
        }
        if self.objects[s].w_attr.is_some() {
            w = gap(self.objects[s].w_attr, w);
        }
        w
    }

    fn route_endpoints(&mut self) {
        let n = self.timeline.len();
        for i in 0..n {
            let Some(e) = self.timeline[i].edge else {
                continue;
            };
            for (end_i, o) in [self.edges[e].src, self.edges[e].dst.expect("dst")]
                .into_iter()
                .enumerate()
            {
                if !self.depth.contains_key(&o) {
                    continue;
                }
                let other = if end_i == 0 {
                    self.edges[e].dst.expect("dst")
                } else {
                    self.edges[e].src
                };
                let right = self.rank[&self.owner[&other]] >= self.rank[&self.owner[&o]];
                let point = if end_i == 0 {
                    0
                } else {
                    self.edges[e].route.len() - 1
                };
                self.edges[e].route[point].0 = self.objects[o].x;
                if right {
                    self.edges[e].route[point].0 += self.objects[o].w;
                }
            }
            if self.same_owner_edge(e) {
                let last = self.edges[e].route.len() - 1;
                let x = go_max(self.edges[e].route[0].0, self.edges[e].route[last].0)
                    + self_travel(&self.edges[e]);
                self.edges[e].route[1].0 = x;
                self.edges[e].route[2].0 = x;
            }
            position_message_label(&mut self.edges[e]);
        }
    }

    fn place_message_groups(&mut self) {
        let mut groups = self.groups.clone();
        groups.sort_by(|a, b| self.level(*b).cmp(&self.level(*a)));
        for g in groups {
            if self.is_branch(g) {
                continue;
            }
            let mut b = Bounds::empty();
            let mut first = self.lanes.len();
            let mut last = -1isize;
            let touch = |this: &Self, o: Id, first: &mut usize, last: &mut isize| {
                if let Some(actor) = this.owner.get(&o).copied() {
                    let lane = this.rank[&actor];
                    *first = (*first).min(lane);
                    *last = (*last).max(lane as isize);
                }
            };
            for it in &self.timeline {
                if !self.in_group(it, g) {
                    continue;
                }
                if let Some(e) = it.edge {
                    touch(self, self.edges[e].src, &mut first, &mut last);
                    touch(self, self.edges[e].dst.expect("dst"), &mut first, &mut last);
                    b.include(edge_bounds(&self.edges[e]));
                } else if let Some(o) = it.object {
                    if !self.is_branch(o) {
                        touch(self, o, &mut first, &mut last);
                        b.include(self.object_bounds(o));
                    }
                }
            }
            for child in self.objects[g].children.clone() {
                if self.is_group(child) {
                    b.include(self.object_bounds(child));
                } else if self.is_branch(child) {
                    for nested in self.objects[child].children.clone() {
                        if self.is_group(nested) {
                            b.include(self.object_bounds(nested));
                        }
                    }
                }
            }
            if last < 0 && b.min_x.is_infinite() && b.min_x.is_sign_positive() {
                first = 0;
                last = self.lanes.len() as isize - 1;
            }
            if last >= 0 {
                for i in first..=(last as usize) {
                    let actor = self.lanes[i];
                    b.min_x = go_min(b.min_x, self.objects[actor].x);
                    b.max_x = go_max(b.max_x, self.objects[actor].x + self.objects[actor].w);
                }
            }
            if b.min_x.is_infinite() && b.min_x.is_sign_positive() {
                b.min_x = 0.0;
                b.max_x = 0.0;
            }
            b.min_y = self.frame_top[&g];
            b.max_y = go_max(b.max_y + FRAME_PADDING, self.frame_bottom[&g]);
            for span in self.spans.clone() {
                let rank = self.rank[&self.owner[&span]] as isize;
                let bar = self.object_bounds(span);
                if (first as isize) <= rank
                    && rank <= last
                    && b.min_y < bar.max_y
                    && bar.min_y < b.max_y
                {
                    b.min_x = go_min(b.min_x, bar.min_x);
                    b.max_x = go_max(b.max_x, bar.max_x);
                }
            }
            b.min_x -= FRAME_PADDING;
            b.max_x += FRAME_PADDING;
            b.max_x = go_max(
                b.max_x,
                b.min_x + f64::from(self.objects[g].lw) + FRAME_PADDING * 2.0,
            );
            self.objects[g].x = b.min_x;
            self.objects[g].y = b.min_y;
            self.objects[g].w = b.max_x - b.min_x;
            self.objects[g].h = b.max_y - b.min_y;
            self.objects[g].z = 2;
            if self.objects[g].branched {
                self.place_branches(g);
            }
        }
    }

    fn inline_guard(&self, frame: Id, branch: Id) -> bool {
        self.has_label(frame)
            && self.objects[frame].label_pos == Some(LabelPosition::InsideTopLeft)
            && self.objects[branch].label_pos == Some(LabelPosition::InsideTopLeft)
    }

    fn place_branches(&mut self, frame: Id) {
        let mut branches = self.objects[frame].children.clone();
        branches.sort_by(|a, b| {
            self.frame_top[a]
                .partial_cmp(&self.frame_top[b])
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        if branches.is_empty() {
            return;
        }
        let inline = self.inline_guard(frame, branches[0]);
        for (i, branch) in branches.iter().copied().enumerate() {
            let mut width = f64::from(self.objects[branch].lw);
            if i == 0 && inline {
                width += f64::from(self.objects[frame].lw) + FRAME_PADDING;
            }
            self.objects[frame].w = go_max(self.objects[frame].w, width + 2.0 * FRAME_PADDING);
        }
        let mut dividers = Vec::new();
        for (i, branch) in branches.iter().copied().enumerate() {
            let mut x = self.objects[frame].x;
            let mut y = self.frame_top[&branch];
            if i == 0 && inline {
                x += f64::from(self.objects[frame].lw) + FRAME_PADDING;
                y = self.objects[frame].y;
            } else if i > 0 {
                dividers.push(Edg {
                    src: frame,
                    dst: Some(branch),
                    lifeline: false,
                    lifeline_id: String::new(),
                    order: Vec::new(),
                    decl: 0,
                    number: 0,
                    vgap: None,
                    label: String::new(),
                    lw: 0,
                    lh: 0,
                    near_keyword: None,
                    label_pos: None,
                    label_pct: None,
                    src_arrow: false,
                    dst_arrow: false,
                    src_arrow_shape: String::new(),
                    dst_arrow_shape: String::new(),
                    src_filled: None,
                    dst_filled: None,
                    src_label: String::new(),
                    dst_label: String::new(),
                    src_lw: 0,
                    src_lh: 0,
                    dst_lw: 0,
                    dst_lh: 0,
                    ref_scopes: Vec::new(),
                    route: vec![(x, y), (x + self.objects[frame].w, y)],
                    z: 3,
                    stroke_width: Some(1),
                    stroke_width_offset: 0.0,
                    stroke: self.objects[frame].stroke.clone(),
                    stroke_dash: Some("5".to_owned()),
                });
            }
            self.objects[branch].x = x;
            self.objects[branch].y = y;
            self.objects[branch].w = f64::from(self.objects[branch].lw) + 2.0 * LABEL_PADDING;
            self.objects[branch].h = f64::from(self.objects[branch].lh) + 2.0 * LABEL_PADDING;
            self.objects[branch].z = 3;
        }
        self.edges.extend(dividers);
    }

    fn place_checkpoints(&mut self) {
        let checkpoints: Vec<(usize, Id)> = self
            .timeline
            .iter()
            .enumerate()
            .filter_map(|(i, it)| {
                it.object
                    .filter(|o| self.objects[*o].shape == SHAPE_CHECKPOINT)
                    .map(|o| (i, o))
            })
            .collect();
        for (ti, checkpoint) in checkpoints {
            let mut b = Bounds::empty();
            let y = self.timeline[ti].y;
            let name = self.objects[checkpoint].id_val.clone();
            for actor in self.actors.clone() {
                let header = self.repeat_actor(actor, &name);
                self.objects[header].y = y - self.objects[header].h / 2.0;
                self.objects[header].z = 6;
                self.events.push(header);
                self.owner.insert(header, actor);
                b.include(self.object_bounds(header));
            }
            if self.actors.is_empty() {
                b.point(0.0, y);
            }
            self.objects[checkpoint].x = b.min_x;
            self.objects[checkpoint].y = b.min_y;
            self.objects[checkpoint].w = b.max_x - b.min_x;
            self.objects[checkpoint].h = b.max_y - b.min_y;
        }
    }

    fn repeat_actor(&mut self, actor: Id, name: &str) -> Id {
        let mut n = 0i32;
        let (id_val, id) = loop {
            let id_val = if n == 0 {
                name.to_owned()
            } else {
                format!("{name}{n}")
            };
            let id = format_key(&id_val);
            if !self.objects[actor]
                .child_keys
                .iter()
                .any(|k| k == &id.to_lowercase())
            {
                break (id_val, id);
            }
            n += 1;
        };
        let parent_abs = self.objects[actor].abs.clone();
        let abs = if self.objects[actor].id.is_empty() {
            id.clone()
        } else if parent_abs.is_empty() {
            id.clone()
        } else {
            format!("{parent_abs}.{id}")
        };
        let clone = Obj {
            id: id.clone(),
            id_val,
            abs,
            parent: Some(actor),
            shape: SHAPE_ACTOR.to_owned(),
            children: Vec::new(),
            child_keys: Vec::new(),
            order: self.objects[actor].order.clone(),
            decl: self.objects[actor].decl,
            ref_scopes: Vec::new(),
            vgap: self.objects[actor].vgap,
            hgap: self.objects[actor].hgap,
            ggap: self.objects[actor].ggap,
            w_attr: self.objects[actor].w_attr,
            h_attr: self.objects[actor].h_attr,
            label: self.objects[actor].label.clone(),
            lw: self.objects[actor].lw,
            lh: self.objects[actor].lh,
            label_pos: self.objects[actor].label_pos,
            icon: self.objects[actor].icon,
            icon_pos: self.objects[actor].icon_pos,
            branched: false,
            is_3d: self.objects[actor].is_3d,
            multiple: self.objects[actor].multiple,
            x: self.objects[actor].x,
            y: 0.0,
            w: self.objects[actor].w,
            h: self.objects[actor].h,
            z: self.objects[actor].z,
            stroke: self.objects[actor].stroke.clone(),
            stroke_dash: self.objects[actor].stroke_dash.clone(),
        };
        let id_index = self.objects.len();
        self.objects.push(clone);
        self.objects[actor].child_keys.push(id.to_lowercase());
        self.objects[actor].children.push(id_index);
        id_index
    }

    fn finish_actors(&mut self) {
        let mut end = 0.0;
        let n = self.objects.len();
        for o in 0..n {
            if o == self.root || self.actor_groups.contains(&o) {
                continue;
            }
            end = go_max(end, self.object_bounds(o).max_y);
        }
        for it in &self.timeline {
            if let Some(e) = it.edge {
                end = go_max(end, edge_bounds(&self.edges[e]).max_y);
            }
        }
        end += go_max(self.vgap, SPAN_PADDING);
        let actors = self.actors.clone();
        for a in actors {
            let b = self.object_bounds(a);
            let x = self.center_x(a);
            let line_end = end;
            if self.mirrored {
                let clone = self.repeat_actor(a, "mirror");
                let (margin, _) = self.spacing(clone);
                self.objects[clone].y = end + margin.top;
            }
            let mut interruptions = Vec::new();
            for o in self.events.clone() {
                if self.owner.get(&o) == Some(&a) {
                    let body = self.object_bounds(o);
                    if body.min_x <= x && x <= body.max_x {
                        interruptions.push(body);
                    }
                }
            }
            interruptions.sort_by(|p, q| {
                p.min_y
                    .partial_cmp(&q.min_y)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let mut start = b.max_y;
            let mut index = 0i32;
            let stroke = self.objects[a]
                .stroke
                .clone()
                .unwrap_or_else(|| N3.to_owned());
            let dash = self.objects[a]
                .stroke_dash
                .clone()
                .unwrap_or_else(|| "5".to_owned());
            let lifeline_id = lifeline_end_id(&self.objects[a].id);
            let mut segments = Vec::new();
            for gap in &interruptions {
                let stop = go_min(line_end, gap.min_y - LABEL_PADDING);
                if stop > start {
                    segments.push((start, stop, index));
                    index += 1;
                }
                start = go_max(start, gap.max_y + LABEL_PADDING);
            }
            if line_end > start {
                segments.push((start, line_end, index));
            }
            for (start, stop, index) in segments {
                let _ = index;
                self.edges.push(Edg {
                    src: a,
                    dst: None,
                    lifeline: true,
                    lifeline_id: lifeline_id.clone(),
                    order: Vec::new(),
                    decl: 0,
                    number: 0,
                    vgap: None,
                    label: String::new(),
                    lw: 0,
                    lh: 0,
                    near_keyword: None,
                    label_pos: None,
                    label_pct: None,
                    src_arrow: false,
                    dst_arrow: false,
                    src_arrow_shape: String::new(),
                    dst_arrow_shape: String::new(),
                    src_filled: None,
                    dst_filled: None,
                    src_label: String::new(),
                    dst_label: String::new(),
                    src_lw: 0,
                    src_lh: 0,
                    dst_lw: 0,
                    dst_lh: 0,
                    ref_scopes: Vec::new(),
                    route: vec![(x, start), (x, stop)],
                    z: 2,
                    stroke_width: Some(1),
                    stroke_width_offset: 0.0,
                    stroke: Some(stroke.clone()),
                    stroke_dash: Some(dash.clone()),
                });
            }
        }
    }

    fn place_actor_groups(&mut self) {
        let mut groups = self.actor_groups.clone();
        groups.sort_by(|a, b| self.level(*b).cmp(&self.level(*a)));
        let object_count = self.objects.len();
        let edge_count = self.edges.len();
        for g in groups {
            if self.objects[g].children.is_empty() {
                self.objects[g].z = 0;
                continue;
            }
            let mut b = Bounds::empty();
            for o in 0..object_count {
                if o != g && self.is_descendant(o, g) {
                    b.include(self.object_bounds(o));
                }
            }
            for e in 0..edge_count {
                if self.edges[e].lifeline && self.is_descendant(self.edges[e].src, g) {
                    b.include(edge_bounds(&self.edges[e]));
                }
            }
            if b.min_x.is_infinite() && b.min_x.is_sign_positive() {
                b = Bounds {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: 100.0,
                    max_y: 60.0,
                };
            }
            b.min_x -= FRAME_PADDING;
            b.max_x += FRAME_PADDING;
            b.min_y -= FRAME_PADDING + f64::from(self.objects[g].lh) + LABEL_PADDING * 2.0;
            b.max_y += FRAME_PADDING;
            if b.max_x - b.min_x < f64::from(self.objects[g].lw) + FRAME_PADDING * 2.0 {
                let extra =
                    (f64::from(self.objects[g].lw) + FRAME_PADDING * 2.0 - b.max_x + b.min_x) / 2.0;
                b.min_x -= extra;
                b.max_x += extra;
            }
            self.objects[g].x = b.min_x;
            self.objects[g].y = b.min_y;
            self.objects[g].w = b.max_x - b.min_x;
            self.objects[g].h = b.max_y - b.min_y;
            self.objects[g].z = 0;
        }
    }

    fn fit_root(&mut self) {
        let mut b = Bounds::empty();
        for o in 0..self.objects.len() {
            if o != self.root {
                b.include(self.object_bounds(o));
            }
        }
        for e in &self.edges {
            b.include(edge_bounds(e));
        }
        if b.min_x.is_infinite() && b.min_x.is_sign_positive() {
            b = Bounds {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
            };
        }
        let title = if self.has_label(self.root) {
            f64::from(self.objects[self.root].lh) + PADDING
        } else {
            0.0
        };
        let dx = PADDING - b.min_x;
        let dy = PADDING + title - b.min_y;
        for o in 0..self.objects.len() {
            if o != self.root {
                self.objects[o].x += dx;
                self.objects[o].y += dy;
            }
        }
        for e in &mut self.edges {
            for p in &mut e.route {
                p.0 += dx;
                p.1 += dy;
            }
        }
        let w = go_max(
            b.max_x - b.min_x + PADDING * 2.0,
            f64::from(self.objects[self.root].lw) + PADDING * 2.0,
        );
        let h = b.max_y - b.min_y + PADDING * 2.0 + title;
        self.objects[self.root].x = 0.0;
        self.objects[self.root].y = 0.0;
        self.objects[self.root].w = w;
        self.objects[self.root].h = h;
        set_position(
            &mut self.objects[self.root].label_pos,
            LabelPosition::InsideTopCenter,
        );
    }

    fn sequence_children(&self, parent: Id) -> Vec<Id> {
        let mut children = self.objects[parent].children.clone();
        children.sort_by(|a, b| self.objects[*a].order.cmp(&self.objects[*b].order));
        children
    }

    fn declaration_scope_obj(&self, o: Id) -> Option<Option<Id>> {
        let i = self.objects[o].decl;
        if i >= 0 && (i as usize) < self.objects[o].ref_scopes.len() {
            Some(self.objects[o].ref_scopes[i as usize])
        } else {
            None
        }
    }

    fn declaration_frame_edge(&self, e: usize) -> Option<Id> {
        let i = self.edges[e].decl;
        if i >= 0 && (i as usize) < self.edges[e].ref_scopes.len() {
            containing_frame(&self.objects, self.edges[e].ref_scopes[i as usize])
        } else {
            None
        }
    }

    fn same_owner_edge(&self, e: usize) -> bool {
        let src = self.owner.get(&self.edges[e].src);
        let dst = self.edges[e].dst.and_then(|d| self.owner.get(&d));
        src.is_some() && src == dst
    }

    fn in_group(&self, it: &Item, g: Id) -> bool {
        it.frame.is_some_and(|f| self.is_descendant(f, g))
    }

    fn is_sequence_diagram(&self, o: Id) -> bool {
        let shape = self.objects[o].shape.as_str();
        shape == SHAPE_SEQUENCE_V2 || shape == SHAPE_SEQUENCE_V1
    }

    fn is_branch(&self, o: Id) -> bool {
        self.objects[o]
            .parent
            .is_some_and(|p| self.objects[p].shape == SHAPE_EDGE_GROUP && self.objects[p].branched)
    }

    fn is_group(&self, o: Id) -> bool {
        self.objects[o].shape == SHAPE_EDGE_GROUP
    }

    fn is_note(&self, o: Id) -> bool {
        !self.is_actor(o) && self.sequence_actor(o).is_some() && self.objects[o].shape == SHAPE_PAGE
    }

    fn is_actor(&self, o: Id) -> bool {
        let Some(parent) = self.objects[o].parent else {
            return false;
        };
        let parent_ok = self.objects[parent].shape == SHAPE_SEQUENCE_V2
            || self.objects[parent].shape == SHAPE_ACTOR_GROUP;
        parent_ok
            && self.objects[o].shape != SHAPE_EDGE_GROUP
            && self.objects[o].shape != SHAPE_ACTOR_GROUP
            && self.objects[o].shape != SHAPE_CHECKPOINT
    }

    fn sequence_actor(&self, o: Id) -> Option<Id> {
        let mut cur = Some(o);
        while let Some(id) = cur {
            if self.is_sequence_diagram(id) {
                return None;
            }
            if self.is_actor(id) {
                return Some(id);
            }
            cur = self.objects[id].parent;
        }
        None
    }

    fn is_descendant(&self, mut obj: Id, ancestor: Id) -> bool {
        loop {
            if obj == ancestor {
                return true;
            }
            match self.objects[obj].parent {
                Some(parent) => obj = parent,
                None => return false,
            }
        }
    }

    fn level(&self, o: Id) -> i32 {
        match self.objects[o].parent {
            None => 0,
            Some(parent) => 1 + self.level(parent),
        }
    }
    fn has_label(&self, o: Id) -> bool {
        !matches!(
            self.objects[o].shape.as_str(),
            "text" | "class" | "sql_table" | "sql-table" | "code"
        ) && !self.objects[o].label.is_empty()
    }

    fn has_outside_bottom_label(&self, o: Id) -> bool {
        matches!(self.objects[o].shape.as_str(), "image" | "person")
    }

    fn center_x(&self, o: Id) -> f64 {
        self.objects[o].x + self.objects[o].w / 2.0
    }

    fn spacing(&self, o: Id) -> (Spacing, Spacing) {
        let mut margin = Spacing::default();
        let mut padding = Spacing::default();
        if self.has_label(o) {
            let position = self.objects[o].label_pos.unwrap_or(LabelPosition::Unset);
            let label_width = if self.objects[o].lw > 0 {
                f64::from(self.objects[o].lw) + 2.0 * LABEL_PADDING
            } else {
                0.0
            };
            let label_height = if self.objects[o].lh > 0 {
                f64::from(self.objects[o].lh) + 2.0 * LABEL_PADDING
            } else {
                0.0
            };
            match position {
                LabelPosition::OutsideTopLeft
                | LabelPosition::OutsideTopCenter
                | LabelPosition::OutsideTopRight => margin.top = label_height,
                LabelPosition::OutsideBottomLeft
                | LabelPosition::OutsideBottomCenter
                | LabelPosition::OutsideBottomRight => margin.bottom = label_height,
                LabelPosition::OutsideLeftTop
                | LabelPosition::OutsideLeftMiddle
                | LabelPosition::OutsideLeftBottom => margin.left = label_width,
                LabelPosition::OutsideRightTop
                | LabelPosition::OutsideRightMiddle
                | LabelPosition::OutsideRightBottom => margin.right = label_width,
                LabelPosition::InsideTopLeft
                | LabelPosition::InsideTopCenter
                | LabelPosition::InsideTopRight => padding.top = label_height,
                LabelPosition::InsideBottomLeft
                | LabelPosition::InsideBottomCenter
                | LabelPosition::InsideBottomRight => padding.bottom = label_height,
                LabelPosition::InsideMiddleLeft => padding.left = label_width,
                LabelPosition::InsideMiddleRight => padding.right = label_width,
                _ => {}
            }
        }
        if self.objects[o].icon && self.objects[o].shape != "image" {
            let icon_size = MAX_ICON_SIZE + 2.0 * LABEL_PADDING;
            match self.objects[o].icon_pos.unwrap_or(LabelPosition::Unset) {
                LabelPosition::OutsideTopLeft
                | LabelPosition::OutsideTopCenter
                | LabelPosition::OutsideTopRight => margin.top = go_max(margin.top, icon_size),
                LabelPosition::OutsideBottomLeft
                | LabelPosition::OutsideBottomCenter
                | LabelPosition::OutsideBottomRight => {
                    margin.bottom = go_max(margin.bottom, icon_size)
                }
                LabelPosition::OutsideLeftTop
                | LabelPosition::OutsideLeftMiddle
                | LabelPosition::OutsideLeftBottom => margin.left = go_max(margin.left, icon_size),
                LabelPosition::OutsideRightTop
                | LabelPosition::OutsideRightMiddle
                | LabelPosition::OutsideRightBottom => {
                    margin.right = go_max(margin.right, icon_size)
                }
                LabelPosition::InsideTopLeft
                | LabelPosition::InsideTopCenter
                | LabelPosition::InsideTopRight => padding.top = go_max(padding.top, icon_size),
                LabelPosition::InsideBottomLeft
                | LabelPosition::InsideBottomCenter
                | LabelPosition::InsideBottomRight => {
                    padding.bottom = go_max(padding.bottom, icon_size)
                }
                LabelPosition::InsideMiddleLeft => padding.left = go_max(padding.left, icon_size),
                LabelPosition::InsideMiddleRight => {
                    padding.right = go_max(padding.right, icon_size)
                }
                _ => {}
            }
        }
        let (dx, dy) = modifier_adjustments(&self.objects[o]);
        margin.right += dx;
        margin.top += dy;
        (margin, padding)
    }

    fn object_bounds(&self, o: Id) -> Bounds {
        let obj = &self.objects[o];
        let mut b = Bounds {
            min_x: obj.x,
            min_y: obj.y,
            max_x: obj.x + obj.w,
            max_y: obj.y + obj.h,
        };
        if obj.shape == SHAPE_CHECKPOINT {
            return b;
        }
        let (margin, _) = self.spacing(o);
        b.min_x -= margin.left;
        b.min_y -= margin.top;
        b.max_x += margin.right;
        b.max_y += margin.bottom;
        if self.has_label(o)
            && let Some(pos) = obj.label_pos
        {
            let p = get_point_on_box(
                pos,
                obj.x,
                obj.y,
                obj.w,
                obj.h,
                LABEL_PADDING,
                f64::from(obj.lw),
                f64::from(obj.lh),
            );
            b.point(p.0, p.1);
            b.point(p.0 + f64::from(obj.lw), p.1 + f64::from(obj.lh));
        }
        b
    }
}

impl Obj {
    pub(crate) fn blank(abs: impl Into<String>) -> Self {
        let abs = abs.into();
        Self {
            id: abs.clone(),
            id_val: abs.clone(),
            abs,
            parent: None,
            shape: String::new(),
            children: Vec::new(),
            child_keys: Vec::new(),
            order: Vec::new(),
            decl: 0,
            ref_scopes: Vec::new(),
            vgap: None,
            hgap: None,
            ggap: None,
            w_attr: None,
            h_attr: None,
            label: String::new(),
            lw: 0,
            lh: 0,
            label_pos: None,
            icon: false,
            icon_pos: None,
            branched: false,
            is_3d: false,
            multiple: false,
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            z: 0,
            stroke: None,
            stroke_dash: None,
        }
    }
}

impl Edg {
    pub(crate) fn blank(src: Id, dst: Option<Id>) -> Self {
        Self {
            src,
            dst,
            lifeline: false,
            lifeline_id: String::new(),
            order: Vec::new(),
            decl: 0,
            number: 0,
            vgap: None,
            label: String::new(),
            lw: 0,
            lh: 0,
            near_keyword: None,
            label_pos: None,
            label_pct: None,
            src_arrow: false,
            dst_arrow: true,
            src_arrow_shape: String::new(),
            dst_arrow_shape: String::new(),
            src_filled: None,
            dst_filled: None,
            src_label: String::new(),
            dst_label: String::new(),
            src_lw: 0,
            src_lh: 0,
            dst_lw: 0,
            dst_lh: 0,
            ref_scopes: Vec::new(),
            route: Vec::new(),
            z: 0,
            stroke_width: None,
            stroke_width_offset: 0.0,
            stroke: None,
            stroke_dash: None,
        }
    }
}

impl Diagram {
    pub(crate) fn new(
        root_label: &str,
        root_lw: i32,
        root_lh: i32,
        mirrored: bool,
        hgap: Option<f64>,
        vgap: Option<f64>,
        ggap: Option<f64>,
    ) -> Self {
        let mut root = Obj::blank("");
        root.id.clear();
        root.id_val.clear();
        root.shape = SHAPE_SEQUENCE_V2.to_owned();
        root.label = root_label.to_owned();
        root.lw = root_lw;
        root.lh = root_lh;
        root.hgap = hgap;
        root.vgap = vgap;
        root.ggap = ggap;
        Self {
            objects: vec![root],
            edges: Vec::new(),
            root: 0,
            mirrored,
            actors: Vec::new(),
            lanes: Vec::new(),
            spans: Vec::new(),
            events: Vec::new(),
            groups: Vec::new(),
            actor_groups: Vec::new(),
            checkpoints: Vec::new(),
            owner: HashMap::new(),
            rank: HashMap::new(),
            depth: HashMap::new(),
            timeline: Vec::new(),
            empty_spans: HashMap::new(),
            frame_top: HashMap::new(),
            frame_bottom: HashMap::new(),
            hgap: 0.0,
            vgap: 0.0,
        }
    }
}

fn containing_frame(objects: &[Obj], mut o: Option<Id>) -> Option<Id> {
    while let Some(id) = o {
        if objects[id].shape == SHAPE_SEQUENCE_V2 || objects[id].shape == SHAPE_SEQUENCE_V1 {
            return None;
        }
        if objects[id].shape == SHAPE_EDGE_GROUP
            || objects[id]
                .parent
                .is_some_and(|p| objects[p].shape == SHAPE_EDGE_GROUP && objects[p].branched)
        {
            return Some(id);
        }
        o = objects[id].parent;
    }
    None
}

fn set_position(slot: &mut Option<LabelPosition>, v: LabelPosition) {
    if slot.is_none() {
        *slot = Some(v);
    }
}

fn gap(s: Option<f64>, fallback: f64) -> f64 {
    match s {
        Some(n) if n >= 0.0 && n.is_finite() => n,
        _ => fallback,
    }
}

fn message_label_position(e: &Edg) -> LabelPosition {
    match e.near_keyword.as_deref() {
        Some(value) => LabelPosition::from_d2_name(value),
        None => LabelPosition::OutsideTopCenter,
    }
}

fn bottom_message_label(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::OutsideBottomLeft
            | LabelPosition::OutsideBottomCenter
            | LabelPosition::OutsideBottomRight
    )
}

fn message_stroke_width(e: &Edg) -> f64 {
    match e.stroke_width {
        Some(width) => f64::from(width) + e.stroke_width_offset,
        None => 2.0,
    }
}

fn message_label_run(e: &Edg, reversed: bool) -> f64 {
    let main_width = f64::from(e.lw);
    let mut fraction = CENTER_LABEL_POSITION;
    if let Some(near) = e.near_keyword.as_deref() {
        match LabelPosition::from_d2_name(near) {
            LabelPosition::InsideMiddleLeft
            | LabelPosition::OutsideTopLeft
            | LabelPosition::OutsideBottomLeft => {
                fraction = LEFT_LABEL_POSITION;
            }
            LabelPosition::InsideMiddleRight
            | LabelPosition::OutsideTopRight
            | LabelPosition::OutsideBottomRight => {
                fraction = RIGHT_LABEL_POSITION;
            }
            _ => {}
        }
    }
    let mut left = if e.src_label.is_empty() {
        0.0
    } else {
        f64::from(e.src_lw)
    };
    let mut right = if e.dst_label.is_empty() {
        0.0
    } else {
        f64::from(e.dst_lw)
    };
    if reversed {
        std::mem::swap(&mut left, &mut right);
    }
    if e.label.is_empty() && e.number == 0 {
        return left + right + 2.0 * PADDING;
    }
    go_max(
        (left + main_width / 2.0 + PADDING) / fraction,
        (right + main_width / 2.0 + PADDING) / (1.0 - fraction),
    )
}

fn self_travel(e: &Edg) -> f64 {
    if has_endpoint_labels(e) || message_label_position(e).is_outside() {
        go_max(60.0, message_label_run(e, false))
    } else {
        go_max(60.0, f64::from(e.lw) / 2.0 + PADDING)
    }
}

fn position_message_label(e: &mut Edg) {
    let mut position = message_label_position(e);
    if e.route.len() == 4 && position.is_outside() {
        let mut fraction = CENTER_LABEL_POSITION;
        match position {
            LabelPosition::OutsideTopLeft | LabelPosition::OutsideBottomLeft => {
                fraction = LEFT_LABEL_POSITION
            }
            LabelPosition::OutsideTopRight | LabelPosition::OutsideBottomRight => {
                fraction = RIGHT_LABEL_POSITION
            }
            _ => {}
        }
        let length = route_length(&e.route);
        let mut distance = fraction * (e.route[1].0 - e.route[0].0);
        if bottom_message_label(position) {
            distance = length - fraction * (e.route[2].0 - e.route[3].0);
        }
        e.label_pct = Some(distance / length);
        position = LabelPosition::UnlockedTop;
    } else if e.route.len() == 2 && e.route[0].0 > e.route[1].0 {
        position = position.mirrored();
    }
    e.label_pos = Some(position);
}

fn has_endpoint_labels(e: &Edg) -> bool {
    !e.src_label.is_empty() || !e.dst_label.is_empty()
}

fn endpoint_label_bounds(e: &Edg, route: &[(f64, f64)]) -> Bounds {
    let mut b = Bounds::empty();
    for (is_dst, (text, w, h)) in [
        (false, (&e.src_label, e.src_lw, e.src_lh)),
        (true, (&e.dst_label, e.dst_lw, e.dst_lh)),
    ] {
        if text.is_empty() {
            continue;
        }
        let p = arrowhead_label_position(e, route, is_dst, f64::from(w), f64::from(h));
        b.point(p.0, p.1);
        b.point(p.0 + f64::from(w), p.1 + f64::from(h));
    }
    b
}

fn arrowhead_label_position(
    e: &Edg,
    route: &[(f64, f64)],
    is_dst: bool,
    width: f64,
    height: f64,
) -> (f64, f64) {
    let index = if is_dst { route.len() - 2 } else { 0 };
    let (start, end) = (route[index], route[index + 1]);
    let (normal_x, normal_y) = unit_normal(end.0, end.1, start.0, start.1);
    let shift = go_fmadd(
        normal_y.abs(),
        width / 2.0 + LABEL_PADDING,
        normal_x.abs() * (height / 2.0 + LABEL_PADDING),
    );
    let length = route_length(route);
    let position = if is_dst {
        let mut position = 1.0;
        if length > 0.0 {
            position -= shift / length;
        }
        position
    } else if length > 0.0 {
        shift / length
    } else {
        0.0
    };
    let stroke_width = message_stroke_width(e);
    let Some((mut label_tl, _)) = get_point_on_route(
        LabelPosition::UnlockedTop,
        route,
        stroke_width,
        position,
        width,
        height,
    ) else {
        return (0.0, 0.0);
    };
    // `GetArrowheadLabelPosition` uses the destination arrow only when that end has one.
    // Otherwise the source arrow's size shifts a destination caption too (`a <- b` stores
    // the arrow on the source and `target-arrowhead.label` on the destination).
    let (arrow_shape, filled) = if is_dst && e.dst_arrow {
        (e.dst_arrow_shape.as_str(), e.dst_filled)
    } else if e.src_arrow {
        (e.src_arrow_shape.as_str(), e.src_filled)
    } else {
        ("", None)
    };
    if (is_dst && e.dst_arrow) || e.src_arrow {
        let arrow = resolved_arrowhead(arrow_shape, filled);
        let arrow_size = arrowhead_dimensions(arrow, stroke_width).1;
        if arrow_size > 0.0 {
            let offset =
                (arrow_size / 2.0 + ARROWHEAD_PADDING) - stroke_width / 2.0 - LABEL_PADDING;
            if offset > 0.0 {
                label_tl.0 = go_fmadd(normal_x, offset, label_tl.0);
                label_tl.1 = go_fmadd(normal_y, offset, label_tl.1);
            }
        }
    }
    label_tl
}

fn resolved_arrowhead(shape: &str, filled: Option<bool>) -> &str {
    match shape {
        "diamond" => {
            if filled == Some(true) {
                "filled-diamond"
            } else {
                "diamond"
            }
        }
        "circle" => {
            if filled == Some(true) {
                "filled-circle"
            } else {
                "circle"
            }
        }
        "none" => "none",
        "arrow" => "arrow",
        "triangle" => {
            if filled == Some(false) {
                "unfilled-triangle"
            } else {
                "triangle"
            }
        }
        "cross" => "cross",
        "box" => {
            if filled == Some(true) {
                "filled-box"
            } else {
                "box"
            }
        }
        "line" => "line",
        "cf-one" | "cf-many" | "cf-one-required" | "cf-many-required" => shape,
        _ => {
            if filled == Some(false) {
                "unfilled-triangle"
            } else {
                "triangle"
            }
        }
    }
}

fn arrowhead_dimensions(arrowhead: &str, stroke_width: f64) -> (f64, f64) {
    let (base_width, base_height, width_multiplier, height_multiplier) = match arrowhead {
        "arrow" => (4.0, 4.0, 4.0, 4.0),
        "triangle" => (4.0, 4.0, 3.0, 4.0),
        "unfilled-triangle" => (7.0, 7.0, 3.0, 4.0),
        "line" => (0.0, 0.0, 5.0, 8.0),
        "filled-diamond" => (11.0, 7.0, 5.5, 3.5),
        "diamond" => (11.0, 9.0, 5.5, 4.5),
        "cross" => (7.0, 7.0, 5.0, 5.0),
        "filled-circle" | "circle" => (8.0, 8.0, 5.0, 5.0),
        "filled-box" | "box" => (6.0, 6.0, 5.0, 5.0),
        "cf-one" | "cf-many" | "cf-one-required" | "cf-many-required" => (9.0, 9.0, 4.5, 4.5),
        _ => (0.0, 0.0, 0.0, 0.0),
    };
    let clipped = go_max(MIN_ARROWHEAD_STROKE_WIDTH, stroke_width);
    (
        go_fmadd(clipped, width_multiplier, base_width),
        go_fmadd(clipped, height_multiplier, base_height),
    )
}

fn edge_bounds(e: &Edg) -> Bounds {
    let mut b = Bounds::empty();
    for p in &e.route {
        b.point(p.0, p.1);
    }
    if (!e.label.is_empty() || e.number > 0)
        && let Some(pos) = e.label_pos
    {
        let percentage = e.label_pct.unwrap_or(0.5);
        if let Some((p, _)) = get_point_on_route(
            pos,
            &e.route,
            message_stroke_width(e),
            percentage,
            f64::from(e.lw),
            f64::from(e.lh),
        ) {
            b.point(p.0, p.1);
            b.point(p.0 + f64::from(e.lw), p.1 + f64::from(e.lh));
        }
    }
    if has_endpoint_labels(e) {
        b.include(endpoint_label_bounds(e, &e.route));
    }
    b
}

impl Bounds {
    fn empty() -> Self {
        Self {
            min_x: f64::INFINITY,
            min_y: f64::INFINITY,
            max_x: f64::NEG_INFINITY,
            max_y: f64::NEG_INFINITY,
        }
    }

    fn point(&mut self, x: f64, y: f64) {
        self.min_x = go_min(self.min_x, x);
        self.min_y = go_min(self.min_y, y);
        self.max_x = go_max(self.max_x, x);
        self.max_y = go_max(self.max_y, y);
    }

    fn include(&mut self, other: Bounds) {
        self.point(other.min_x, other.min_y);
        self.point(other.max_x, other.max_y);
    }
}

impl Default for Spacing {
    fn default() -> Self {
        Self {
            top: 0.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        }
    }
}

fn modifier_adjustments(o: &Obj) -> (f64, f64) {
    // d2graph `GetModifierElementAdjustments` (`layout.go:279-291`).
    // `THREE_DEE_OFFSET / 2` is an integer constant expression, so a 3D
    // hexagon's dy is 7, not 7.5.
    if o.is_3d {
        let dy = if o.shape == SHAPE_HEXAGON {
            7.0
        } else {
            THREE_DEE_OFFSET
        };
        (THREE_DEE_OFFSET, dy)
    } else if o.multiple {
        (MULTIPLE_OFFSET, MULTIPLE_OFFSET)
    } else {
        (0.0, 0.0)
    }
}

fn get_point_on_box(
    position: LabelPosition,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    padding: f64,
    width: f64,
    height: f64,
) -> (f64, f64) {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    match position {
        LabelPosition::OutsideTopLeft => (x - padding, y - padding - height),
        LabelPosition::OutsideTopCenter => (cx - width / 2.0, y - padding - height),
        LabelPosition::OutsideTopRight => (x + w - width - padding, y - padding - height),
        LabelPosition::OutsideLeftTop => (x - padding - width, y + padding),
        LabelPosition::OutsideLeftMiddle => (x - padding - width, cy - height / 2.0),
        LabelPosition::OutsideLeftBottom => (x - padding - width, y + h - height - padding),
        LabelPosition::OutsideRightTop => (x + w + padding, y + padding),
        LabelPosition::OutsideRightMiddle => (x + w + padding, cy - height / 2.0),
        LabelPosition::OutsideRightBottom => (x + w + padding, y + h - height - padding),
        LabelPosition::OutsideBottomLeft => (x + padding, y + h + padding),
        LabelPosition::OutsideBottomCenter => (cx - width / 2.0, y + h + padding),
        LabelPosition::OutsideBottomRight => (x + w - width - padding, y + h + padding),
        LabelPosition::InsideTopLeft => (x + padding, y + padding),
        LabelPosition::InsideTopCenter => (cx - width / 2.0, y + padding),
        LabelPosition::InsideTopRight => (x + w - width - padding, y + padding),
        LabelPosition::InsideMiddleLeft => (x + padding, cy - height / 2.0),
        LabelPosition::InsideMiddleCenter => (cx - width / 2.0, cy - height / 2.0),
        LabelPosition::InsideMiddleRight => (x + w - width - padding, cy - height / 2.0),
        LabelPosition::InsideBottomLeft => (x + padding, y + h - height - padding),
        LabelPosition::InsideBottomCenter => (cx - width / 2.0, y + h - height - padding),
        LabelPosition::InsideBottomRight => (x + w - width - padding, y + h - height - padding),
        LabelPosition::BorderTopLeft => (x + padding, y - height / 2.0),
        LabelPosition::BorderTopCenter => (cx - width / 2.0, y - height / 2.0),
        LabelPosition::BorderTopRight => (x + w - width - padding, y - height / 2.0),
        LabelPosition::BorderLeftTop => (x - width / 2.0, y + padding),
        LabelPosition::BorderLeftMiddle => (x - width / 2.0, cy - height / 2.0),
        LabelPosition::BorderLeftBottom => (x - width / 2.0, y + h - height - padding),
        LabelPosition::BorderRightTop => (x + w - width / 2.0, y + padding),
        LabelPosition::BorderRightMiddle => (x + w - width / 2.0, cy - height / 2.0),
        LabelPosition::BorderRightBottom => (x + w - width / 2.0, y + h - height - padding),
        LabelPosition::BorderBottomLeft => (x + padding, y + h - height / 2.0),
        LabelPosition::BorderBottomCenter => (cx - width / 2.0, y + h - height / 2.0),
        LabelPosition::BorderBottomRight => (x + w - width - padding, y + h - height / 2.0),
        _ => (x, y),
    }
}

fn get_point_on_route(
    position: LabelPosition,
    route: &[(f64, f64)],
    stroke_width: f64,
    label_percentage: f64,
    width: f64,
    height: f64,
) -> Option<((f64, f64), usize)> {
    let total = route_length(route);
    let left = LEFT_LABEL_POSITION * total;
    let center = CENTER_LABEL_POSITION * total;
    let right = RIGHT_LABEL_POSITION * total;
    let unlocked = label_percentage * total;
    let offset = |base: (f64, f64), index: usize, flip: bool| -> (f64, f64) {
        let (start, end) = (route[index], route[index + 1]);
        let (mut nx, mut ny) = unit_normal(start.0, start.1, end.0, end.1);
        if flip {
            nx = -nx;
            ny = -ny;
        }
        let offset_x = stroke_width / 2.0 + LABEL_PADDING + width / 2.0;
        let offset_y = stroke_width / 2.0 + LABEL_PADDING + height / 2.0;
        (base.0 + nx * offset_x, base.1 + ny * offset_y)
    };
    let (center_pt, index) = match position {
        LabelPosition::InsideMiddleLeft => point_at_distance(route, left)?,
        LabelPosition::InsideMiddleCenter => point_at_distance(route, center)?,
        LabelPosition::InsideMiddleRight => point_at_distance(route, right)?,
        LabelPosition::OutsideTopLeft => {
            let (p, i) = point_at_distance(route, left)?;
            (offset(p, i, true), i)
        }
        LabelPosition::OutsideTopCenter => {
            let (p, i) = point_at_distance(route, center)?;
            (offset(p, i, true), i)
        }
        LabelPosition::OutsideTopRight => {
            let (p, i) = point_at_distance(route, right)?;
            (offset(p, i, true), i)
        }
        LabelPosition::OutsideBottomLeft => {
            let (p, i) = point_at_distance(route, left)?;
            (offset(p, i, false), i)
        }
        LabelPosition::OutsideBottomCenter => {
            let (p, i) = point_at_distance(route, center)?;
            (offset(p, i, false), i)
        }
        LabelPosition::OutsideBottomRight => {
            let (p, i) = point_at_distance(route, right)?;
            (offset(p, i, false), i)
        }
        LabelPosition::UnlockedTop => {
            let (p, i) = point_at_distance(route, unlocked)?;
            (offset(p, i, true), i)
        }
        LabelPosition::UnlockedMiddle => point_at_distance(route, unlocked)?,
        LabelPosition::UnlockedBottom => {
            let (p, i) = point_at_distance(route, unlocked)?;
            (offset(p, i, false), i)
        }
        _ => return None,
    };
    Some((
        (
            chop_precision(center_pt.0 - width / 2.0),
            chop_precision(center_pt.1 - height / 2.0),
        ),
        index,
    ))
}

fn route_length(route: &[(f64, f64)]) -> f64 {
    route
        .windows(2)
        .map(|w| euclidean(w[0].0, w[0].1, w[1].0, w[1].1))
        .sum()
}

fn point_at_distance(route: &[(f64, f64)], distance: f64) -> Option<((f64, f64), usize)> {
    if route.len() < 2 {
        return None;
    }
    let mut remaining = distance;
    let mut curr = route[0];
    let mut next = route[1];
    for i in 0..route.len() - 1 {
        curr = route[i];
        next = route[i + 1];
        let length = euclidean(curr.0, curr.1, next.0, next.1);
        if remaining <= length {
            let t = remaining / length;
            return Some((interpolate(curr, next, t), i));
        }
        remaining -= length;
    }
    let length = euclidean(curr.0, curr.1, next.0, next.1);
    Some((
        interpolate(curr, next, 1.0 + remaining / length),
        route.len() - 2,
    ))
}

fn euclidean(x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    if x1 == x2 {
        (y1 - y2).abs()
    } else if y1 == y2 {
        (x1 - x2).abs()
    } else {
        ((x1 - x2) * (x1 - x2) + (y1 - y2) * (y1 - y2)).sqrt()
    }
}

fn interpolate(a: (f64, f64), b: (f64, f64), t: f64) -> (f64, f64) {
    // amd64 Go does not fuse; arm64 fuses the first product into the sum.
    (
        go_fmadd(a.0, 1.0 - t, b.0 * t),
        go_fmadd(a.1, 1.0 - t, b.1 * t),
    )
}

fn unit_normal(x1: f64, y1: f64, x2: f64, y2: f64) -> (f64, f64) {
    let (nx, ny) = (y1 - y2, x2 - x1);
    let length = euclidean(x1, y1, x2, y2);
    (nx / length, ny / length)
}

fn chop_precision(f: f64) -> f64 {
    let result = (f64::from((f * 10000.0) as f32) / 10000.0).round();
    if result == 0.0 { 0.0 } else { result }
}

/// Go `math.Max`: NaN if either argument is NaN, otherwise the greater value.
fn go_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a > b {
        a
    } else {
        b
    }
}

/// Go `math.Min`.
fn go_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else if a < b {
        a
    } else {
        b
    }
}

fn go_fmadd(a: f64, b: f64, c: f64) -> f64 {
    if cfg!(target_arch = "aarch64") {
        a.mul_add(b, c)
    } else {
        a * b + c
    }
}

fn format_key(s: &str) -> String {
    if s.is_empty() {
        return "\"\"".to_owned();
    }
    let bytes = s.as_bytes();
    let mut quoted = false;
    let mut i = 0;
    while i < bytes.len() {
        let r = bytes[i] as char;
        if r == '-' && i + 1 < bytes.len() && bytes[i + 1] != b'-' {
            i += 1;
            continue;
        }
        if "#;\n\\{}[]'\"|:.-<>*&()@".contains(r) {
            quoted = true;
            break;
        }
        i += 1;
    }
    if !quoted {
        let mut chars = s.chars();
        if chars.next().is_some_and(char::is_whitespace)
            || s.chars().next_back().is_some_and(char::is_whitespace)
        {
            quoted = true;
        }
    }
    if quoted && !s.contains('"') {
        format!("\"{s}\"")
    } else if quoted {
        format!("'{s}'")
    } else {
        s.to_owned()
    }
}

/// `d2sequence.LifelineEndID`: FNV-1a 32 of `id + "-lifeline-end"`.
pub(crate) fn lifeline_end_id(actor_id: &str) -> String {
    let mut hash = 0x811c_9dc5u32;
    for b in actor_id.bytes().chain(LIFELINE_END_SUFFIX.bytes()) {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("{actor_id}{LIFELINE_END_SUFFIX}-{hash}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lifeline_end_id_matches_go_fnv() {
        // Captured from d2-v0.10.1 `d2sequence.LifelineEndID` on amd64.
        assert_eq!(lifeline_end_id("a"), "a-lifeline-end-2251863791");
        assert_eq!(lifeline_end_id("b"), "b-lifeline-end-668380428");
        assert_eq!(lifeline_end_id("c"), "c-lifeline-end-955173837");
    }

    #[test]
    fn v0_10_1_geometry_matches_go() {
        let mut cases: Vec<serde_json::Value> =
            serde_json::from_str(include_str!("../tests/fixtures/sequence2-v0.10.1.json"))
                .expect("fixture");
        let icons: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/sequence2-icon-v0.10.1.json"
        ))
        .expect("icon fixture");
        cases.extend(icons);
        let repeats: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/sequence2-repeat-v0.10.1.json"
        ))
        .expect("repeat fixture");
        cases.extend(repeats);
        let arrows: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/sequence2-arrow-v0.10.1.json"
        ))
        .expect("arrow fixture");
        cases.extend(arrows);
        let hexagons: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../tests/fixtures/sequence2-hexagon-v0.10.1.json"
        ))
        .expect("hexagon fixture");
        cases.extend(hexagons);
        let mut failures = Vec::new();
        for case in cases {
            let name = case["name"].as_str().unwrap().to_owned();
            let mut diagram = load_case(&case);
            diagram.layout(|| false).unwrap();
            if let Some(diff) = diff_case(&name, &diagram, &case) {
                failures.push(diff);
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    fn load_case(case: &serde_json::Value) -> Diagram {
        let root = &case["root"];
        let mut diagram = Diagram::new(
            root["label"].as_str().unwrap_or(""),
            root["lw"].as_i64().unwrap_or(0) as i32,
            root["lh"].as_i64().unwrap_or(0) as i32,
            root["mirrored"].as_bool().unwrap_or(false),
            opt_f64(&root["hgap"]),
            opt_f64(&root["vgap"]),
            opt_f64(&root["ggap"]),
        );
        let objects = json_arr(&case["objects"]);
        let mut index = HashMap::<String, Id>::new();
        for o in objects {
            let abs = o["abs"].as_str().unwrap().to_owned();
            let mut obj = Obj::blank(&abs);
            obj.id = o["id"].as_str().unwrap_or(&abs).to_owned();
            obj.id_val = o["id_val"].as_str().unwrap_or(&obj.id).to_owned();
            obj.shape = o["shape"].as_str().unwrap_or("").to_owned();
            obj.order = u64s(&o["order"]);
            obj.decl = o["decl"].as_i64().unwrap_or(0);
            obj.vgap = opt_f64(&o["vgap"]);
            obj.hgap = opt_f64(&o["hgap"]);
            obj.w_attr = opt_f64(&o["w_attr"]);
            obj.h_attr = opt_f64(&o["h_attr"]);
            obj.label = o["label"].as_str().unwrap_or("").to_owned();
            obj.lw = o["lw"].as_i64().unwrap_or(0) as i32;
            obj.lh = o["lh"].as_i64().unwrap_or(0) as i32;
            if let Some(near) = o["near"].as_str() {
                let pos = LabelPosition::from_d2_name(near);
                if pos != LabelPosition::Unset {
                    obj.label_pos = Some(pos);
                }
            }
            obj.icon = o["icon"].as_bool().unwrap_or(false);
            if let Some(near) = o["icon_near"].as_str() {
                let pos = LabelPosition::from_d2_name(near);
                if pos != LabelPosition::Unset {
                    obj.icon_pos = Some(pos);
                }
            }
            obj.branched = o["branched"].as_bool().unwrap_or(false);
            obj.is_3d = o["is_3d"].as_bool().unwrap_or(false);
            obj.multiple = o["multiple"].as_bool().unwrap_or(false);
            obj.stroke = o["stroke"].as_str().map(str::to_owned);
            obj.stroke_dash = o["stroke_dash"].as_str().map(str::to_owned);
            obj.w = o["w"].as_f64().unwrap_or(0.0);
            obj.h = o["h"].as_f64().unwrap_or(0.0);
            let id = diagram.objects.len();
            diagram.objects.push(obj);
            index.insert(abs, id);
        }
        for (i, o) in objects.iter().enumerate() {
            let id = i + 1;
            let parent = o["parent"].as_str().unwrap_or("");
            diagram.objects[id].parent = if parent.is_empty() {
                Some(0)
            } else {
                index.get(parent).copied()
            };
            if parent.is_empty() {
                diagram.objects[0].children.push(id);
            }
            for child in o["children"].as_array().unwrap() {
                let child_abs = child.as_str().unwrap();
                if let Some(child_id) = index.get(child_abs).copied() {
                    diagram.objects[id].children.push(child_id);
                    let key = diagram.objects[child_id].id.to_lowercase();
                    diagram.objects[id].child_keys.push(key);
                }
            }
            diagram.objects[id].ref_scopes = scopes(&o["refs"], &index);
        }
        for e in json_arr(&case["edges"]) {
            let src = index[e["src"].as_str().unwrap()];
            let dst = index[e["dst"].as_str().unwrap()];
            let mut edge = Edg::blank(src, Some(dst));
            edge.order = u64s(&e["order"]);
            edge.decl = e["decl"].as_i64().unwrap_or(0);
            edge.number = e["num"].as_i64().unwrap_or(0) as i32;
            edge.vgap = opt_f64(&e["vgap"]);
            edge.label = e["label"].as_str().unwrap_or("").to_owned();
            edge.lw = e["lw"].as_i64().unwrap_or(0) as i32;
            edge.lh = e["lh"].as_i64().unwrap_or(0) as i32;
            edge.near_keyword = e["near"].as_str().map(str::to_owned);
            edge.src_arrow = e["src_arrow"].as_bool().unwrap_or(false);
            edge.dst_arrow = e["dst_arrow"].as_bool().unwrap_or(true);
            edge.src_arrow_shape = e["src_arrow_shape"].as_str().unwrap_or("").to_owned();
            edge.dst_arrow_shape = e["dst_arrow_shape"].as_str().unwrap_or("").to_owned();
            edge.src_label = e["src_label"].as_str().unwrap_or("").to_owned();
            edge.dst_label = e["dst_label"].as_str().unwrap_or("").to_owned();
            edge.src_lw = e["src_lw"].as_i64().unwrap_or(0) as i32;
            edge.src_lh = e["src_lh"].as_i64().unwrap_or(0) as i32;
            edge.dst_lw = e["dst_lw"].as_i64().unwrap_or(0) as i32;
            edge.dst_lh = e["dst_lh"].as_i64().unwrap_or(0) as i32;
            edge.stroke_width = e["stroke_width"]
                .as_i64()
                .map(|n| n as i32)
                .or_else(|| e["stroke_width"].as_str().and_then(|s| s.parse().ok()));
            edge.stroke = e["stroke"].as_str().map(str::to_owned);
            edge.stroke_dash = e["stroke_dash"].as_str().map(str::to_owned);
            edge.src_filled = e["src_filled"].as_bool();
            edge.dst_filled = e["dst_filled"].as_bool();
            edge.ref_scopes = scopes(&e["refs"], &index);
            diagram.edges.push(edge);
        }
        diagram
    }

    struct EdgeSnap {
        src: String,
        dst: String,
        life: bool,
        z: i32,
        route: Vec<(f64, f64)>,
        pos: String,
        pct: Option<f64>,
        stroke: Option<String>,
        dash: Option<String>,
        stroke_width: Option<i32>,
    }

    fn diff_case(name: &str, diagram: &Diagram, case: &serde_json::Value) -> Option<String> {
        let mut out = String::new();
        let root = &case["after_root"];
        let got = &diagram.objects[0];
        push_num(&mut out, name, "root.w", got.w, root["w"].as_f64().unwrap());
        push_num(&mut out, name, "root.h", got.h, root["h"].as_f64().unwrap());
        let want_near = root["near"].as_str().unwrap_or("");
        let got_near = got.label_pos.map(|p| p.d2_name()).unwrap_or("");
        if got_near != want_near {
            out.push_str(&format!(
                "{name} root.near got {got_near} want {want_near}\n"
            ));
        }
        let mut seen = std::collections::HashSet::new();
        for want in json_arr(&case["after_objects"]) {
            let abs = want["abs"].as_str().unwrap();
            seen.insert(abs.to_owned());
            let Some(obj) = diagram.objects.iter().find(|o| o.abs == abs) else {
                out.push_str(&format!("{name} missing object {abs}\n"));
                continue;
            };
            push_num(
                &mut out,
                name,
                &format!("{abs}.x"),
                obj.x,
                want["x"].as_f64().unwrap_or(0.0),
            );
            push_num(
                &mut out,
                name,
                &format!("{abs}.y"),
                obj.y,
                want["y"].as_f64().unwrap_or(0.0),
            );
            push_num(
                &mut out,
                name,
                &format!("{abs}.w"),
                obj.w,
                want["w"].as_f64().unwrap(),
            );
            push_num(
                &mut out,
                name,
                &format!("{abs}.h"),
                obj.h,
                want["h"].as_f64().unwrap(),
            );
            if obj.z != want["z"].as_i64().unwrap_or(0) as i32 {
                out.push_str(&format!(
                    "{name} {abs}.z got {} want {}\n",
                    obj.z, want["z"]
                ));
            }
            let want_near = want["near"].as_str().unwrap_or("");
            let got_near = obj.label_pos.map(|p| p.d2_name()).unwrap_or("");
            if got_near != want_near && !(want_near.is_empty() && got_near.is_empty()) {
                out.push_str(&format!(
                    "{name} {abs}.near got {got_near} want {want_near}\n"
                ));
            }
            let want_icon = want["icon_near"].as_str().unwrap_or("");
            let got_icon = obj.icon_pos.map(|p| p.d2_name()).unwrap_or("");
            if got_icon != want_icon && !(want_icon.is_empty() && got_icon.is_empty()) {
                out.push_str(&format!(
                    "{name} {abs}.icon got {got_icon} want {want_icon}\n"
                ));
            }
            if obj.label != want["label"].as_str().unwrap_or("") {
                out.push_str(&format!(
                    "{name} {abs}.label got {:?} want {:?}\n",
                    obj.label,
                    want["label"].as_str().unwrap_or("")
                ));
            }
            if obj.is_3d != want["is_3d"].as_bool().unwrap_or(false) {
                out.push_str(&format!(
                    "{name} {abs}.3d got {} want {}\n",
                    obj.is_3d,
                    want["is_3d"].as_bool().unwrap_or(false)
                ));
            }
            if obj.multiple != want["multiple"].as_bool().unwrap_or(false) {
                out.push_str(&format!(
                    "{name} {abs}.multiple got {} want {}\n",
                    obj.multiple,
                    want["multiple"].as_bool().unwrap_or(false)
                ));
            }
            let want_stroke = want["stroke"].as_str().map(str::to_owned);
            if obj.stroke != want_stroke {
                out.push_str(&format!(
                    "{name} {abs}.stroke got {:?} want {:?}\n",
                    obj.stroke, want_stroke
                ));
            }
            let want_dash = want["stroke_dash"].as_str().map(str::to_owned);
            if obj.stroke_dash != want_dash {
                out.push_str(&format!(
                    "{name} {abs}.dash got {:?} want {:?}\n",
                    obj.stroke_dash, want_dash
                ));
            }
            push_opt(
                &mut out,
                name,
                &format!("{abs}.w_attr"),
                obj.w_attr,
                &want["w_attr"],
            );
            push_opt(
                &mut out,
                name,
                &format!("{abs}.h_attr"),
                obj.h_attr,
                &want["h_attr"],
            );
            push_opt(
                &mut out,
                name,
                &format!("{abs}.hgap"),
                obj.hgap,
                &want["hgap"],
            );
            push_opt(
                &mut out,
                name,
                &format!("{abs}.vgap"),
                obj.vgap,
                &want["vgap"],
            );
        }
        for obj in diagram.objects.iter().skip(1) {
            if !seen.contains(&obj.abs) {
                out.push_str(&format!(
                    "{name} extra object {} {:.3},{:.3} {:.3}x{:.3} z{}\n",
                    obj.abs, obj.x, obj.y, obj.w, obj.h, obj.z
                ));
            }
        }
        let mut want_edges = Vec::new();
        for e in json_arr(&case["after_edges"]) {
            want_edges.push(EdgeSnap {
                src: e["src"].as_str().unwrap().to_owned(),
                dst: e["dst"].as_str().unwrap().to_owned(),
                life: e["life"].as_bool().unwrap(),
                z: e["z"].as_i64().unwrap_or(0) as i32,
                route: e["route"]
                    .as_array()
                    .unwrap_or(&Vec::new())
                    .iter()
                    .map(|p| (p[0].as_f64().unwrap(), p[1].as_f64().unwrap()))
                    .collect(),
                pos: e["pos"].as_str().unwrap_or("").to_owned(),
                pct: e["pct"].as_f64(),
                stroke: e["stroke"].as_str().map(str::to_owned),
                dash: e["stroke_dash"].as_str().map(str::to_owned),
                stroke_width: e["stroke_width"]
                    .as_i64()
                    .map(|n| n as i32)
                    .or_else(|| e["stroke_width"].as_str().and_then(|s| s.parse().ok())),
            });
        }
        let mut got_edges = Vec::new();
        for e in &diagram.edges {
            let src = diagram.objects[e.src].abs.clone();
            let dst = if e.lifeline {
                e.lifeline_id.clone()
            } else {
                diagram.objects[e.dst.expect("dst")].abs.clone()
            };
            got_edges.push(EdgeSnap {
                src,
                dst,
                life: e.lifeline,
                z: e.z,
                route: e.route.clone(),
                pos: e
                    .label_pos
                    .map(|p| p.d2_name().to_owned())
                    .unwrap_or_default(),
                pct: e.label_pct,
                stroke: e.stroke.clone(),
                dash: e.stroke_dash.clone(),
                stroke_width: e.stroke_width,
            });
        }
        if want_edges.len() != got_edges.len() {
            out.push_str(&format!(
                "{name} edge count got {} want {}\n",
                got_edges.len(),
                want_edges.len()
            ));
        }
        let mut used = vec![false; got_edges.len()];
        for want in &want_edges {
            let found = got_edges.iter().enumerate().find(|(i, got)| {
                !used[*i]
                    && got.src == want.src
                    && got.dst == want.dst
                    && got.life == want.life
                    && got.z == want.z
                    && routes_close(&got.route, &want.route)
            });
            if let Some((i, got)) = found {
                used[i] = true;
                if got.pos != want.pos {
                    out.push_str(&format!(
                        "{name} edge {} -> {} pos got {} want {}\n",
                        want.src, want.dst, got.pos, want.pos
                    ));
                }
                match (got.pct, want.pct) {
                    (Some(g), Some(w)) if (g - w).abs() > 1e-6 => {
                        out.push_str(&format!(
                            "{name} edge {} -> {} pct got {g} want {w}\n",
                            want.src, want.dst
                        ));
                    }
                    (None, Some(w)) => out.push_str(&format!(
                        "{name} edge {} -> {} pct got none want {w}\n",
                        want.src, want.dst
                    )),
                    (Some(g), None) => out.push_str(&format!(
                        "{name} edge {} -> {} pct got {g} want none\n",
                        want.src, want.dst
                    )),
                    _ => {}
                }
                if got.stroke != want.stroke
                    || got.dash != want.dash
                    || got.stroke_width != want.stroke_width
                {
                    out.push_str(&format!(
                        "{name} edge {} -> {} style got {:?}/{:?}/{:?} want {:?}/{:?}/{:?}\n",
                        want.src,
                        want.dst,
                        got.stroke,
                        got.dash,
                        got.stroke_width,
                        want.stroke,
                        want.dash,
                        want.stroke_width
                    ));
                }
            } else {
                out.push_str(&format!(
                    "{name} missing edge {} -> {} life {} z {} {:?}\n",
                    want.src, want.dst, want.life, want.z, want.route
                ));
            }
        }
        for (i, got) in got_edges.iter().enumerate() {
            if !used[i] {
                out.push_str(&format!(
                    "{name} extra edge {} -> {} life {} z {} {:?}\n",
                    got.src, got.dst, got.life, got.z, got.route
                ));
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    fn routes_close(a: &[(f64, f64)], b: &[(f64, f64)]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(p, q)| (p.0 - q.0).abs() <= 1e-6 && (p.1 - q.1).abs() <= 1e-6)
    }

    fn push_num(out: &mut String, name: &str, field: &str, got: f64, want: f64) {
        if (got - want).abs() > 1e-6 {
            out.push_str(&format!("{name} {field} got {got} want {want}\n"));
        }
    }

    fn push_opt(
        out: &mut String,
        name: &str,
        field: &str,
        got: Option<f64>,
        want: &serde_json::Value,
    ) {
        let want = opt_f64(want);
        match (got, want) {
            (Some(g), Some(w)) if (g - w).abs() > 1e-6 => {
                out.push_str(&format!("{name} {field} got {g} want {w}\n"));
            }
            (None, Some(w)) => {
                out.push_str(&format!("{name} {field} got none want {w}\n"));
            }
            (Some(g), None) => {
                out.push_str(&format!("{name} {field} got {g} want none\n"));
            }
            _ => {}
        }
    }

    fn opt_f64(v: &serde_json::Value) -> Option<f64> {
        v.as_f64()
            .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
    }

    fn json_arr(v: &serde_json::Value) -> &[serde_json::Value] {
        v.as_array().map(Vec::as_slice).unwrap_or(&[])
    }

    fn u64s(v: &serde_json::Value) -> Vec<u64> {
        v.as_array()
            .map(|a| a.iter().map(|n| n.as_u64().unwrap()).collect())
            .unwrap_or_default()
    }

    fn scopes(v: &serde_json::Value, index: &HashMap<String, Id>) -> Vec<Option<Id>> {
        v.as_array()
            .unwrap()
            .iter()
            .map(|r| {
                let scope = r["scope"].as_str().unwrap_or("");
                if scope.is_empty() || scope == "<nil>" || scope.starts_with('/') {
                    None
                } else {
                    let abs = scope.split('/').next().unwrap();
                    index.get(abs).copied()
                }
            })
            .collect()
    }
}
