// SPDX-License-Identifier: MPL-2.0
//! Incoming step samples from pinned d2ir/tween.go and tween_style.go.

use super::{Compiler, expansion};
use d2_rs_core::{
    ast::{self, ScalarBox},
    go_fmadd, go_fmsub,
    ir::{Arena, FieldOrder, Node, NodeId, Scalar},
};
use std::{collections::HashMap, rc::Rc};

pub const MAX_TWEEN_DURATION_MS: i64 = 600_000;
/// Frame schedule for compiler-generated samples.
#[derive(Clone, Copy)]
pub enum TweenSampling {
    /// The 25 Hz board animation schedule at v0.10.0.
    Legacy,
    /// The v0.10.1 display schedule for source playback.
    Display,
}

impl TweenSampling {
    pub const fn capacity(self) -> u64 {
        match self {
            Self::Legacy => 120,
            Self::Display => 288,
        }
    }

    pub fn frame_count(self, duration_ms: u64) -> u64 {
        let milliseconds = duration_ms.min(MAX_TWEEN_DURATION_MS as u64);
        let count = match self {
            Self::Legacy => milliseconds.div_ceil(40),
            Self::Display => (milliseconds * 60).div_ceil(1000),
        };
        count.min(self.capacity())
    }
}
const BOARD_GROUPS: [&str; 3] = ["layers", "scenarios", "steps"];

#[derive(Default)]
struct BoardTweenPlan {
    authored: u64,
    last_drawable: Option<NodeId>,
    transitions: Vec<(NodeId, StepChanges)>,
}

#[derive(Clone, Copy, Default)]
pub struct SourceAnimation {
    /// None follows the compiled source interval.
    pub enabled: Option<bool>,
    /// None follows the compiled source duration. Zero disables sampling.
    pub duration_ms: Option<i64>,
}

pub struct StepTween {
    pub duration_ms: i64,
    pub frames: Vec<NodeId>,
}

#[derive(Default)]
pub(super) struct Tweens {
    bindings: Option<HashMap<NodeId, TweenBinding>>,
    pub(super) sample_scopes: HashMap<NodeId, Rc<[NodeId]>>,
    /// Declaration scopes that replace the stack for one sampled scalar.
    /// d2ir sampledTemplateScopes.
    pub(super) template_scopes: HashMap<NodeId, Rc<[NodeId]>>,
    pub(super) display_owners: HashMap<NodeId, NodeId>,
    steps: HashMap<NodeId, StepTween>,
}

struct TweenBinding {
    source: ScalarBox,
    module_scopes: Option<Rc<[NodeId]>>,
    /// Vars map of the template declaration, when the scalar sits in one.
    /// d2ir tweenBinding.templateVars.
    template_vars: Option<NodeId>,
}

type Bindings = HashMap<NodeId, TweenBinding>;

impl Compiler {
    pub fn step_tween(&self, board: NodeId) -> Option<&StepTween> {
        self.tweens.steps.get(&board)
    }

    pub fn has_step_tweens(&self) -> bool {
        !self.tweens.steps.is_empty()
    }

    // A whole-scalar substitution shares its replacement's AST. Track the
    // integer rounding residual by that identity so aliases inherit it while
    // a composed string keeps its authored decimal precision.
    pub(super) fn tween_offset(&self, scalar: &ScalarBox) -> Option<f64> {
        self.tween_offsets
            .as_ref()?
            .get(&numeric_identity(scalar)?)
            .copied()
    }

    fn record_tween_offset(&mut self, scalar: &ScalarBox, offset: f64) {
        let identity = numeric_identity(scalar).expect("numeric tween is unquoted");
        std::rc::Rc::make_mut(self.tween_offsets.get_or_insert_with(Default::default))
            .insert(identity, offset);
    }

    /// Sets `scalar`'s residual to a substituted value's, as d2ir copies
    /// `TweenOffset` (including zero) onto the substituting primary.
    pub(super) fn inherit_tween_offset(&mut self, scalar: &ScalarBox, offset: Option<f64>) {
        let Some(identity) = numeric_identity(scalar) else {
            return;
        };
        match offset {
            Some(offset) => {
                std::rc::Rc::make_mut(self.tween_offsets.get_or_insert_with(Default::default))
                    .insert(identity, offset);
            }
            None => {
                if self
                    .tween_offsets
                    .as_ref()
                    .is_some_and(|offsets| offsets.contains_key(&identity))
                {
                    std::rc::Rc::make_mut(self.tween_offsets.as_mut().expect("offsets"))
                        .remove(&identity);
                }
            }
        }
    }

    pub(super) fn begin_tween_bindings(&mut self, options: SourceAnimation) {
        if options.enabled != Some(false) && options.duration_ms != Some(0) {
            self.tweens.bindings = Some(HashMap::new());
        }
    }

    /// Imports and spreads can supply timing before endpoint substitution.
    pub(super) fn retain_tween_bindings(&mut self, root: NodeId, options: SourceAnimation) {
        if (options.duration_ms.is_none() && !self.may_resolve_timing(root, "animate-duration"))
            || (options.enabled.is_none() && !self.may_resolve_timing(root, "animate-interval"))
        {
            self.tweens.bindings = None;
            self.arena.clear_tween_origins();
        }
    }

    pub(super) fn save_tween_binding(
        &mut self,
        node: NodeId,
        primary: NodeId,
        value: &ScalarBox,
        scopes: &[NodeId],
    ) {
        let Some(bindings) = &self.tweens.bindings else {
            return;
        };
        // A copy shares the declaration's binding. Go Scalar.Copy copies the
        // pointer; the side map keeps that identity in tween_origins.
        if bindings.contains_key(&primary) || self.arena.tween_origin(primary).is_some() {
            return;
        }
        let Some(value) = value.unbox() else { return };
        let has_expression = match &value {
            ast::Child::Block(block) => {
                block.read().value.as_bytes().windows(2).any(|v| v == b"${")
            }
            ast::Child::Unquoted(text) => has_interpolation(text.read().value.as_ref()),
            ast::Child::DoubleQuoted(text) => has_interpolation(text.read().value.as_ref()),
            _ => false,
        };
        if !has_expression {
            return;
        }
        // d2ir saveTweenBinding retains expressions in step and scenario scopes.
        let Some(outer) = tween_scope_count(&self.arena, scopes) else {
            return;
        };
        let module_scopes = if self.import_state.stack.len() > 1 {
            Some(Rc::from(&scopes[outer..]))
        } else {
            None
        };
        let template_vars = template_declaration_vars(&self.arena, node, scopes);
        self.arena.mark_tween_origin(primary);
        self.tweens.bindings.as_mut().unwrap().insert(
            primary,
            TweenBinding {
                source: ScalarBox::from_child(Some(d2_rs_core::ir::clone_ast(&value))),
                module_scopes,
                template_vars,
            },
        );
    }

    fn may_resolve_timing(&self, mut map: NodeId, key: &str) -> bool {
        for name in ["vars", "d2-config", key] {
            if let Some(field) = self.arena.get_field_unquoted(map, &[name]) {
                if let Some(child) = self.arena.map(field) {
                    map = child;
                    continue;
                }
                return self.arena.primary(field).is_some();
            }
            return fields(&self.arena, map).iter().any(|field| {
                matches!(self.arena.node(*field), Node::Field(field) if field.name.unbox().is_none())
            });
        }
        true
    }

