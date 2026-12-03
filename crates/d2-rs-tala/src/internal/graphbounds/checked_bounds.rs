// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.
//! graphbounds/bounds.go and the initial packing bounds/score callers.
use super::binpack_traversal::PackingNodeRef;
use super::bounds::external_label_position;
use super::*;

/// A source final Finish can return both a value and an error. Earlier failures
/// use the default (nil corners/point or zero score), as their caller specifies.
#[derive(Debug)]
pub(super) struct BoundsFailure<T> {
    pub(super) value: T,
    pub(super) error: limits::Error,
}
impl<T: Default> From<limits::Error> for BoundsFailure<T> {
    fn from(error: limits::Error) -> Self {
        Self {
            value: T::default(),
            error,
        }
    }
}
type BoundsResult = Result<(Point, Point), BoundsFailure<(Option<Point>, Option<Point>)>>;

/// Like Go's BodyExtrema, reuse measured body edges across one peer set.
/// Keep the extrema of each visited prefix so a cached scan still charges
/// exactly through its first disqualifying peer.
#[derive(Default)]
struct PackingPeerExtrema {
    prefixes: Vec<[f64; 4]>,
}

fn body_edges(position: Point, size: Size) -> [f64; 4] {
    // Negate the right and bottom so each disqualification is a strict
    // less-than comparison. Ties and NaNs do not disqualify a peer.
    [
        position.x,
        position.y,
        -(position.x + size.width),
        -(position.y + size.height),
    ]
}

