// SPDX-License-Identifier: MPL-2.0
//! Incoming step samples from pinned d2ir/tween.go and tween_style.go.

use super::{Compiler, expansion};
use d2_rs_core::{
    ast::{self, ScalarBox},
    go_fmadd,
    ir::{Arena, FieldOrder, Node, NodeId, Scalar},
};
use std::{collections::HashMap, rc::Rc};

pub const MAX_TWEEN_DURATION_MS: i64 = 600_000;
const MAX_TWEEN_FRAMES: u64 = 120;
const BOARD_GROUPS: [&str; 3] = ["layers", "scenarios", "steps"];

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
    steps: HashMap<NodeId, StepTween>,
}

struct TweenBinding {
    source: ScalarBox,
    module_scopes: Option<Rc<[NodeId]>>,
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
        if offset != 0.0 {
            let identity = numeric_identity(scalar).expect("numeric tween is unquoted");
            std::rc::Rc::make_mut(self.tween_offsets.get_or_insert_with(Default::default))
                .insert(identity, offset);
        }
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
        primary: NodeId,
        value: &ScalarBox,
        scopes: &[NodeId],
    ) {
        let Some(bindings) = &self.tweens.bindings else {
            return;
        };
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
        let module_scopes = if self.import_state.stack.len() > 1 {
            let Some(live) = step_scope_count(&self.arena, scopes) else {
                return;
            };
            Some(Rc::from(&scopes[live..]))
        } else {
            None
        };
        // Selected imports are detached and overlaid before sampling. Keep
        // their declaration identity when that overlay copies the scalar.
        if module_scopes.is_some() {
            self.arena.mark_tween_origin(primary);
        }
        self.tweens.bindings.as_mut().unwrap().insert(
            primary,
            TweenBinding {
                source: ScalarBox::from_child(Some(d2_rs_core::ir::clone_ast(&value))),
                module_scopes,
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

    pub(super) fn compile_tweens(&mut self, root: NodeId, options: SourceAnimation) {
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
        let mut remaining = budget.limit.get().saturating_mul(MAX_TWEEN_FRAMES);
        self.sample_board_steps(root, duration_ms, &bindings, &mut remaining);
        self.variable_expansion = budget;
    }

    fn sample_board_steps(
        &mut self,
        board: NodeId,
        duration_ms: i64,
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
                    let changes = step_changes(self, previous, step, bindings);
                    if !changes.values.is_empty() {
                        self.sample_step(step, duration_ms, bindings, remaining, &changes);
                    }
                    previous = step;
                }
                self.sample_board_steps(step, duration_ms, bindings, remaining);
            }
        }
    }

    fn sample_step(
        &mut self,
        step: NodeId,
        duration_ms: i64,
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
        let count = ((duration_ms as u64).div_ceil(40)).min(MAX_TWEEN_FRAMES);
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
            let fraction = i as f64 / count as f64;
            let mut nodes = vec![(template, frame)];
            let mut dimensions = Vec::new();
            while let Some((original, sample)) = nodes.pop() {
                if let Node::Scalar(_) = self.arena.node(original) {
                    let value = if let Some(change) = changes.values.get(&original) {
                        let text = change.sample(fraction);
                        let offset = change.numeric_offset(fraction, &text);
                        let value = ScalarBox {
                            unquoted_string: Some(ast::Shared::new(ast::UnquotedString::flat(
                                text,
                            ))),
                            ..Default::default()
                        };
                        self.record_tween_offset(&value, offset);
                        Some(value)
                    } else if let Some(binding) = tween_binding(&self.arena, bindings, original) {
                        if !self.reserve_variable(
                            source.as_ref(),
                            expansion::scalar_units(&binding.source),
                        ) {
                            break;
                        }
                        if let Some(scopes) = &binding.module_scopes {
                            self.tweens.sample_scopes.insert(sample, scopes.clone());
                        }
                        Some(ScalarBox::from_child(
                            binding
                                .source
                                .unbox()
                                .as_ref()
                                .map(d2_rs_core::ir::clone_ast),
                        ))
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
                    if let Some(holds) = changes.dimensions.get(&original) {
                        dimensions.push((sample, holds));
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
            for (map, holds) in dimensions {
                for &field in holds {
                    let Node::Field(property) = self.arena.node(field) else {
                        unreachable!()
                    };
                    let name = property.name.clone();
                    let references = property.references.clone();
                    let value = scalar(&self.arena, field)
                        .expect("held dimensions have a primary")
                        .clone();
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
            self.compile_substitutions(frame, outer_scopes.clone());
            self.tweens.sample_scopes.clear();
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
        self.variable_expansion = endpoint_budget;
        if frames.len() as u64 == count {
            self.tweens.steps.insert(
                step,
                StepTween {
                    duration_ms,
                    frames,
                },
            );
        }
    }
}

fn has_interpolation(slots: Option<&ast::SharedSlice<ast::InterpolationBox>>) -> bool {
    slots.is_some_and(|slots| slots.iter().any(|slot| slot.read().substitution.is_some()))
}

pub(super) fn step_scope_count(arena: &Arena, scopes: &[NodeId]) -> Option<usize> {
    let mut map = scopes.first().and_then(|scope| arena.parent_map(*scope));
    let mut count = 0;
    while let Some(current) = map {
        if scopes.get(count).and_then(|scope| arena.parent_map(*scope)) == Some(current) {
            count += 1;
        }
        if arena.board_kind(current) == "step" {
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

#[derive(Default)]
struct StepChanges {
    values: HashMap<NodeId, Change>,
    dimensions: HashMap<NodeId, Vec<NodeId>>,
}

fn step_changes(
    compiler: &Compiler,
    previous: NodeId,
    step: NodeId,
    bindings: &Bindings,
) -> StepChanges {
    let arena = &compiler.arena;
    let class_map = |board| {
        arena
            .get_field_unquoted(board, &["classes"])
            .and_then(|id| arena.map(id))
    };
    let previous_classes = class_map(previous);
    let classes = class_map(step);
    let mut changes = StepChanges::default();
    let mut maps = vec![(previous, step)];
    while let Some((before, after)) = maps.pop() {
        if after != step && classes.is_none_or(|classes| arena.parent_map(after) != Some(classes)) {
            append_dimensions(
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
                                    &mut changes.values,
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

fn append_dimensions(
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
    let [width, height] = ["width", "height"].map(|name| arena.get_field_unquoted(after, &[name]));
    if width.is_none() && height.is_none() {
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
                .collect::<Vec<_>>();
            if !held.is_empty() {
                changes.dimensions.insert(after, held);
            }
            return;
        }
    }
    for (property, start, finish) in [("width", old_width, width), ("height", old_height, height)] {
        if let Some(finish) = finish {
            append_direct_change(
                arena,
                start,
                finish,
                property,
                bindings,
                &mut changes.values,
            );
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
                Change::number(&start, &end).or_else(|| Change::paint(&start, &end))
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
    changes: &mut HashMap<NodeId, Change>,
) {
    let Some(start) = start else { return };
    let Some((scalar, from, to)) = endpoints(arena, start, end) else {
        return;
    };
    if tween_binding(arena, bindings, scalar).is_some()
        && let (Some(a), Some(b)) = (arena.last_primary_ref(start), arena.last_primary_ref(end))
        && a.context()
            .and_then(|context| context.read().key.clone())
            .zip(b.context().and_then(|context| context.read().key.clone()))
            .is_some_and(|(a, b)| a.ptr_eq(&b))
    {
        return;
    }
    let change = match name {
        "fill" | "stroke" | "font-color" => Change::paint(&from, &to),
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
        "width" | "height" | "stroke-width" | "stroke-dash" | "border-radius" | "font-size" => from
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
                    })
                }
            }),
        _ => None,
    };
    if let Some(change) = change {
        changes.insert(scalar, change);
    }
}

struct Change {
    start: String,
    end: String,
    value: Value,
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
    Gradient(Gradient, Gradient),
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
        })
    }

    fn paint(start: &str, end: &str) -> Option<Self> {
        if start.trim().contains("-gradient(") || end.trim().contains("-gradient(") {
            let from = Gradient::parse(start)?;
            let to = Gradient::parse(end)?;
            return from.compatible(&to).then(|| Self {
                start: start.into(),
                end: end.into(),
                value: Value::Gradient(from, to),
            });
        }
        if !super::style_colors::valid_color(start) || !super::style_colors::valid_color(end) {
            return None;
        }
        let from = rgba(start)?;
        let to = rgba(end)?;
        (from != to && from[3] == 255 && to[3] == 255).then(|| Self {
            start: start.into(),
            end: end.into(),
            value: Value::Color(from, to),
        })
    }

    fn numeric_offset(&self, fraction: f64, sample: &str) -> f64 {
        let Value::Number {
            from,
            to,
            unit: "",
            precision: Some(_),
        } = self.value
        else {
            return 0.0;
        };
        if fraction == 0.0 || fraction == 1.0 {
            return 0.0;
        }
        let exact = go_fmadd(fraction, to, (1.0 - fraction) * from);
        exact - sample.parse::<f64>().expect("finite sampled number")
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
            Value::Gradient(ref from, ref to) => to.sample(from, fraction),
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
    stops: Vec<([u8; 4], f64)>,
}

impl Gradient {
    fn parse(css: &str) -> Option<Self> {
        let (kind, direction, stops) = super::style_colors::gradient_parts(css.trim())?;
        let mut previous = 0.0f64;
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
                    super::style_colors::parse_gradient_position(position)?.min(1.0)
                };
                previous = previous.max(offset);
                Some((rgba(color)?, previous))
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
            || self.stops == other.stops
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
        (x - (g - e)).abs() < 1e-12
            && (y - (h - f)).abs() < 1e-12
            && go_fmadd(y, b - f, x * (a - e)).abs() < 1e-12
    }

    fn sample(&self, previous: &Self, fraction: f64) -> String {
        use std::fmt::Write as _;
        let mut result = format!("{}-gradient(", self.kind);
        if !self.direction.is_empty() {
            write!(result, "{}, ", self.direction).unwrap();
        }
        for (index, (&(from, a), &(to, b))) in previous.stops.iter().zip(&self.stops).enumerate() {
            if index > 0 {
                result.push_str(", ");
            }
            let offset = go_fmadd(b - a, fraction, a) * 100.0;
            write!(
                result,
                "{} {}%",
                mix_color(from, to, fraction),
                general_15(offset)
            )
            .unwrap();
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