    pub(super) fn compile_tweens(
        &mut self,
        root: NodeId,
        options: SourceAnimation,
        sampling: TweenSampling,
    ) {
        let Some(bindings) = self.tweens.bindings.take() else {
            return;
        };
        let config = super::extract_config(self, root).unwrap_or_default();
        if !options
            .enabled
            .unwrap_or(config.animate_interval.is_some_and(|ms| ms > 0))
        {
            return;
        }
        let Some(duration_ms) = options
            .duration_ms
            .or(config.animate_duration)
            .filter(|ms| *ms > 0)
        else {
            return;
        };
        if duration_ms > MAX_TWEEN_DURATION_MS {
            self.errors.push(ast::Error {
                message: format!(
                    "animate-duration must be between 0 and {MAX_TWEEN_DURATION_MS} milliseconds"
                ),
                ..Default::default()
            });
            return;
        }
        let budget = self.variable_expansion.clone();
        let mut remaining = budget.limit.get().saturating_mul(sampling.capacity());
        let count = sampling.frame_count(duration_ms as u64);
        match sampling {
            TweenSampling::Legacy => {
                self.sample_board_steps(root, duration_ms, count, &bindings, &mut remaining)
            }
            TweenSampling::Display => {
                self.sample_display_tweens(root, duration_ms, count, &bindings, &mut remaining)
            }
        }
        self.variable_expansion = budget;
    }

    /// d2ir.compileBoardTweens. Scenario siblings inherit independently.
    /// The incoming samples use the picture that precedes them in export order.
    fn sample_display_tweens(
        &mut self,
        root: NodeId,
        duration_ms: i64,
        wanted: u64,
        bindings: &Bindings,
        remaining: &mut u64,
    ) {
        const MAX_BOARDS: u64 = 16_384;
        let mut plan = BoardTweenPlan {
            authored: 1,
            ..Default::default()
        };
        self.plan_display_tweens(root, None, bindings, &mut plan);
        let count = plan.transitions.len() as u64;
        if count == 0 || self.stopped() || !self.errors.is_empty() {
            return;
        }
        let mut available = MAX_BOARDS.saturating_sub(plan.authored);
        if available < count {
            let message = format!(
                "animation needs at least one sample per transition within the limit of {MAX_BOARDS} total boards"
            );
            let error = self
                .arena
                .last_ref(plan.transitions[0].0)
                .and_then(|reference| reference.ast())
                .map_or_else(
                    || ast::Error {
                        message: message.clone(),
                        ..Default::default()
                    },
                    |source| super::edge_creation::error(&source, &message),
                );
            self.errors.push(error);
            return;
        }
        // Preserve a slot for each potential structure-only transition.
        available -= (available - count).min(plan.authored - 1 - count);
        for (index, (board, changes)) in plan.transitions.into_iter().enumerate() {
            if self.stopped() || !self.errors.is_empty() {
                return;
            }
            let samples = wanted.min(available / (count - index as u64));
            self.sample_step(board, duration_ms, samples, bindings, remaining, &changes);
            available -= samples;
        }
    }

    fn plan_display_tweens(
        &mut self,
        board: NodeId,
        from: Option<NodeId>,
        bindings: &Bindings,
        plan: &mut BoardTweenPlan,
    ) {
        let Node::Map(map) = self.arena.node(board) else {
            return;
        };
        let drawable = map.edges.as_ref().is_some_and(|edges| !edges.is_empty())
            || fields(&self.arena, board).iter().any(|id| {
                matches!(self.arena.node(*id), Node::Field(field) if super::keyword(&field.name).is_none())
            });
        if let Some(from) = from
            && (drawable || self.arena.board_kind(board) == "step")
        {
            let changes = step_changes(self, from, board, bindings, TweenSampling::Display);
            if changes.has_motion() {
                plan.transitions.push((board, changes));
            }
        }
        if drawable {
            plan.last_drawable = Some(board);
        }
        for group in BOARD_GROUPS {
            let Some(children) = self
                .arena
                .get_field_unquoted(board, &[group])
                .and_then(|id| self.arena.map(id))
            else {
                continue;
            };
            let mut previous = board;
            for field in fields(&self.arena, children).to_vec() {
                if self.stopped() || !self.errors.is_empty() {
                    return;
                }
                plan.authored += 1;
                let Some(child) = self.arena.map(field) else {
                    continue;
                };
                let source = match group {
                    "steps" => Some(previous),
                    "scenarios" => plan.last_drawable.filter(|&last| {
                        last == board || self.arena.parent_map(last) == Some(children)
                    }),
                    _ => None,
                };
                self.plan_display_tweens(child, source, bindings, plan);
                previous = child;
            }
        }
    }

    fn sample_board_steps(
        &mut self,
        board: NodeId,
        duration_ms: i64,
        count: u64,
        bindings: &Bindings,
        remaining: &mut u64,
    ) {
        for group in BOARD_GROUPS {
            let Some(children) = self
                .arena
                .get_field_unquoted(board, &[group])
                .and_then(|id| self.arena.map(id))
            else {
                continue;
            };
            let mut previous = board;
            for field in fields(&self.arena, children).to_vec() {
                if self.stopped() || !self.errors.is_empty() {
                    return;
                }
                let Some(step) = self.arena.map(field) else {
                    continue;
                };
                if group == "steps" {
                    let changes =
                        step_changes(self, previous, step, bindings, TweenSampling::Legacy);
                    if !changes.values.is_empty() {
                        self.sample_step(step, duration_ms, count, bindings, remaining, &changes);
                    }
                    previous = step;
                }
                self.sample_board_steps(step, duration_ms, count, bindings, remaining);
            }
        }
    }

