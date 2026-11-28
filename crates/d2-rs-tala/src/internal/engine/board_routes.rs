//! `routeBoardPlan` trial routing (v0.10.0 `board_groups.go`): load the
//! completed layout as `translateGraph(..., loadExistingLayout=true)` does,
//! inspect it, then route the changed edges at the planned boxes with the
//! standalone router (`routing.RouteEdges`) and accept the plan only when no
//! quality metric gets worse.
use super::*;

/// A copy of the TALA input carrying a completed layout: boxes, routes and
/// the label and icon positions TALA committed.
fn existing_graph(
    input: &Graph,
    layout: &LayoutResult,
    boxes: &BTreeMap<NodeId, Rect>,
    routes: &BTreeMap<EdgeId, Vec<Point>>,
) -> Graph {
    let mut graph = input.clone();
    for (id, rect) in boxes {
        if let Some(node) = graph.nodes.get_mut(id.0 as usize) {
            node.size = rect.size;
        }
        graph.set_initial_position(*id, Some(rect.origin));
    }
    for (id, state) in &layout.node_labels {
        if let Some(node) = graph.nodes.get_mut(id.0 as usize) {
            node.label_position = state.position;
            if node.has_icon {
                node.icon_position = state.icon_position;
            }
            if state.size.is_some() {
                node.label_size = state.size;
            }
            if state.font_size.is_some() {
                node.font_size = state.font_size;
            }
        }
    }
    for (id, route) in routes {
        graph.set_edge_route(*id, route.clone());
    }
    graph
}

fn trial_pipeline(graph: &Graph) -> Option<Pipeline> {
    validation::validate_existing(graph).ok()?;
    let canonical = canonical_tala_input(graph);
    let mut pipeline = Pipeline::new(&canonical, 1, true, true);
    initialize_standalone_node_state(&mut pipeline.graph, &canonical);
    Some(pipeline)
}

fn trial_metrics(pipeline: &Pipeline) -> Option<quality::Metrics> {
    let context = gap_guard::ActiveContext::new();
    quality::inspect_owner(&pipeline.graph, OwnerGraphId(0), &context).ok()
}

/// Routes in the caller's edge orientation.
fn trial_routes(pipeline: &Pipeline, input: &Graph) -> BTreeMap<EdgeId, Vec<Point>> {
    let mut routes = pipeline
        .graph
        .member_edges()
        .map(|edge| (edge.input_id, edge.route.read().clone()))
        .collect::<BTreeMap<_, _>>();
    let mut labels = BTreeMap::new();
    restore_declared_edge_orientation(input, &mut routes, &mut labels);
    routes
}

/// Route `changed` (then, if needed, every edge) on `plan`, starting from
/// `routes`. Returns every edge's route when the plan is acceptable.
pub(crate) fn route_board_plan(
    input: &Graph,
    layout: &LayoutResult,
    plan: &BTreeMap<NodeId, Rect>,
    routes: &BTreeMap<EdgeId, Vec<Point>>,
    changed: &[EdgeId],
) -> Option<BTreeMap<EdgeId, Vec<Point>>> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        route_board_plan_impl(input, layout, plan, routes, changed)
    }))
    .ok()
    .flatten()
}

fn route_board_plan_impl(
    input: &Graph,
    layout: &LayoutResult,
    plan: &BTreeMap<NodeId, Rect>,
    routes: &BTreeMap<EdgeId, Vec<Point>>,
    changed: &[EdgeId],
) -> Option<BTreeMap<EdgeId, Vec<Point>>> {
    let current_routes = input
        .edges()
        .map(|(id, _)| Some((id, layout.routes.get(&id)?.clone())))
        .collect::<Option<BTreeMap<_, _>>>()?;
    let baseline_graph = existing_graph(input, layout, &layout.boxes, &current_routes);
    let baseline = trial_metrics(&trial_pipeline(&baseline_graph)?)?;
    let trial_graph = existing_graph(input, layout, plan, routes);
    let mut pipeline = trial_pipeline(&trial_graph)?;
    let all = input.edges().map(|(id, _)| id).collect::<Vec<_>>();
    let acceptable = |pipeline: &Pipeline| {
        let routes = trial_routes(pipeline, input);
        for (id, edge) in input.edges() {
            let (Some(route), Some(source), Some(target)) = (
                routes.get(&id),
                plan.get(&edge.source),
                plan.get(&edge.target),
            ) else {
                return false;
            };
            if route.len() < 2
                || !crate::board_continuity::board_port_touches(*source, route[0])
                || !crate::board_continuity::board_port_touches(*target, route[route.len() - 1])
            {
                return false;
            }
        }
        trial_metrics(pipeline).is_some_and(|m| {
            m.node_overlaps <= baseline.node_overlaps
                && m.route_obstructions <= baseline.route_obstructions
                && m.text_occlusions <= baseline.text_occlusions
                && m.interior_crossings <= baseline.interior_crossings
                && m.crossings <= baseline.crossings
                && m.route_length <= baseline.route_length * 1.6 + 1.0
        })
    };
    let route = |pipeline: &mut Pipeline, edges: &[EdgeId]| {
        routing::route_existing_owner(&mut pipeline.graph, edges, 1, None).is_ok()
    };
    if !changed.is_empty() && !route(&mut pipeline, changed) {
        return None;
    }
    if !acceptable(&pipeline)
        && (changed.len() == all.len() || !route(&mut pipeline, &all) || !acceptable(&pipeline))
    {
        return None;
    }
    let mut routes = trial_routes(&pipeline, input);
    for route in routes.values_mut() {
        if route
            .iter()
            .any(|p| p.x.abs() > 30_000.0 || p.y.abs() > 30_000.0)
        {
            return None;
        }
        // buildEdgePatch: a zero-length polyline leg has no geometry.
        route.dedup();
        if route.len() < 2 {
            return None;
        }
    }
    Some(routes)
}