impl PackingPeerExtrema {
    fn is_extreme(
        &mut self,
        graph: &ArenaGraph,
        peers: &[Option<PackingNodeRef>],
        side: usize,
        edge: f64,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<bool, limits::Error> {
        let known = self.prefixes.len();
        if self.prefixes.last().is_some_and(|edges| edges[side] < edge) {
            let first = self.prefixes.partition_point(|edges| edges[side] >= edge);
            guard.steps(first + 1)?;
            return Ok(false);
        }
        if known != 0 {
            guard.steps(known)?;
        }
        let mut edges = self.prefixes.last().copied().unwrap_or([f64::INFINITY; 4]);
        for &peer in &peers[known..] {
            guard.step()?;
            let peer =
                peer.expect("runtime error: invalid memory address or nil pointer dereference");
            if let (Some(position), size, _) = graph.packing_bounds_geometry(peer) {
                // The current node may be in the peer set. Its body edges
                // equal its query edges when polls cannot change geometry.
                for (minimum, coordinate) in edges.iter_mut().zip(body_edges(position, size)) {
                    if coordinate < *minimum {
                        *minimum = coordinate;
                    }
                }
            }
            self.prefixes.push(edges);
            if edges[side] < edge {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

impl ArenaGraph {
    #[inline]
    pub(super) fn packing_bounds_geometry(
        &self,
        node: PackingNodeRef,
    ) -> (Option<Point>, Size, Option<&ArenaNode>) {
        match node {
            PackingNodeRef::Node(n) => (
                self.position(n),
                self.nodes[n.0 as usize].rect.size,
                Some(&self.nodes[n.0 as usize]),
            ),
            PackingNodeRef::Cluster(i) => {
                let group = &self.clusters[i];
                if !self.packing_group_active(true, i) {
                    return (
                        self.serialized_vessel_positions_by_tala
                            .get(&group.vessel_tala_id)
                            .copied(),
                        self.serialized_vessel_sizes_by_tala
                            .get(&group.vessel_tala_id)
                            .copied()
                            .unwrap_or_default(),
                        None,
                    );
                }
                (
                    group
                        .members
                        .first()
                        .and_then(|&n| self.active_node_position(n)),
                    self.cluster_vessel_size(i),
                    None,
                )
            }
            PackingNodeRef::Sequence(i) => {
                let group = &self.sequences[i];
                if !self.packing_group_active(false, i) {
                    return (
                        self.serialized_vessel_positions_by_tala
                            .get(&group.vessel_tala_id)
                            .copied(),
                        self.serialized_vessel_sizes_by_tala
                            .get(&group.vessel_tala_id)
                            .copied()
                            .unwrap_or_default(),
                        None,
                    );
                }
                (
                    group
                        .members
                        .first()
                        .and_then(|&n| self.active_node_position(n)),
                    self.sequence_vessel_size(i),
                    None,
                )
            }
        }
    }

    fn packing_bounds_extreme(
        &self,
        nodes: &[Option<PackingNodeRef>],
        node: PackingNodeRef,
        position: Point,
        size: Size,
        side: usize,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<bool, limits::Error> {
        for &other in nodes {
            guard.step()?;
            // Preserve the existing nil-peer failure after the guard step.
            if other == Some(node) {
                continue;
            }
            let other =
                other.expect("runtime error: invalid memory address or nil pointer dereference");
            let (Some(p), s, _) = self.packing_bounds_geometry(other) else {
                continue;
            };
            if match side {
                0 => p.x < position.x,
                1 => p.y < position.y,
                2 => p.x + s.width > position.x + size.width,
                _ => p.y + s.height > position.y + size.height,
            } {
                return Ok(false);
            }
        }
        Ok(true)
    }

    pub(super) fn packing_node_bounds_checked(
        &self,
        node: Option<PackingNodeRef>,
        all: Option<&[Option<PackingNodeRef>]>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> BoundsResult {
        self.packing_node_bounds_with_extrema(node, all, None, guard)
    }

    fn packing_node_bounds_with_extrema(
        &self,
        node: Option<PackingNodeRef>,
        all: Option<&[Option<PackingNodeRef>]>,
        mut extrema: Option<&mut PackingPeerExtrema>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> BoundsResult {
        guard.step()?;
        let unplaced = || {
            limits::Error::Invalid(
                "layout invariant violated: BinPack bounding box contains an unplaced node".into(),
            )
        };
        let node = node.ok_or_else(unplaced)?;
        let (position, size, metadata) = self.packing_bounds_geometry(node);
        let position = position.ok_or_else(unplaced)?;
        let (mut low, mut high) = if let Some(metadata) = metadata {
            Self::positioned_node_body_bounds(metadata, position, true)
        } else {
            (
                position,
                Point {
                    x: (position.x + size.width).round(),
                    y: (position.y + size.height).round(),
                },
            )
        };
        if let (Some(metadata), Some(all)) = (metadata, all) {
            if let Some(label) = Self::selected_external_label(metadata) {
                let label_point = labels::point_on_box(
                    external_label_position(label),
                    Rect {
                        origin: position,
                        size,
                    },
                    label.size,
                );
                for side in 0..4 {
                    let extends = match side {
                        0 => label_point.x < low.x,
                        1 => label_point.y < low.y,
                        2 => label_point.x + label.size.width > high.x,
                        _ => label_point.y + label.size.height > high.y,
                    };
                    if !extends {
                        continue;
                    }
                    let extreme = if let Some(extrema) = extrema.as_deref_mut() {
                        extrema.is_extreme(
                            self,
                            all,
                            side,
                            body_edges(position, size)[side],
                            guard,
                        )?
                    } else {
                        self.packing_bounds_extreme(all, node, position, size, side, guard)?
                    };
                    let padding = if extreme { 5.0 } else { 10.0 };
                    match side {
                        0 => low.x = (label_point.x - padding).floor(),
                        1 => low.y = (label_point.y - padding).floor(),
                        2 => high.x = (label_point.x + label.size.width + padding).ceil(),
                        _ => high.y = (label_point.y + label.size.height + padding).ceil(),
                    }
                }
            }
            if let PackingNodeRef::Node(id) = node
                && let Some((icon_low, icon_high)) = Self::positioned_outside_icon_bounds(
                    metadata,
                    Rect {
                        origin: position,
                        size,
                    },
                    |position| self.outside_icon_reserve(id, metadata, position),
                )
            {
                low.x = routing::channel_solver::minimum(low.x, icon_low.x);
                low.y = routing::channel_solver::minimum(low.y, icon_low.y);
                high.x = routing::channel_solver::maximum(high.x, icon_high.x);
                high.y = routing::channel_solver::maximum(high.y, icon_high.y);
            }
        }
        Ok((low, high))
    }

    pub(super) fn packing_bounds_checked(
        &self,
        nodes: &[Option<PackingNodeRef>],
        guard: &mut limits::WorkGuard<'_>,
    ) -> BoundsResult {
        if nodes.is_empty() {
            let low = Point {
                x: f64::NEG_INFINITY,
                y: f64::NEG_INFINITY,
            };
            let high = Point {
                x: f64::INFINITY,
                y: f64::INFINITY,
            };
            return guard
                .finish()
                .map(|()| (low, high))
                .map_err(|error| BoundsFailure {
                    value: (Some(low), Some(high)),
                    error,
                });
        }
        let mut low = Point {
            x: f64::INFINITY,
            y: f64::INFINITY,
        };
        let mut high = Point {
            x: f64::NEG_INFINITY,
            y: f64::NEG_INFINITY,
        };
        let reuse_extrema = nodes.len() > 1 && guard.context().polls_runtime_cancellation();
        let mut extrema = PackingPeerExtrema::default();
        for &node in nodes {
            let (a, b) = self.packing_node_bounds_with_extrema(
                node,
                Some(nodes),
                reuse_extrema.then_some(&mut extrema),
                guard,
            )?;
            low.x = routing::channel_solver::minimum(low.x, a.x);
            low.y = routing::channel_solver::minimum(low.y, a.y);
            high.x = routing::channel_solver::maximum(high.x, b.x);
            high.y = routing::channel_solver::maximum(high.y, b.y);
        }
        guard.finish()?;
        Ok((low, high))
    }

    fn packing_fixed_origin_checked(
        &self,
        nodes: &[Option<PackingNodeRef>],
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<Option<Point>, limits::Error> {
        let mut container = None;
        let mut minimum = usize::MAX;
        for &node in nodes {
            guard.step()?;
            let current = self.packing_owning_container(node.expect("nil fixed origin node"));
            if current.is_none() {
                container = None;
                break;
            }
            let mut level = 0;
            let mut seen = BTreeSet::new();
            let mut parent = current;
            while let Some(node) = parent {
                guard.step()?;
                if !seen.insert(node) {
                    return Err(limits::Error::Invalid(
                        "layout invariant violated: BinPack found a cycle in container ancestry"
                            .into(),
                    ));
                }
                level += 1;
                parent = self.packing_owning_container(node);
            }
            if level < minimum {
                minimum = level;
                container = current;
            }
        }
        for &node in nodes {
            guard.step()?;
            let node = node.expect("nil fixed origin node");
            if self.packing_owning_container(node) != container {
                continue;
            }
            let (position, _, metadata) = self.packing_bounds_geometry(node);
            if let (Some(position), Some(fixed)) =
                (position, metadata.and_then(|n| n.fixed_top_left))
            {
                return Ok(Some(Point {
                    x: position.x - fixed.x,
                    y: position.y - fixed.y,
                }));
            }
        }
        guard.finish()?;
        Ok(None)
    }

    pub(super) fn packing_fixed_bounds_checked(
        &self,
        nodes: &[Option<PackingNodeRef>],
        guard: &mut limits::WorkGuard<'_>,
    ) -> BoundsResult {
        let (mut low, high) = self
            .packing_bounds_checked(nodes, guard)
            .map_err(|failure| failure.error)?;
        if let Some(origin) = self.packing_fixed_origin_checked(nodes, guard)? {
            low = origin;
        }
        guard
            .finish()
            .map(|()| (low, high))
            .map_err(|error| BoundsFailure {
                value: (Some(low), Some(high)),
                error,
            })
    }

    pub(super) fn packing_score_checked(
        &self,
        nodes: &[Option<PackingNodeRef>],
        root: Option<NodeId>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<f64, BoundsFailure<f64>> {
        let (low, high) = self
            .packing_fixed_bounds_checked(nodes, guard)
            .map_err(|failure| failure.error)?;
        let width = high.x - low.x;
        let height = high.y - low.y;
        let penalty = root.map_or(0.0, |root| {
            let node = &self.nodes[root.0 as usize];
            match (node.desired_width, node.desired_height) {
                (Some(desired), None) if width < desired => desired - width,
                (None, Some(desired)) if height < desired => desired - height,
                _ => 0.0,
            }
        });
        // Go math.Pow handles NaN before its exponentiation path and returns
        // math.NaN()'s payload, including the infinity-minus-infinity case.
        let square = |value: f64| {
            if value.is_nan() {
                f64::from_bits(0x7ff8_0000_0000_0001)
            } else {
                value * value
            }
        };
        let score = width * height + 0.5 * square(width - height) + 0.5 * square(penalty);
        guard
            .finish()
            .map(|()| score)
            .map_err(|error| BoundsFailure {
                value: score,
                error,
            })
    }

    pub(super) fn packing_container_origin_checked(
        &self,
        nodes: &[Option<PackingNodeRef>],
        root: Option<NodeId>,
        guard: &mut limits::WorkGuard<'_>,
    ) -> Result<Point, BoundsFailure<Option<Point>>> {
        let (low, high) = self
            .packing_fixed_bounds_checked(nodes, guard)
            .map_err(|failure| failure.error)?;
        let result = if let Some(root) = root {
            if self.nodes[root.0 as usize].folded_label_min_size.is_some() {
                // The existing folded-container adapter stores its original content
                // origin in child coordinates. Bounds still perform every source check.
                low
            } else {
                self.shape_inside_placement_absolute(
                    root,
                    Size {
                        width: high.x - low.x,
                        height: high.y - low.y,
                    },
                    self.shape_fit_padding(root),
                )
                .expect("runtime error: invalid memory address or nil pointer dereference")
            }
        } else {
            low
        };
        guard
            .finish()
            .map(|()| result)
            .map_err(|error| BoundsFailure {
                value: Some(result),
                error,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct Context {
        polls: Cell<usize>,
        cancel_at: usize,
    }
    impl limits::Context for Context {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<limits::ContextError> {
            let poll = self.polls.get() + 1;
            self.polls.set(poll);
            (self.cancel_at > 0 && poll >= self.cancel_at)
                .then_some(limits::ContextError::Cancelled)
        }
    }
    fn context(cancel_at: usize) -> Context {
        Context {
            polls: Cell::new(0),
            cancel_at,
        }
    }
    fn arena(value: serde_json::Value) -> ArenaGraph {
        let input = graphjson::graphjson_to_graph(&serde_json::to_vec(&value).unwrap()).unwrap();
        let mut arena = ArenaGraph::from_input(&input);
        for i in 0..arena.nodes.len() {
            arena.nodes[i].position = input.initial_positions[i];
            arena.nodes[i].rect.origin = input.initial_positions[i].unwrap_or_default();
        }
        arena.initialize_shared_topology();
        arena
    }
    fn plain() -> ArenaGraph {
        arena(
            json!({"nodes":[{"id":1,"width":80,"height":60,"topLeft":{"x":0,"y":0},"shapeType":"Square"}],"edges":[],"containers":{"0":[1]},"clusters":{}}),
        )
    }
    fn node() -> Option<PackingNodeRef> {
        Some(PackingNodeRef::Node(NodeId(0)))
    }

    #[test]
    fn fixed_exterior_icon_clearance_uses_owning_scope_membership() {
        let size = Size {
            width: 80.0,
            height: 60.0,
        };
        let mut input = Graph::default();
        let mut tile = crate::Node::new("tile", size);
        tile.has_icon = true;
        tile.icon_position = Some(LabelPosition::OutsideRightMiddle);
        let id = input.add_node(tile);
        for with_sibling in [false, true] {
            if with_sibling {
                input.add_node(crate::Node::new("peer", size));
            }
            let mut graph = ArenaGraph::from_input(&input);
            graph.nodes[id.0 as usize].position = Some(Point::default());
            // Go OutsideIconReserve uses 32px for a solitary 80 × 60 tile
            // and 64px when a sibling exists, even if scoring the tile alone.
            let extent = if with_sibling { 64.0 } else { 32.0 };
            let expected = (
                Point {
                    x: 0.0,
                    y: (20.0_f64 - extent / 2.0).min(0.0),
                },
                Point {
                    x: size.width + 15.0 + extent,
                    y: (40.0_f64 + extent / 2.0).max(size.height),
                },
            );
            assert_eq!(
                graph.nodes[id.0 as usize].layout_margins.right,
                extent + 10.0
            );
            assert_eq!(graph.ordinary_node_bounds(&[id]), Some(expected));
            let context = context(0);
            let mut guard = limits::WorkGuard::new(Some(&context), "BinPack", 100).unwrap();
            assert_eq!(
                graph.packing_bounds_checked(&[node()], &mut guard).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn empty_bounds_keep_corners_on_final_error_but_nonempty_bounds_discard_them() {
        let graph = plain();
        for empty in [true, false] {
            let context = context(2);
            let mut guard = limits::WorkGuard::new(Some(&context), "BinPack", 100).unwrap();
            let nodes = if empty { vec![] } else { vec![node()] };
            let failure = graph
                .packing_bounds_checked(&nodes, &mut guard)
                .unwrap_err();
            assert_eq!(failure.error.to_string(), "BinPack: context canceled");
            if empty {
                assert_eq!(
                    failure.value,
                    (
                        Some(Point {
                            x: f64::NEG_INFINITY,
                            y: f64::NEG_INFINITY
                        }),
                        Some(Point {
                            x: f64::INFINITY,
                            y: f64::INFINITY
                        })
                    )
                );
                assert_eq!(guard.used(), 0);
            } else {
                assert_eq!(failure.value, (None, None));
                assert_eq!(guard.used(), 1);
            }
        }
    }

    #[test]
    fn fixed_bounds_and_callers_preserve_their_own_final_return_values() {
        let graph = plain();
        let nodes = [node()];
        let c = context(4);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
        assert_eq!(
            graph
                .packing_fixed_bounds_checked(&nodes, &mut g)
                .unwrap_err()
                .value,
            (Some(Point::default()), Some(Point { x: 80.0, y: 60.0 }))
        );
        for cancel_at in [4, 5] {
            let c = context(cancel_at);
            let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
            let failure = graph
                .packing_score_checked(&nodes, None, &mut g)
                .unwrap_err();
            assert_eq!(failure.value, if cancel_at == 4 { 0.0 } else { 5000.0 });
            assert_eq!(g.used(), 3);
            let c = context(cancel_at);
            let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
            let failure = graph
                .packing_container_origin_checked(&nodes, None, &mut g)
                .unwrap_err();
            assert_eq!(
                failure.value,
                if cancel_at == 4 {
                    None
                } else {
                    Some(Point::default())
                }
            );
            assert_eq!(g.used(), 3);
        }
    }

    #[test]
    fn decoded_desired_dimensions_remain_distinct_from_the_current_box() {
        let graph = arena(
            json!({"nodes":[{"id":1,"width":40,"height":20,"desiredWidth":75.25,"topLeft":{"x":0,"y":0},"shapeType":"Square"}],"edges":[],"containers":{"0":[1]},"clusters":{}}),
        );
        assert_eq!(
            graph.nodes[0].rect.size,
            Size {
                width: 40.0,
                height: 20.0
            }
        );
        assert_eq!(graph.nodes[0].desired_width, Some(75.25));
        assert_eq!(graph.nodes[0].desired_height, None);
        let c = context(0);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
        assert_eq!(
            graph
                .packing_score_checked(&[node()], Some(NodeId(0)), &mut g)
                .unwrap(),
            1621.28125
        );
    }

    #[test]
    fn checked_fixed_origin_reports_container_cycle_after_actual_parent_visits() {
        let mut graph = plain();
        graph.nodes[0].container = Some(NodeId(0));
        let c = context(0);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
        let failure = graph
            .packing_fixed_bounds_checked(&[node()], &mut g)
            .unwrap_err();
        assert_eq!(
            failure.error.to_string(),
            "layout invariant violated: BinPack found a cycle in container ancestry"
        );
        assert_eq!(failure.value, (None, None));
        assert_eq!(g.used(), 4);
    }

    #[test]
    fn extremity_budget_check_precedes_a_nil_peer_dereference() {
        let graph = arena(
            json!({"nodes":[{"id":1,"width":80,"height":60,"topLeft":{"x":0,"y":0},"shapeType":"Square","label":{"Text":"wide","Position":"OUTSIDE_TOP_LEFT","Width":120,"Height":30}}],"edges":[],"containers":{"0":[1]},"clusters":{}}),
        );
        let c = context(0);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 1).unwrap();
        let failure = graph
            .packing_node_bounds_checked(node(), Some(&[None]), &mut g)
            .unwrap_err();
        assert!(matches!(failure.error, limits::Error::Limit { .. }));
        assert_eq!(g.used(), 2);
        let c = context(0);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 2).unwrap();
        let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            graph.packing_node_bounds_checked(node(), Some(&[None]), &mut g)
        }))
        .unwrap_err();
        assert_eq!(
            panic
                .downcast_ref::<String>()
                .map(String::as_str)
                .or_else(|| panic.downcast_ref::<&str>().copied()),
            Some("runtime error: invalid memory address or nil pointer dereference")
        );
        assert_eq!(g.used(), 2);
    }

    #[test]
    fn cached_peer_extrema_charge_through_the_first_hit() {
        let graph = arena(json!({"nodes":[
                {"id":1,"width":80,"height":60,"topLeft":{"x":10,"y":0},"shapeType":"Square"},
                {"id":2,"width":80,"height":60,"topLeft":{"x":0,"y":0},"shapeType":"Square"}
            ],"edges":[],"containers":{"0":[1,2]},"clusters":{}}));
        let peers = [node(), Some(PackingNodeRef::Node(NodeId(1))), None];
        let mut extrema = PackingPeerExtrema::default();
        let c = context(0);

        let mut guard = limits::WorkGuard::new(Some(&c), "BinPack", 2).unwrap();
        assert!(
            !extrema
                .is_extreme(&graph, &peers, 0, 5.0, &mut guard)
                .unwrap()
        );
        assert_eq!(guard.used(), 2);

        let mut guard = limits::WorkGuard::new(Some(&c), "BinPack", 1).unwrap();
        assert!(
            !extrema
                .is_extreme(&graph, &peers, 0, 20.0, &mut guard)
                .unwrap()
        );
        assert_eq!(guard.used(), 1);

        let mut guard = limits::WorkGuard::new(Some(&c), "BinPack", 2).unwrap();
        assert!(matches!(
            extrema.is_extreme(&graph, &peers, 0, 0.0, &mut guard),
            Err(limits::Error::Limit { .. })
        ));
        assert_eq!(guard.used(), 3);

        let c = context(2);
        let mut guard = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
        guard.steps(63).unwrap();
        assert!(matches!(
            extrema.is_extreme(&graph, &peers, 0, 20.0, &mut guard),
            Err(limits::Error::Context {
                cause: limits::ContextError::Cancelled,
                ..
            })
        ));
        assert_eq!(guard.used(), 64);
    }

    #[test]
    fn empty_score_keeps_go_pow_nan_payload_and_all_finish_polls() {
        let graph = plain();
        let c = context(0);
        let mut g = limits::WorkGuard::new(Some(&c), "BinPack", 100).unwrap();
        assert_eq!(
            graph
                .packing_score_checked(&[], None, &mut g)
                .unwrap()
                .to_bits(),
            0x7ff8_0000_0000_0001
        );
        assert_eq!(g.used(), 0);
        assert_eq!(c.polls.get(), 5);
    }
}