    fn sample_step(
        &mut self,
        step: NodeId,
        duration_ms: i64,
        count: u64,
        bindings: &Bindings,
        remaining: &mut u64,
        changes: &StepChanges,
    ) {
        let Node::Map(mut view) = self.arena.node(step).clone() else {
            unreachable!()
        };
        if let Some(fields) = &mut view.fields {
            fields.retain(|id| {
                let Node::Field(field) = self.arena.node(*id) else {
                    unreachable!()
                };
                field.name.unquoted_string.is_none()
                    || !BOARD_GROUPS
                        .iter()
                        .any(|name| field.name.scalar_string().eq_ignore_ascii_case(name))
            });
        }
        let template = self.arena.insert(None, Node::Map(view));
        let outer_scopes = variable_scopes(&self.arena, self.arena.parent_map(step));
        let owner = self.arena.parent_field(step);
        let source = self
            .arena
            .last_ref(step)
            .and_then(|reference| reference.ast());
        let limit = self.variable_expansion.limit.get();
        let endpoint_budget = self.variable_expansion.clone();
        let mut frames = Vec::with_capacity(count as usize);
        for i in 0..count {
            let budget = expansion::ExpansionBudget::default();
            budget.limit.set(limit.min(*remaining));
            self.variable_expansion = std::rc::Rc::new(budget);
            if let Some(source) = &source {
                if !self.reserve_variable_copy(source, template) {
                    break;
                }
            }
            let frame = self.arena.copy(template, owner);
            self.require_warning_walk();
            let fraction = i as f64 / count as f64;
            let travel = match changes.sampling {
                TweenSampling::Legacy => fraction,
                TweenSampling::Display => ease_in_out(fraction),
            };
            let mut nodes = vec![(template, frame)];
            let mut geometry = Vec::new();
            let mut styles = Vec::new();
            let mut template_scope_cache: HashMap<NodeId, Option<Rc<[NodeId]>>> = HashMap::new();
            while let Some((original, sample)) = nodes.pop() {
                if let Node::Scalar(_) = self.arena.node(original) {
                    let value = if let Some(change) = changes.values.get(&original) {
                        let position = if change.geometry { travel } else { fraction };
                        Some(self.sample_tween_value(change, position))
                    } else if let Some(binding) = tween_binding(&self.arena, bindings, original) {
                        let restore = if let Some(decl) = binding.template_vars {
                            let scopes = if let Some(cached) = template_scope_cache.get(&decl) {
                                cached.clone()
                            } else {
                                let scopes = sampled_template_vars(
                                    &self.arena,
                                    step,
                                    frame,
                                    decl,
                                    &outer_scopes,
                                )
                                .map(Rc::from);
                                template_scope_cache.insert(decl, scopes.clone());
                                scopes
                            };
                            if let Some(scopes) = scopes {
                                // Replace the stack. The shape's own vars must
                                // not shadow the template declaration.
                                self.tweens.template_scopes.insert(sample, scopes);
                                true
                            } else {
                                // Imported template: declaration is outside
                                // this step. Keep the resolved text.
                                false
                            }
                        } else {
                            if let Some(scopes) = &binding.module_scopes {
                                self.tweens.sample_scopes.insert(sample, scopes.clone());
                            }
                            true
                        };
                        if !restore {
                            None
                        } else if !self.reserve_variable(
                            source.as_ref(),
                            expansion::scalar_units(&binding.source),
                        ) {
                            break;
                        } else {
                            Some(ScalarBox::from_child(
                                binding
                                    .source
                                    .unbox()
                                    .as_ref()
                                    .map(d2_rs_core::ir::clone_ast),
                            ))
                        }
                    } else {
                        None
                    };
                    if let Some(value) = value {
                        *self.arena.node_mut(sample) = Node::Scalar(Scalar {
                            value,
                            ..Default::default()
                        });
                    }
                } else {
                    if let Some(overlays) = changes.geometry_overlays.get(&original) {
                        geometry.push((sample, overlays));
                    }
                    if let Some(overlays) = changes.scenario_styles.get(&original) {
                        styles.push((sample, overlays));
                    }
                    nodes.extend(
                        expansion::children(&self.arena, original)
                            .into_iter()
                            .zip(expansion::children(&self.arena, sample)),
                    );
                }
            }
            if self.stopped() {
                break;
            }
            for (map, overlays) in geometry {
                for overlay in overlays {
                    let Node::Field(property) = self.arena.node(overlay.property) else {
                        unreachable!()
                    };
                    let name = property.name.clone();
                    let references = property.references.clone();
                    let value = match &overlay.change {
                        Some(change) => self.sample_tween_value(change, travel),
                        None => scalar(&self.arena, overlay.property)
                            .expect("held geometry has a primary")
                            .clone(),
                    };
                    let target = self
                        .arena
                        .get_field(map, std::slice::from_ref(&name))
                        .unwrap_or_else(|| {
                            let target = self.arena.insert(
                                Some(map),
                                Node::Field(d2_rs_core::ir::Field {
                                    name,
                                    references,
                                    ..Default::default()
                                }),
                            );
                            self.arena.append_field(map, target);
                            target
                        });
                    // Go tween_style.go: an unordered &Scalar{parent: target}.
                    self.set_primary_with_order(target, value, FieldOrder::default());
                }
            }
            for (map, overlays) in styles {
                self.apply_scenario_styles(map, overlays, fraction, source.as_ref());
                if self.stopped() {
                    break;
                }
            }
            self.compile_substitutions(frame, outer_scopes.clone());
            self.tweens.sample_scopes.clear();
            self.tweens.template_scopes.clear();
            if !self.stopped() && self.errors.is_empty() {
                self.reserve_variable_aliases(frame);
            }
            *remaining -= self.variable_expansion.used.get();
            if self.stopped() || !self.errors.is_empty() {
                break;
            }
            frames.push(frame);
        }
        self.tweens.sample_scopes.clear();
        self.tweens.template_scopes.clear();
        self.variable_expansion = endpoint_budget;
        if frames.len() as u64 == count {
            if matches!(changes.sampling, TweenSampling::Display) {
                self.tweens
                    .display_owners
                    .extend(frames.iter().map(|&frame| (frame, step)));
            }
            self.tweens.steps.insert(
                step,
                StepTween {
                    duration_ms,
                    frames,
                },
            );
        }
    }

    fn sample_tween_value(&mut self, change: &Change, position: f64) -> ScalarBox {
        let text = change.sample(position);
        let offset = change.numeric_offset(position, &text);
        let value = ScalarBox {
            unquoted_string: Some(ast::Shared::new(ast::UnquotedString::flat(text))),
            ..Default::default()
        };
        if let Some(offset) = offset {
            self.record_tween_offset(&value, offset);
        }
        value
    }

    fn apply_scenario_styles(
        &mut self,
        map: NodeId,
        overlays: &[PropertySample],
        fraction: f64,
        source: Option<&ast::Child>,
    ) {
        let style = if let Some(field) = self.arena.get_field_unquoted(map, &["style"]) {
            self.arena.map(field).expect("planned style map")
        } else {
            let base = self.arena.parent_field(overlays[0].property).unwrap();
            let Node::Field(base) = self.arena.node(base) else {
                unreachable!()
            };
            let field = self.arena.insert(
                Some(map),
                Node::Field(d2_rs_core::ir::Field {
                    name: base.name.clone(),
                    references: base.references.clone(),
                    ..Default::default()
                }),
            );
            let style = self
                .arena
                .insert(Some(field), Node::Map(Default::default()));
            self.arena.set_composite(field, Some(style));
            if source.is_some_and(|source| !self.reserve_variable_copy(source, field)) {
                return;
            }
            self.arena.append_field(map, field);
            style
        };
        for overlay in overlays {
            let property = self.arena.copy(overlay.property, Some(style));
            if source.is_some_and(|source| !self.reserve_variable_copy(source, property)) {
                return;
            }
            if let Some(change) = &overlay.change {
                let primary = self
                    .arena
                    .primary(property)
                    .expect("sampled paint has a primary");
                let value = self.sample_tween_value(change, fraction);
                let Node::Scalar(scalar) = self.arena.node_mut(primary) else {
                    unreachable!()
                };
                scalar.value = value;
            }
            self.arena.append_field(style, property);
        }
    }
}

fn has_interpolation(slots: Option<&ast::SharedSlice<ast::InterpolationBox>>) -> bool {
    slots.is_some_and(|slots| slots.iter().any(|slot| slot.read().substitution.is_some()))
}

fn is_tween_board(arena: &Arena, map: NodeId) -> bool {
    matches!(arena.board_kind(map), "step" | "scenario")
}

pub(super) fn tween_scope_count(arena: &Arena, scopes: &[NodeId]) -> Option<usize> {
    let mut map = scopes.first().and_then(|scope| arena.parent_map(*scope));
    let mut count = 0;
    while let Some(current) = map {
        if scopes.get(count).and_then(|scope| arena.parent_map(*scope)) == Some(current) {
            count += 1;
        }
        if is_tween_board(arena, current) {
            return Some(count);
        }
        map = arena.parent_map(current);
    }
    None
}

fn tween_binding<'a>(
    arena: &Arena,
    bindings: &'a Bindings,
    scalar: NodeId,
) -> Option<&'a TweenBinding> {
    bindings.get(&arena.tween_origin(scalar).unwrap_or(scalar))
}
fn template_declaration_vars(arena: &Arena, node: NodeId, scopes: &[NodeId]) -> Option<NodeId> {
    // d2ir saveTweenBinding: ParentField(node) whose parent is a var container.
    let owner = arena.parent_field(node)?;
    let parent = arena.parent(owner)?;
    if arena.is_var(parent) {
        scopes.first().copied()
    } else {
        None
    }
}

enum TemplatePath {
    Field(ast::StringBox),
    Edge(usize),
}

/// Locate a template declaration inside the sampled board and return the scopes
/// that resolve its expressions. Nil means the declaration is outside the board
/// (an imported template already resolved in its module).
/// d2ir sampledTemplateVars.
fn sampled_template_vars(
    arena: &Arena,
    board: NodeId,
    frame: NodeId,
    declaration: NodeId,
    outer: &[NodeId],
) -> Option<Vec<NodeId>> {
    let mut path = Vec::new();
    let mut current = Some(declaration);
    while let Some(map) = current {
        if is_tween_board(arena, map) {
            break;
        }
        let owner = arena.parent(map)?;
        match arena.node(owner) {
            Node::Field(field) => {
                if field.name.unbox().is_none() {
                    return None;
                }
                path.push(TemplatePath::Field(field.name.clone()));
            }
            Node::Edge(_) => {
                let parent = arena.parent(owner)?;
                let index = map_edges(arena, parent)
                    .iter()
                    .position(|edge| *edge == owner)?;
                path.push(TemplatePath::Edge(index));
            }
            _ => return None,
        }
        current = arena.parent_map(map);
    }
    let found = current?;
    // Go's template.Parent() is the sampled board's parent. An imported
    // declaration belongs to a different board.
    if arena.parent(found) != arena.parent(board) {
        return None;
    }
    let mut located = frame;
    for part in path.iter().rev() {
        located = match part {
            TemplatePath::Field(name) => {
                let field = arena.get_field(located, std::slice::from_ref(name))?;
                arena.map(field)?
            }
            TemplatePath::Edge(index) => {
                let edge = *map_edges(arena, located).get(*index)?;
                arena.map(edge)?
            }
        };
    }
    // Go's frame is detached, so tweenVarScopes stops at the frame root.
    let mut scopes = frame_var_scopes(arena, arena.parent_map(located), frame);
    scopes.extend_from_slice(outer);
    Some(scopes)
}

fn map_edges(arena: &Arena, map: NodeId) -> &[NodeId] {
    match arena.node(map) {
        Node::Map(map) => map.edges.as_deref().unwrap_or_default(),
        _ => &[],
    }
}

fn frame_var_scopes(arena: &Arena, mut map: Option<NodeId>, frame: NodeId) -> Vec<NodeId> {
    let mut scopes = Vec::new();
    while let Some(current) = map {
        if !in_frame(arena, current, frame) {
            break;
        }
        if let Some(vars) = arena
            .get_field_unquoted(current, &["vars"])
            .and_then(|id| arena.map(id))
        {
            scopes.push(vars);
        }
        if current == frame {
            break;
        }
        map = arena.parent_map(current);
    }
    scopes
}

fn in_frame(arena: &Arena, mut id: NodeId, frame: NodeId) -> bool {
    loop {
        if id == frame {
            return true;
        }
        match arena.parent(id) {
            Some(parent) => id = parent,
            None => return false,
        }
    }
}

fn fields(arena: &Arena, map: NodeId) -> &[NodeId] {
    let Node::Map(map) = arena.node(map) else {
        unreachable!()
    };
    map.fields.as_deref().unwrap_or_default()
}

fn variable_scopes(arena: &Arena, mut map: Option<NodeId>) -> Vec<NodeId> {
    let mut scopes = Vec::new();
    while let Some(current) = map {
        if let Some(vars) = arena
            .get_field_unquoted(current, &["vars"])
            .and_then(|id| arena.map(id))
        {
            scopes.push(vars);
        }
        map = arena.parent_map(current);
    }
    scopes
}

struct StepChanges {
    sampling: TweenSampling,
    values: HashMap<NodeId, Change>,
    geometry_overlays: HashMap<NodeId, Vec<PropertySample>>,
    scenario_styles: HashMap<NodeId, Vec<PropertySample>>,
}

impl StepChanges {
    fn has_motion(&self) -> bool {
        !self.values.is_empty()
            || self
                .scenario_styles
                .values()
                .chain(self.geometry_overlays.values())
                .flatten()
                .any(|sample| sample.change.is_some())
    }
}

struct PropertySample {
    property: NodeId,
    change: Option<Change>,
}

fn step_changes(
    compiler: &Compiler,
    previous: NodeId,
    step: NodeId,
    bindings: &Bindings,
    sampling: TweenSampling,
) -> StepChanges {
    let arena = &compiler.arena;
    let class_map = |board| {
        arena
            .get_field_unquoted(board, &["classes"])
            .and_then(|id| arena.map(id))
    };
    let previous_classes = class_map(previous);
    let classes = class_map(step);
    let mut changes = StepChanges {
        sampling,
        values: HashMap::new(),
        geometry_overlays: HashMap::new(),
        scenario_styles: HashMap::new(),
    };
    let scenario = arena.board_kind(step) == "scenario" && classes.is_some();
    let mut maps = vec![(previous, step)];
    while let Some((before, after)) = maps.pop() {
        if scenario && arena.get_field_unquoted(after, &["class"]).is_some() {
            collect_scenario_styles(
                compiler,
                before,
                after,
                (previous_classes, classes),
                bindings,
                &mut changes,
            );
        }
        if after != step && classes.is_none_or(|classes| arena.parent_map(after) != Some(classes)) {
            append_geometry(
                compiler,
                before,
                after,
                previous_classes,
                classes,
                bindings,
                &mut changes,
            );
        }
        for id in fields(arena, after) {
            let Node::Field(field) = arena.node(*id) else {
                unreachable!()
            };
            let name = field.name.scalar_string();
            let keyword = field
                .name
                .unquoted_string
                .is_some()
                .then(|| name.to_ascii_lowercase());
            let old = arena.get_field(before, std::slice::from_ref(&field.name));
            match keyword.as_deref() {
                Some("layers" | "scenarios" | "steps") => {}
                Some("vars") => {
                    if let Some(vars) = arena.map(*id) {
                        let scopes = variable_scopes(arena, Some(before));
                        variable_changes(
                            arena,
                            &scopes,
                            vars,
                            &mut Vec::new(),
                            &mut changes.values,
                        );
                    }
                }
                Some("style") => {
                    if let Some(new) = arena.map(*id) {
                        let old_style = old.and_then(|id| arena.map(id));
                        for property in fields(arena, new) {
                            let Node::Field(property_field) = arena.node(*property) else {
                                unreachable!()
                            };
                            if property_field.name.unquoted_string.is_some() {
                                let name = property_field.name.scalar_string().to_ascii_lowercase();
                                let start = old_style
                                    .and_then(|old| {
                                        arena.get_field(
                                            old,
                                            std::slice::from_ref(&property_field.name),
                                        )
                                    })
                                    .or_else(|| {
                                        inherited_property(
                                            compiler,
                                            before,
                                            previous_classes,
                                            &[field.name.clone(), property_field.name.clone()],
                                        )
                                    });
                                append_direct_change(
                                    arena,
                                    start,
                                    *property,
                                    &name,
                                    bindings,
                                    &mut changes,
                                );
                            }
                        }
                    }
                }
                _ => {
                    if let (Some(old), Some(new)) =
                        (old.and_then(|id| arena.map(id)), arena.map(*id))
                    {
                        maps.push((old, new));
                    }
                }
            }
        }

        let (Node::Map(before), Node::Map(after)) = (arena.node(before), arena.node(after)) else {
            unreachable!()
        };
        for edge in after.edges.iter().flatten() {
            let Node::Edge(edge) = arena.node(*edge) else {
                unreachable!()
            };
            if let Some(map) = edge.map
                && let Some(reference) = edge.references.as_ref().and_then(|refs| refs.first())
            {
                let mut matches = before.edges.iter().flatten().filter_map(|old| {
                    let Node::Edge(old) = arena.node(*old) else {
                        unreachable!()
                    };
                    old.references
                        .as_ref()
                        .and_then(|refs| refs.first())
                        .is_some_and(|old_reference| old_reference.ptr_eq(reference))
                        .then_some(old.map)
                        .flatten()
                });
                if let Some(old) = matches.next()
                    && matches.next().is_none()
                {
                    maps.push((old, map));
                }
            }
        }
    }
    changes
}

/// d2ir appendScenarioClassStyles. An omitted property can still change when
/// scenarios switch classes or stop overriding the inherited value.
fn collect_scenario_styles(
    compiler: &Compiler,
    before: NodeId,
    after: NodeId,
    (previous_classes, classes): (Option<NodeId>, Option<NodeId>),
    bindings: &Bindings,
    changes: &mut StepChanges,
) {
    let arena = &compiler.arena;
    let direct = arena.get_field_unquoted(after, &["style"]);
    let direct_map = direct.and_then(|field| arena.map(field));
    if direct.is_some() && direct_map.is_none() {
        return;
    }
    let style = ast::raw_string_box("style", true);
    for name in [
        "fill",
        "stroke",
        "font-color",
        "opacity",
        "stroke-width",
        "stroke-dash",
        "border-radius",
        "font-size",
    ] {
        if direct_map.is_some_and(|map| arena.get_field_unquoted(map, &[name]).is_some()) {
            continue;
        }
        let path = [style.clone(), ast::raw_string_box(name, true)];
        let Some(end) = inherited_property(compiler, after, classes, &path) else {
            continue;
        };
        let start = arena
            .get_field_unquoted(before, &["style", name])
            .or_else(|| inherited_property(compiler, before, previous_classes, &path));
        let Some(start) = start else { continue };
        let change = direct_change(arena, start, end, name, bindings, changes.sampling);
        let hold = !same_primary_key(arena, start, end)
            && scalar(arena, start)
                .zip(scalar(arena, end))
                .is_some_and(|(from, to)| from.scalar_string() == to.scalar_string());
        if change.is_some() || hold {
            changes
                .scenario_styles
                .entry(after)
                .or_default()
                .push(PropertySample {
                    property: end,
                    change,
                });
        }
    }
}

fn inherited_property(
    compiler: &Compiler,
    object: NodeId,
    classes: Option<NodeId>,
    path: &[ast::StringBox],
) -> Option<NodeId> {
    let classes = classes?;
    let (_, names, _) = super::graph::class_names(compiler, object)?;
    names.into_iter().rev().find_map(|name| {
        let arena = &compiler.arena;
        let class = arena.get_field(classes, &[ast::raw_string_box(name, true)])?;
        arena.get_field(arena.map(class)?, path)
    })
}

fn append_geometry(
    compiler: &Compiler,
    before: NodeId,
    after: NodeId,
    previous_classes: Option<NodeId>,
    classes: Option<NodeId>,
    bindings: &Bindings,
    changes: &mut StepChanges,
) {
    let arena = &compiler.arena;
    let Some(owner) = arena.parent(after) else {
        return;
    };
    let Node::Field(owner) = arena.node(owner) else {
        return;
    };
    if owner.name.unquoted_string.is_some()
        && ast::keywords::is_reserved_keyword(&owner.name.scalar_string().to_ascii_lowercase())
    {
        return;
    }
    let effective = |object, classes, name| {
        arena.get_field_unquoted(object, &[name]).or_else(|| {
            inherited_property(
                compiler,
                object,
                classes,
                &[ast::raw_string_box(name, true)],
            )
        })
    };
    if matches!(changes.sampling, TweenSampling::Display) {
        for name in ["left", "top"] {
            let (Some(start), Some(end)) = (
                effective(before, previous_classes, name),
                effective(after, classes, name),
            ) else {
                continue;
            };
            let change = direct_change(arena, start, end, name, bindings, changes.sampling);
            match change {
                Some(change) if arena.parent(end) == Some(after) => {
                    changes.values.insert(arena.primary(end).unwrap(), change);
                }
                change => {
                    let hold = change.is_none()
                        && !same_primary_key(arena, start, end)
                        && scalar(arena, start)
                            .zip(scalar(arena, end))
                            .is_some_and(|(from, to)| from.scalar_string() == to.scalar_string())
                        && arena.primary(end).is_some_and(|primary| {
                            tween_binding(arena, bindings, primary).is_some()
                        });
                    if change.is_some() || hold {
                        changes
                            .geometry_overlays
                            .entry(after)
                            .or_default()
                            .push(PropertySample {
                                property: end,
                                change,
                            });
                    }
                }
            }
        }
    }
    let [width, height] = ["width", "height"].map(|name| arena.get_field_unquoted(after, &[name]));
    if width.is_none() && height.is_none() {
        return;
    }
    let [old_width, old_height] =
        ["width", "height"].map(|name| effective(before, previous_classes, name));
    let equal_sides = effective(after, classes, "shape")
        .and_then(|field| scalar(arena, field))
        .is_some_and(|value| {
            matches!(
                value.scalar_string().to_ascii_lowercase().as_str(),
                "circle" | "square"
            )
        });
    if equal_sides
        && let (Some(end_width), Some(end_height)) = (
            width.or_else(|| effective(after, classes, "width")),
            height.or_else(|| effective(after, classes, "height")),
        )
    {
        let previous_equal = old_width.zip(old_height).is_some_and(|(w, h)| {
            scalar(arena, w)
                .zip(scalar(arena, h))
                .is_some_and(|(w, h)| w.scalar_string() == h.scalar_string())
        });
        if width.is_none() || height.is_none() || !previous_equal {
            let held = [end_width, end_height]
                .into_iter()
                .filter(|&field| {
                    arena
                        .primary(field)
                        .is_some_and(|primary| tween_binding(arena, bindings, primary).is_some())
                })
                .map(|property| PropertySample {
                    property,
                    change: None,
                });
            changes
                .geometry_overlays
                .entry(after)
                .or_default()
                .extend(held);
            return;
        }
    }
    for (property, start, finish) in [("width", old_width, width), ("height", old_height, height)] {
        if let Some(finish) = finish {
            append_direct_change(arena, start, finish, property, bindings, changes);
        }
    }
}

fn scalar(arena: &Arena, node: NodeId) -> Option<&ScalarBox> {
    let Node::Scalar(value) = arena.node(arena.primary(node)?) else {
        return None;
    };
    Some(&value.value)
}

fn variable_changes(
    arena: &Arena,
    previous: &[NodeId],
    vars: NodeId,
    path: &mut Vec<ast::StringBox>,
    changes: &mut HashMap<NodeId, Change>,
) {
    for id in fields(arena, vars) {
        let Node::Field(field) = arena.node(*id) else {
            unreachable!()
        };
        if field.suspended
            || field.name.unbox().is_none()
            || (path.is_empty() && field.name.scalar_string() == "d2-config")
        {
            continue;
        }
        path.push(field.name.clone());
        if let Some(map) = arena.map(*id) {
            variable_changes(arena, previous, map, path, changes);
        }
        if let Some(old) = previous
            .iter()
            .find_map(|scope| arena.get_field(*scope, path))
            && let Some((scalar, start, end)) = endpoints(arena, old, *id)
            && let Some(change) =
                Change::number(&start, &end).or_else(|| Change::paint(&start, &end, false))
        {
            changes.insert(scalar, change);
        }
        path.pop();
    }
}

fn endpoints(arena: &Arena, start: NodeId, end: NodeId) -> Option<(NodeId, String, String)> {
    let end = arena.primary(end)?;
    let (start, finish) = (
        scalar(arena, start)?.scalar_string(),
        scalar(arena, end)?.scalar_string(),
    );
    (start != finish).then_some((end, start, finish))
}

fn append_direct_change(
    arena: &Arena,
    start: Option<NodeId>,
    end: NodeId,
    name: &str,
    bindings: &Bindings,
    changes: &mut StepChanges,
) {
    if let Some(start) = start
        && let Some(change) = direct_change(arena, start, end, name, bindings, changes.sampling)
    {
        changes.values.insert(arena.primary(end).unwrap(), change);
    }
}

fn same_primary_key(arena: &Arena, start: NodeId, end: NodeId) -> bool {
    arena
        .last_primary_ref(start)
        .and_then(|reference| reference.context()?.read().key.clone())
        .zip(
            arena
                .last_primary_ref(end)
                .and_then(|reference| reference.context()?.read().key.clone()),
        )
        .is_some_and(|(a, b)| a.ptr_eq(&b))
}

fn direct_change(
    arena: &Arena,
    start: NodeId,
    end: NodeId,
    name: &str,
    bindings: &Bindings,
    sampling: TweenSampling,
) -> Option<Change> {
    let (scalar, from, to) = endpoints(arena, start, end)?;
    let inherited =
        tween_binding(arena, bindings, scalar).is_some() && same_primary_key(arena, start, end);
    let geometry = matches!(name, "left" | "top" | "width" | "height");
    // Go appendGeometryChange samples resolved dimensions even when the
    // authored binding is shared by both endpoints.
    let samples_geometry = geometry && matches!(sampling, TweenSampling::Display);
    if inherited && !samples_geometry && !matches!(name, "fill" | "stroke" | "font-color") {
        return None;
    }
    let change = match name {
        "fill" | "stroke" | "font-color" => Change::paint(&from, &to, inherited),
        "opacity" => Change::number(&from, &to).and_then(|mut change| {
            let Value::Number {
                unit, precision, ..
            } = &mut change.value
            else {
                unreachable!()
            };
            if !unit.is_empty() {
                return None;
            }
            *precision = None;
            Some(change)
        }),
        "left" | "top" | "width" | "height" | "stroke-width" | "stroke-dash" | "border-radius"
        | "font-size" => from
            .parse::<i64>()
            .ok()
            .zip(to.parse::<i64>().ok())
            .and_then(|(a, b)| {
                if a == b {
                    return None;
                }
                if a.unsigned_abs() <= 1 << 53 && b.unsigned_abs() <= 1 << 53 {
                    Change::number(&from, &to)
                } else {
                    Some(Change {
                        start: from,
                        end: to,
                        value: Value::LargeInteger(a, b),
                        geometry: false,
                    })
                }
            }),
        _ => None,
    };
    change.map(|mut change| {
        change.geometry = geometry;
        change
    })
}

/// lib/animation.EaseInOut, sampled on the display clock.
fn ease_in_out(fraction: f64) -> f64 {
    let t = fraction.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let u = 1.0 - t;
        go_fmsub(4.0 * u * u, u, 1.0)
    }
}

struct Change {
    start: String,
    end: String,
    value: Value,
    geometry: bool,
}

enum Value {
    Number {
        from: f64,
        to: f64,
        unit: &'static str,
        precision: Option<usize>,
    },
    LargeInteger(i64, i64),
    Color([u8; 4], [u8; 4]),
    Gradient {
        from: Gradient,
        to: Gradient,
        inherited: bool,
    },
}

impl Change {
    fn number(start: &str, end: &str) -> Option<Self> {
        fn parse(raw: &str) -> Option<(f64, &'static str, usize)> {
            let (raw, unit) = raw
                .strip_suffix('%')
                .map_or((raw, ""), |number| (number, "%"));
            if raw.contains(['_', 'x', 'X', 'p', 'P']) {
                return None;
            }
            let number: f64 = raw.parse().ok()?;
            if !number.is_finite() {
                return None;
            }
            let (decimal, exponent) = match raw.split_once(['e', 'E']) {
                Some((decimal, exponent)) => (decimal, i64::from(exponent.parse::<i32>().ok()?)),
                None => (raw, 0),
            };
            let places = decimal
                .split_once('.')
                .map_or(0, |(_, fraction)| fraction.len() as i64);
            Some((number, unit, (places - exponent).clamp(0, 324) as usize))
        }
        let (from, old_unit, a) = parse(start)?;
        let (to, unit, b) = parse(end)?;
        (old_unit == unit && from != to).then(|| Self {
            start: start.into(),
            end: end.into(),
            value: Value::Number {
                from,
                to,
                unit,
                precision: Some(a.max(b)),
            },
            geometry: false,
        })
    }

    fn paint(start: &str, end: &str, inherited: bool) -> Option<Self> {
        if start.trim().contains("-gradient(") || end.trim().contains("-gradient(") {
            let from = Gradient::parse(start)?;
            let to = Gradient::parse(end)?;
            if !from.compatible(&to)
                || (inherited
                    && !from
                        .stops
                        .iter()
                        .zip(&to.stops)
                        .any(|(a, b)| a.offset != b.offset))
            {
                return None;
            }
            return Some(Self {
                start: start.into(),
                end: end.into(),
                value: Value::Gradient {
                    from,
                    to,
                    inherited,
                },
                geometry: false,
            });
        }
        if inherited
            || !super::style_colors::valid_color(start)
            || !super::style_colors::valid_color(end)
        {
            return None;
        }
        let from = rgba(start)?;
        let to = rgba(end)?;
        (from != to && from[3] == 255 && to[3] == 255).then(|| Self {
            start: start.into(),
            end: end.into(),
            value: Value::Color(from, to),
            geometry: false,
        })
    }

    fn numeric_offset(&self, fraction: f64, sample: &str) -> Option<f64> {
        let Value::Number {
            from,
            to,
            unit: "",
            precision,
        } = self.value
        else {
            return None;
        };
        if precision.is_none() || fraction == 0.0 || fraction == 1.0 {
            return Some(0.0);
        }
        let exact = go_fmadd(fraction, to, (1.0 - fraction) * from);
        Some(exact - sample.parse::<f64>().expect("finite sampled number"))
    }

    fn sample(&self, mut fraction: f64) -> String {
        if fraction == 0.0 {
            return self.start.clone();
        }
        if fraction == 1.0 {
            return self.end.clone();
        }
        match self.value {
            Value::Number {
                from,
                to,
                unit,
                precision,
            } => {
                let number = go_fmadd(fraction, to, (1.0 - fraction) * from);
                match precision {
                    Some(precision) => format!("{number:.precision$}{unit}"),
                    None => format!("{number}{unit}"),
                }
            }
            Value::LargeInteger(mut low, mut high) => {
                if low > high {
                    std::mem::swap(&mut low, &mut high);
                    fraction = 1.0 - fraction;
                }
                let distance = high.wrapping_sub(low) as u64 as f64 * fraction;
                let mut result = low.wrapping_add(distance as u64 as i64);
                if distance.fract() > 0.5 || (distance.fract() == 0.5 && result & 1 != 0) {
                    result = result.wrapping_add(1);
                }
                result.to_string()
            }
            Value::Color(from, to) => mix_color(from, to, fraction),
            Value::Gradient {
                ref from,
                ref to,
                inherited,
            } => to.sample(from, fraction, inherited),
        }
    }
}

fn numeric_identity(scalar: &ScalarBox) -> Option<usize> {
    if let Some(value) = &scalar.unquoted_string {
        return Some(&*value.read() as *const _ as usize);
    }
    // A quoted whole substitution inherits its value's residual.
    let value = scalar.double_quoted_string.as_ref()?;
    Some(&*value.read() as *const _ as usize)
}

/// d2ir tween_paint.go uses lib/color ParseRGBA (csscolorparser RGBA255).
fn rgba(value: &str) -> Option<[u8; 4]> {
    d2_rs_math::svg_color::parse_rgba(value)
}

fn mix_color(from: [u8; 4], to: [u8; 4], fraction: f64) -> String {
    let alpha = go_fmadd(
        f64::from(to[3]) - f64::from(from[3]),
        fraction,
        f64::from(from[3]),
    );
    let weight = if from[3] != to[3] && alpha > 0.0 {
        fraction * f64::from(to[3]) / alpha
    } else {
        fraction
    };
    let [r, g, b] = [0, 1, 2].map(|i| {
        go_fmadd(
            f64::from(to[i]) - f64::from(from[i]),
            weight,
            f64::from(from[i]),
        )
        .round() as u8
    });
    let alpha = alpha.round() as u8;
    if alpha == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{alpha:02x}")
    }
}

struct Gradient {
    kind: &'static str,
    direction: String,
    stops: Vec<GradientStop>,
}

struct GradientStop {
    spelling: String,
    color: [u8; 4],
    offset: f64,
}

impl Gradient {
    fn parse(css: &str) -> Option<Self> {
        let (kind, direction, stops) = super::style_colors::gradient_parts(css.trim())?;
        let total = stops.len();
        let stops = stops
            .into_iter()
            .enumerate()
            .map(|(index, stop)| {
                let (color, position) = super::style_colors::split_gradient_stop(stop)?;
                let offset = if position.is_empty() {
                    if total == 1 {
                        0.0
                    } else {
                        index as f64 / (total - 1) as f64
                    }
                } else {
                    super::style_colors::parse_gradient_position(position)?
                };
                Some(GradientStop {
                    spelling: color.into(),
                    color: rgba(color)?,
                    offset,
                })
            })
            .collect::<Option<_>>()?;
        Some(Self {
            kind,
            direction: direction.into(),
            stops,
        })
    }

    fn compatible(&self, other: &Self) -> bool {
        if self.kind != other.kind
            || self.stops.len() != other.stops.len()
            || self.same_visible_stops(other)
        {
            return false;
        }
        if self.kind == "radial" {
            return true;
        }
        let Some([a, b, c, d]) = linear_vector(&self.direction) else {
            return false;
        };
        let Some([e, f, g, h]) = linear_vector(&other.direction) else {
            return false;
        };
        let (x, y) = (c - a, d - b);
        if (x * y).abs() > 1e-12
            && self.direction.ends_with("deg") != other.direction.ends_with("deg")
        {
            return false;
        }
        (x - (g - e)).abs() < 1e-12
            && (y - (h - f)).abs() < 1e-12
            && go_fmadd(x, a - e, y * (b - f)).abs() < 1e-12
    }

    fn same_visible_stops(&self, other: &Self) -> bool {
        let mut previous = 0.0;
        self.stops.iter().zip(&other.stops).all(|(a, b)| {
            let from = a.offset.clamp(previous, 1.0);
            let to = b.offset.clamp(previous, 1.0);
            previous = from;
            a.color == b.color && from == to
        })
    }

    fn sample(&self, previous: &Self, fraction: f64, inherited: bool) -> String {
        use std::fmt::Write as _;
        let mut result = format!("{}-gradient(", self.kind);
        if !self.direction.is_empty() {
            write!(result, "{}, ", self.direction).unwrap();
        }
        for (index, (from, to)) in previous.stops.iter().zip(&self.stops).enumerate() {
            if index > 0 {
                result.push_str(", ");
            }
            if inherited && from.color == to.color {
                result.push_str(&from.spelling);
            } else {
                result.push_str(&mix_color(from.color, to.color, fraction));
            }
            let offset =
                go_fmadd(1.0 - fraction, from.offset, fraction * to.offset).clamp(0.0, 1.0) * 100.0;
            write!(result, " {}%", general_15(offset)).unwrap();
        }
        result.push(')');
        result
    }
}

fn linear_vector(direction: &str) -> Option<[f64; 4]> {
    if let Some(dir) = direction.strip_prefix("to ") {
        let (mut x1, mut y1, mut x2, mut y2) = (0.5, 0.5, 0.5, 0.5);
        for part in dir.split_whitespace() {
            match part {
                "left" => (x1, x2) = (1.0, 0.0),
                "right" => (x1, x2) = (0.0, 1.0),
                "top" => (y1, y2) = (1.0, 0.0),
                "bottom" => (y1, y2) = (0.0, 1.0),
                _ => return None,
            }
        }
        return Some([x1, y1, x2, y2]);
    }
    if let Some(angle) = direction.strip_suffix("deg") {
        let angle = d2_rs_core::parse_d2_float(angle.trim()).filter(|value| value.is_finite())?;
        let radians = (90.0 - angle) * (std::f64::consts::PI / 180.0);
        return Some([
            0.5,
            0.5,
            go_fmadd(0.5, d2_rs_math::gomath::cos(radians), 0.5),
            go_fmadd(0.5, d2_rs_math::gomath::sin(radians), 0.5),
        ]);
    }
    direction.is_empty().then_some([0., 0., 0., 1.])
}

// strconv.FormatFloat with 'g', 15. The decimal exponent comes from
// the rounded mantissa, including values that round into the next decade.
fn general_15(value: f64) -> String {
    let scientific = format!("{value:.14e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    if (-4..15).contains(&exponent) {
        let decimals = (14 - exponent) as usize;
        let fixed = format!("{value:.decimals$}");
        if decimals == 0 {
            fixed
        } else {
            fixed.trim_end_matches('0').trim_end_matches('.').into()
        }
    } else {
        let digits = mantissa.trim_end_matches('0').trim_end_matches('.');
        format!("{digits}e{exponent:+03}")
    }
}

#[cfg(test)]
mod template_scope_tests {
    use super::super::{
        CompileLimits, CompileOptions, SourceAnimation, TweenSampling,
        compile_ir_with_animation_sampling,
    };
    use d2_rs_core::{ast::Shared, ir::Node};

    fn compile(
        source: &str,
        opener: Option<crate::compiler::ImportOpener>,
        sampling: TweenSampling,
    ) -> (crate::compiler::Compiler, d2_rs_core::ir::NodeId) {
        let parsed = crate::parse("input.d2", source.as_bytes(), None);
        assert!(parsed.error.is_none(), "{:?}", parsed.error);
        let (compiler, root) = compile_ir_with_animation_sampling(
            Shared::new(parsed.map),
            CompileOptions {
                import_opener: opener,
                ..Default::default()
            },
            CompileLimits::default(),
            None,
            None,
            Some(SourceAnimation {
                enabled: Some(true),
                duration_ms: Some(80),
            }),
            sampling,
        )
        .unwrap();
        assert!(
            compiler.errors.is_empty(),
            "{}",
            compiler
                .errors
                .iter()
                .map(|error| error.to_string())
                .collect::<Vec<_>>()
                .join("\n")
        );
        (compiler, root)
    }

    fn text(
        compiler: &crate::compiler::Compiler,
        map: d2_rs_core::ir::NodeId,
        path: &[&str],
    ) -> String {
        let field = compiler
            .arena
            .get_field_unquoted(map, path)
            .unwrap_or_else(|| panic!("missing {}", path.join(".")));
        let primary = compiler.arena.primary(field).expect("primary");
        let Node::Scalar(scalar) = compiler.arena.node(primary) else {
            panic!("not a scalar");
        };
        scalar.value.scalar_string()
    }

    fn step(
        compiler: &crate::compiler::Compiler,
        root: d2_rs_core::ir::NodeId,
        name: &str,
    ) -> d2_rs_core::ir::NodeId {
        let steps = compiler
            .arena
            .map(
                compiler
                    .arena
                    .get_field_unquoted(root, &["steps"])
                    .expect("steps"),
            )
            .unwrap();
        compiler
            .arena
            .map(compiler.arena.get_field_unquoted(steps, &[name]).unwrap())
            .unwrap()
    }

    #[test]
    fn template_declaration_scope_ignores_the_shape_vars() {
        // d2ir/tween_test.go TestTweenTemplateDeclarationScope.
        let source = "
vars.global: 10
vars.card: {
  vars.progress: 0
  meter: \"${progress} of ${global}\"
  note: |md ${progress} of ${global} |
}
panel: ${card}
inline: {vars.progress: 0; meter: ${progress}}
steps.next: {panel.vars.progress: 4; panel.vars.global: 100; inline.vars.progress: 4; vars.global: 14}
";
        let (compiler, root) = compile(source, None, TweenSampling::Legacy);
        let step = step(&compiler, root, "next");
        let tween = compiler.step_tween(step).expect("step samples");
        assert_eq!(tween.frames.len(), 2);
        let boards = [root, tween.frames[0], tween.frames[1], step];
        for (i, board) in boards.into_iter().enumerate() {
            let want = ["0 of 10", "0 of 10", "0 of 12", "0 of 14"][i];
            for name in ["meter", "note"] {
                assert_eq!(
                    text(&compiler, board, &["panel", name]),
                    want,
                    "frame {i} panel.{name}"
                );
            }
            assert_eq!(
                text(&compiler, board, &["inline", "meter"]),
                ["0", "0", "2", "4"][i],
                "frame {i} inline.meter"
            );
        }
    }

    #[test]
    fn scenario_samples_resolve_labels_with_the_interpolated_variable() {
        // d2ir/tween.go retains source expressions inside scenario scopes.
        let source = r#"
vars.load: 10
vars.report: "Load ${load}"
meter: "Load ${load}"
report: ${report}
scenarios: {busy: {vars.load: 20}; quiet: {vars.load: 5}}
"#;
        let (compiler, root) = compile(source, None, TweenSampling::Display);
        for (name, expected) in [
            ("busy", [10, 12, 14, 16, 18]),
            ("quiet", [20, 17, 14, 11, 8]),
        ] {
            let field = compiler
                .arena
                .get_field_unquoted(root, &["scenarios", name])
                .unwrap();
            let scenario = compiler.arena.map(field).unwrap();
            let tween = compiler.step_tween(scenario).expect("scenario samples");
            assert_eq!(tween.frames.len(), expected.len());
            for (&frame, load) in tween.frames.iter().zip(expected) {
                for label in ["meter", "report"] {
                    assert_eq!(text(&compiler, frame, &[label]), format!("Load {load}"));
                }
            }
        }
    }

    #[test]
    fn scenario_class_changes_sample_paint_on_the_instance() {
        // Go appendScenarioClassStyles overlays only the changed instance.
        let source = "
classes: {cool.style.fill: blue; hot.style.fill: red}
a.class: cool
b.class: hot
scenarios.warm.a.class: hot
";
        let (compiler, root) = compile(source, None, TweenSampling::Display);
        let field = compiler
            .arena
            .get_field_unquoted(root, &["scenarios", "warm"])
            .unwrap();
        let scenario = compiler.arena.map(field).unwrap();
        let tween = compiler.step_tween(scenario).expect("class paint samples");
        let expected = ["blue", "#3300cc", "#660099", "#990066", "#cc0033"];
        assert_eq!(tween.frames.len(), expected.len());
        for (&frame, fill) in tween.frames.iter().zip(expected) {
            assert_eq!(text(&compiler, frame, &["a", "style", "fill"]), fill);
            assert_eq!(
                text(&compiler, frame, &["classes", "hot", "style", "fill"]),
                "red"
            );
            assert!(
                compiler
                    .arena
                    .get_field_unquoted(frame, &["b", "style"])
                    .is_none()
            );
        }
        assert!(
            compiler
                .arena
                .get_field_unquoted(scenario, &["a", "style"])
                .is_none()
        );
    }

    #[test]
    fn imported_template_keeps_its_resolved_text() {
        // d2ir/tween_test.go TestTweenInheritedImportedTemplateRetainsItsValue.
        let source = "vars.x: 1\nsteps: {one: @lib.steps.one; two: {vars.n: 4; live: \"${n}\"}}";
        let lib = "vars.x: 8\nsteps.one: {vars: {n: 2; card: {meter: \"${n} ${x}\"; note: |md ${n} ${x} | }}; panel: ${card}}";
        let (compiler, root) = compile(
            source,
            Some(Box::new(move |path| {
                assert_eq!(path, "lib.d2");
                Ok(Box::new(std::io::Cursor::new(lib.as_bytes().to_vec())))
            })),
            TweenSampling::Legacy,
        );
        let step = step(&compiler, root, "two");
        let tween = compiler.step_tween(step).expect("step samples");
        assert_eq!(tween.frames.len(), 2);
        for (i, board) in [tween.frames[0], tween.frames[1], step]
            .into_iter()
            .enumerate()
        {
            for name in ["meter", "note"] {
                assert_eq!(
                    text(&compiler, board, &["panel", name]),
                    "2 8",
                    "frame {i} {name}"
                );
            }
            assert_eq!(
                text(&compiler, board, &["live"]),
                ["2", "3", "4"][i],
                "frame {i} live"
            );
        }
    }
}
