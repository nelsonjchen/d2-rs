// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Shape-aware container fitting and label overflow.
//!
//! Minimum bounds account for nonrectangular content regions, fixed axes,
//! external decorations, padding, and D2 shape modifiers.

use super::*;

impl ArenaGraph {
    /// layoutgraph/node.go735–742 and nodeshape/shape.go129–181 accept the
    /// canonical, case-sensitive shape-library name. An unknown name leaves
    /// both the current shape and its live box untouched.
    pub(super) fn set_node_shape_type(&mut self, node: NodeId, type_name: &str) -> bool {
        let shape = match type_name {
            "" => ShapeKind::Rectangle,
            "Square" => ShapeKind::Square,
            "RealSquare" => ShapeKind::RealSquare,
            "Parallelogram" => ShapeKind::Parallelogram,
            "Document" => ShapeKind::Document,
            "Cylinder" => ShapeKind::Cylinder,
            "Queue" => ShapeKind::Queue,
            "Page" => ShapeKind::Page,
            "Package" => ShapeKind::Package,
            "Step" => ShapeKind::Step,
            "Callout" => ShapeKind::Callout,
            "StoredData" => ShapeKind::StoredData,
            "Person" => ShapeKind::Person,
            "C4Person" => ShapeKind::C4Person,
            "Diamond" => ShapeKind::Diamond,
            "Oval" => ShapeKind::Oval,
            "Circle" => ShapeKind::Circle,
            "Hexagon" => ShapeKind::Hexagon,
            "Cloud" => ShapeKind::Cloud,
            "Table" => ShapeKind::SqlTable,
            "Class" => ShapeKind::Class,
            "Text" => ShapeKind::Text,
            "Code" => ShapeKind::Code,
            "Image" => ShapeKind::Image,
            _ => return false,
        };
        self.nodes[node.0 as usize].shape = shape;
        true
    }

    /// layoutgraph/node.go745–747 reports the current shape-library name.
    pub(super) fn node_shape_type(&self, node: NodeId) -> &'static str {
        match self.nodes[node.0 as usize].shape {
            // lib/shape.NewShape's default has Square geometry but retains
            // the empty Type string used by layoutgraph.NewNode.
            ShapeKind::Rectangle => "",
            ShapeKind::Square => "Square",
            ShapeKind::RealSquare => "RealSquare",
            ShapeKind::Parallelogram => "Parallelogram",
            ShapeKind::Document => "Document",
            ShapeKind::Cylinder => "Cylinder",
            ShapeKind::Queue => "Queue",
            ShapeKind::Page => "Page",
            ShapeKind::Package => "Package",
            ShapeKind::Step => "Step",
            ShapeKind::Callout => "Callout",
            ShapeKind::StoredData => "StoredData",
            ShapeKind::Person => "Person",
            ShapeKind::C4Person => "C4Person",
            ShapeKind::Diamond => "Diamond",
            ShapeKind::Oval => "Oval",
            ShapeKind::Circle => "Circle",
            ShapeKind::Hexagon => "Hexagon",
            ShapeKind::Cloud => "Cloud",
            ShapeKind::SqlTable => "Table",
            ShapeKind::Class => "Class",
            ShapeKind::Text => "Text",
            ShapeKind::Code => "Code",
            ShapeKind::Image => "Image",
        }
    }

    /// Materialize a row-constrained grid by assigning each child, in
    /// declaration order, to the currently shortest row. The requested row
    /// count is a ceiling over the square-root rank count. This is the
    /// recovered `grid-even` behavior: the first oversized child occupies one
    /// row while smaller following children accumulate in the other row.
    pub(super) fn fit_row_only_grid(&mut self, container: NodeId, children: &[NodeId]) -> bool {
        let container_node = &self.nodes[container.0 as usize];
        let Some(row_count) = container_node.grid_rows else {
            return false;
        };
        let children_set = children.iter().copied().collect::<BTreeSet<_>>();
        let mut direction_scope = Some(container);
        let direction = loop {
            if let Some(direction) = self.directions.get(&direction_scope) {
                break *direction;
            }
            direction_scope =
                direction_scope.and_then(|node| self.nodes[node.0 as usize].container);
        };
        let has_internal_edges = self
            .member_edges()
            .any(|edge| children_set.contains(&edge.from) && children_set.contains(&edge.to));
        if row_count == 0
            || container_node.grid_columns.is_some()
            || container_node.label_aware_grid
            || container_node.packed_grid
            || children.is_empty()
            // Graph.placeNodes still optimizes edge-bearing children before
            // BinPack when a one-row declaration conflicts with the requested
            // vertical graph direction. A horizontal requested direction,
            // as in grid_nested_simple_edges, already agrees with the row.
            || (row_count == 1
                && has_internal_edges
                && matches!(direction, Direction::Down | Direction::Up))
        {
            return false;
        }
        let square_rank_count = (children.len() as f64).sqrt().ceil() as usize;
        let row_count = row_count.min(square_rank_count).min(children.len()).max(1);
        let mut rows = vec![Vec::<NodeId>::new(); row_count];
        let mut row_widths = vec![0.0_f64; row_count];
        for child in children.iter().copied() {
            let row = row_widths
                .iter()
                .enumerate()
                .min_by(|(left_index, left), (right_index, right)| {
                    left.total_cmp(right)
                        .then_with(|| left_index.cmp(right_index))
                })
                .map(|(index, _)| index)
                .unwrap_or(0);
            if !rows[row].is_empty() {
                row_widths[row] += crate::NODE_GAP;
            }
            row_widths[row] += self.nodes[child.0 as usize].rect.size.width;
            rows[row].push(child);
        }

        let container_position = self.position(container).unwrap_or_default();
        let insets = self.nodes[container.0 as usize].content_insets;
        let mut content_height = 0.0;
        for (row_index, row) in rows.iter().enumerate() {
            let row_height = row
                .iter()
                .map(|child| self.nodes[child.0 as usize].rect.size.height)
                .fold(0.0, f64::max);
            let mut x = 0.0;
            for child in row.iter().copied() {
                self.move_node_abs_with_children(
                    child,
                    Point {
                        x: container_position.x + insets.left + x,
                        y: container_position.y + insets.top + content_height,
                    },
                );
                x += self.nodes[child.0 as usize].rect.size.width + crate::NODE_GAP;
            }
            content_height += row_height;
            if row_index + 1 < rows.len() {
                content_height += crate::NODE_GAP;
            }
        }

        let content_width = row_widths.into_iter().fold(0.0_f64, f64::max);
        let size = &mut self.nodes[container.0 as usize].rect.size;
        size.width = size
            .width
            .max((content_width + insets.left + insets.right).ceil());
        size.height = size
            .height
            .max((content_height + insets.top + insets.bottom).ceil());
        true
    }

    /// Translation of recovered `Graph.getContainerPadding(container, false)`.
    /// The release derives asymmetric spacing from an inside container label
    /// before applying the circle scale and the shape/icon/explicit minima.
    pub(super) fn shape_fit_padding(&self, container: NodeId) -> Insets {
        self.shape_fit_padding_with_children(container, false)
    }

    /// Recovered `Graph.getContainerPadding`.
    ///
    /// `consider_children` adds the largest child margin on each side before
    /// the circle scale and promotes the ordinary shape floor to 74 when a
    /// movable child icon needs room.
    /// The single-child tail of v0.10.0 `Graph.containerPadding`: a centered
    /// authored title reserves room above its only child, and an authored
    /// frame size can narrow the ordinary gutters around an isolated tile.
    fn reserve_single_child_spacing(&self, container: NodeId, spacing: &mut Insets) {
        let rectangular = |shape: ShapeKind| {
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
        };
        let node = &self.nodes[container.0 as usize];
        let only_child = self
            .containers
            .with_header_entry(&Some(container), |children| {
                children
                    .filter(|children| children.len() == 1)
                    .and_then(|children| children.get(0))
                    .flatten()
            });
        let Some(child) = only_child.map(|child| &self.nodes[child.0 as usize]) else {
            return;
        };
        if rectangular(node.shape)
            && !node.has_icon
            && node.label_position_fixed
            && node.label_position == LabelPosition::InsideMiddleCenter
            && let Some(title) = node.label_size
            && rectangular(child.shape)
            && !child.is_container
            && child.fixed_top_left.is_none()
            && !child.has_icon
            && !child.is_3d
            && !child.is_multiple
            && (child.label_size.is_none()
                || !Self::label_position_is_outside(child.label_position))
        {
            let has_siblings = self
                .containers
                .with_header_entry(&node.container, |siblings| {
                    siblings.is_some_and(|siblings| siblings.len() > 1)
                });
            // reserveCenteredTitle
            let fitted = Self::shape_dimensions_to_fit_node(node, child.rect.size, *spacing);
            let title_top_left = Point {
                x: (fitted.width - title.width) / 2.0,
                y: (fitted.height - title.height) / 2.0,
            };
            let overlaps = title_top_left.x < spacing.left + child.rect.size.width
                && spacing.left < title_top_left.x + title.width
                && title_top_left.y < spacing.top + child.rect.size.height
                && spacing.top < title_top_left.y + title.height;
            if overlaps {
                let below_title = (title_top_left.y + title.height + 5.0).ceil();
                if has_siblings && fitted.height - below_title - child.rect.size.height >= 5.0 {
                    spacing.top = below_title;
                    spacing.bottom = fitted.height - below_title - child.rect.size.height;
                } else {
                    spacing.top = (child.rect.size.height + spacing.bottom + title.height + 10.0)
                        .max(below_title);
                }
            }
        }
        if node.desired_width.is_none() && node.desired_height.is_none() {
            return;
        }
        // fitAuthoredGutters
        let label_inside = |position: LabelPosition| {
            !Self::label_position_is_outside(position) && !label_position_is_border(position)
        };
        if !rectangular(node.shape)
            || matches!(node.shape, ShapeKind::Circle | ShapeKind::RealSquare)
            || node.has_icon
            || !node.edges.is_empty()
            || !node.nears.is_empty()
            || (node.label_size.is_some() && !Self::label_position_is_outside(node.label_position))
        {
            return;
        }
        if !rectangular(child.shape)
            || child.is_container
            || child.fixed_top_left.is_some()
            || child.has_icon
            || child.is_multiple
            || child.is_3d
            || !child.edges.is_empty()
            || !child.nears.is_empty()
        {
            return;
        }
        if let Some(label) = child.label_size
            && (!label_inside(child.label_position)
                || label.width > child.rect.size.width
                || label.height > child.rect.size.height)
        {
            return;
        }
        if let Some(width) = node.desired_width {
            let gap = 20.0_f64.max(((width - child.rect.size.width) / 2.0).floor());
            spacing.left = spacing.left.min(gap);
            spacing.right = spacing.right.min(gap);
        }
        if let Some(height) = node.desired_height {
            let gap = 20.0_f64.max(((height - child.rect.size.height) / 2.0).floor());
            spacing.top = spacing.top.min(gap);
            spacing.bottom = spacing.bottom.min(gap);
        }
    }

    pub(super) fn shape_fit_padding_with_children(
        &self,
        container: NodeId,
        consider_children: bool,
    ) -> Insets {
        let node = &self.nodes[container.0 as usize];
        let explicit = if node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || self.bin_pack_shape_geometry_is_in_insets(container)
        {
            Insets {
                top: if node.content_insets.top == 60.0 {
                    0.0
                } else {
                    node.content_insets.top
                },
                right: if node.content_insets.right == 60.0 {
                    0.0
                } else {
                    node.content_insets.right
                },
                bottom: if node.content_insets.bottom == 60.0 {
                    0.0
                } else {
                    node.content_insets.bottom
                },
                left: if node.content_insets.left == 60.0 {
                    0.0
                } else {
                    node.content_insets.left
                },
            }
        } else {
            node.node_padding
        };
        let mut padding_floor = if node.shape == ShapeKind::Circle {
            15.0
        } else {
            60.0
        };
        if node.has_icon
            && node.shape != ShapeKind::Image
            && !(node.icon_position_fixed
                && node
                    .icon_position
                    .is_some_and(Self::label_position_is_outside))
        {
            padding_floor = 74.0;
        }
        let mut spacing = Insets::uniform(60.0);
        let label_is_outside = Self::label_position_is_outside(node.label_position);
        if let Some(label) = node.label_size.filter(|_| !label_is_outside) {
            let label_width = label.width + 10.0;
            let label_height = label.height + 10.0;
            match node.label_position {
                LabelPosition::InsideTopLeft
                | LabelPosition::InsideTopCenter
                | LabelPosition::InsideTopRight => {
                    spacing.top = spacing.top.max(label_height);
                }
                LabelPosition::InsideBottomLeft
                | LabelPosition::InsideBottomCenter
                | LabelPosition::InsideBottomRight => {
                    spacing.bottom = spacing.bottom.max(label_height);
                }
                LabelPosition::InsideMiddleLeft => {
                    spacing.left = spacing.left.max(label_width);
                }
                LabelPosition::InsideMiddleRight => {
                    spacing.right = spacing.right.max(label_width);
                }
                _ => {}
            }
            // Recovered getContainerPadding compares the label's minimum
            // dimensions with the node's current Box. Container fitting and
            // wrapChildren both mutate that same box; an earlier declared
            // size is not consulted on either call.
            let padding_box = node.rect.size;
            let min_width = spacing.left + label_width + spacing.right;
            if min_width > padding_box.width {
                let extra = ((min_width - padding_box.width) * 0.5).ceil();
                spacing.left = spacing.left.max(extra);
                spacing.right = spacing.right.max(extra);
            }
            let min_height = spacing.top + label_height + spacing.bottom;
            if min_height > padding_box.height {
                let extra = ((min_height - padding_box.height) * 0.5).ceil();
                spacing.top = spacing.top.max(extra);
                spacing.bottom = spacing.bottom.max(extra);
            }
        }
        if consider_children {
            let mut child_margin = Insets::uniform(0.0);
            let mut child_has_icon = false;
            for child in self
                .containers
                .get(&Some(container))
                .into_iter()
                .flatten()
                .map(|child| &self.nodes[child.0 as usize])
            {
                child_margin.top = child_margin.top.max(child.layout_margins.top);
                child_margin.right = child_margin.right.max(child.layout_margins.right);
                child_margin.bottom = child_margin.bottom.max(child.layout_margins.bottom);
                child_margin.left = child_margin.left.max(child.layout_margins.left);
                child_has_icon |= child.has_icon
                    && child.icon_position.is_none()
                    && child.shape != ShapeKind::Image;
            }
            spacing.top = spacing.top.max(explicit.top + child_margin.top);
            spacing.right = spacing.right.max(explicit.right + child_margin.right);
            spacing.bottom = spacing.bottom.max(explicit.bottom + child_margin.bottom);
            spacing.left = spacing.left.max(explicit.left + child_margin.left);
            if child_has_icon {
                padding_floor = 74.0;
            }
        }
        if node.shape == ShapeKind::Circle {
            spacing.top *= 0.25;
            spacing.right *= 0.25;
            spacing.bottom *= 0.25;
            spacing.left *= 0.25;
        }
        spacing.top = spacing.top.max(explicit.top).max(padding_floor);
        spacing.right = spacing.right.max(explicit.right).max(padding_floor);
        spacing.bottom = spacing.bottom.max(explicit.bottom).max(padding_floor);
        spacing.left = spacing.left.max(explicit.left).max(padding_floor);
        self.reserve_single_child_spacing(container, &mut spacing);
        if crate::internal::trace_env_enabled("TALA_TRACE_PADDING_ALL") {
            eprintln!(
                "PADDING_ALL_RUST id={} shape={:?} size={:?} label={:?} position={:?} content_insets={:?} node_padding={:?} explicit={:?} spacing={:?} consider_children={}",
                node.external_id,
                node.shape,
                node.rect.size,
                node.label_size,
                node.label_position,
                node.content_insets,
                node.node_padding,
                explicit,
                spacing,
                consider_children,
            );
        }
        if crate::internal::trace_env_enabled("TALA_TRACE_PADDING")
            && matches!(
                node.label_position,
                LabelPosition::InsideMiddleLeft | LabelPosition::InsideMiddleRight
            )
        {
            eprintln!(
                "PADDING_RUST id={} label_pos={:?} size={:?} label={:?} spacing={:?} explicit={:?}",
                node.tala_id,
                node.label_position,
                node.rect.size,
                node.label_size,
                spacing,
                explicit
            );
        }
        spacing
    }

    pub(super) fn label_position_is_outside(position: LabelPosition) -> bool {
        matches!(
            position,
            LabelPosition::OutsideTopLeft
                | LabelPosition::OutsideTopCenter
                | LabelPosition::OutsideTopRight
                | LabelPosition::OutsideLeftTop
                | LabelPosition::OutsideLeftMiddle
                | LabelPosition::OutsideLeftBottom
                | LabelPosition::OutsideRightTop
                | LabelPosition::OutsideRightMiddle
                | LabelPosition::OutsideRightBottom
                | LabelPosition::OutsideBottomLeft
                | LabelPosition::OutsideBottomCenter
                | LabelPosition::OutsideBottomRight
        )
    }

    pub(super) fn outside_side_alignment(
        position: LabelPosition,
    ) -> Option<(ExternalSide, crate::ExternalAlignment)> {
        use crate::ExternalAlignment::{Center, End, Start};
        Some(match position {
            LabelPosition::OutsideTopLeft => (ExternalSide::Top, Start),
            LabelPosition::OutsideTopCenter => (ExternalSide::Top, Center),
            LabelPosition::OutsideTopRight => (ExternalSide::Top, End),
            LabelPosition::OutsideLeftTop => (ExternalSide::Left, Start),
            LabelPosition::OutsideLeftMiddle => (ExternalSide::Left, Center),
            LabelPosition::OutsideLeftBottom => (ExternalSide::Left, End),
            LabelPosition::OutsideRightTop => (ExternalSide::Right, Start),
            LabelPosition::OutsideRightMiddle => (ExternalSide::Right, Center),
            LabelPosition::OutsideRightBottom => (ExternalSide::Right, End),
            LabelPosition::OutsideBottomLeft => (ExternalSide::Bottom, Start),
            LabelPosition::OutsideBottomCenter => (ExternalSide::Bottom, Center),
            LabelPosition::OutsideBottomRight => (ExternalSide::Bottom, End),
            _ => return None,
        })
    }

    /// Rust translation of the release's
    /// `Node.fitToBoundingBox -> Shape.GetDimensionsToFit` boundary. The
    /// formulas are the shape-library operations called by pristine ARM64;
    /// desired dimensions remain per-axis minima.
    pub(super) fn bin_pack_shape_geometry_is_in_insets(&self, container: NodeId) -> bool {
        let node = &self.nodes[container.0 as usize];
        match node.shape {
            // The D2 adapter's ordinary cylinder carrier already reserves
            // two top arcs and one bottom arc around the sixty-unit padding.
            ShapeKind::Cylinder => {
                node.content_insets.top >= 108.0 && node.content_insets.bottom >= 84.0
            }
            // Ordinary package inputs carry the tab plus their top label in
            // the top inset. Icon-bearing packages use a uniform icon inset
            // and still require the shape-library fit below.
            ShapeKind::Package => node.content_insets.top > node.content_insets.bottom,
            _ => false,
        }
    }

    /// Node.expandForLabels reserves a centered label's overhang when its
    /// child touches either horizontal boundary of the fitted graph.
    pub(super) fn expand_for_child_labels<'a>(
        top_left: &mut Point,
        bottom_right: &mut Point,
        frame: Option<&ArenaNode>,
        children: impl IntoIterator<Item = &'a ArenaNode>,
    ) {
        let children = children.into_iter().collect::<Vec<_>>();
        let wide_automatic =
            frame.is_some_and(|frame| frame.needs_automatic_caption_room(children.iter().copied()));
        for child in children {
            let (Some(position), Some(label)) = (child.position, child.label_size) else {
                continue;
            };
            let right = position.x + child.rect.size.width;
            if (position.x == top_left.x || right == bottom_right.x)
                && child.needs_centered_label_width(wide_automatic)
            {
                let overhang = child.rect.size.width / 2.0 - label.width / 2.0;
                top_left.x = top_left.x.min((position.x + overhang).floor());
                bottom_right.x = bottom_right.x.max((right - overhang).ceil());
            }
        }
    }

    pub(super) fn bin_pack_shape_dimensions_to_fit(
        &self,
        container: NodeId,
        content: Size,
        padding: Insets,
    ) -> Size {
        // Exact constants/formulas from the D2 shape module pinned by the
        // recovered TALA release.
        let node = &self.nodes[container.0 as usize];
        if node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || self.bin_pack_shape_geometry_is_in_insets(container)
        {
            return self.shape_dimensions_to_fit(container, content, padding);
        }
        let padding_x = padding.left + padding.right;
        let padding_y = padding.top + padding.bottom;
        let mut width = content.width;
        let mut height = content.height;
        // Node.fitToBoundingBox consults the current label position. Labels
        // chosen outside by TALA need not have an external-label input record.
        let label_is_inside = !Self::label_position_is_outside(node.label_position);
        if label_is_inside && let Some(label) = node.label_size {
            if node.desired_width.is_none() {
                width = width.max(label.width - padding_x + 20.0);
            }
            if node.desired_height.is_none() {
                height = height.max(label.height - padding_y + 20.0);
            }
        }
        let fitted = match node.shape {
            ShapeKind::Parallelogram => Size {
                width: (width + padding_x + 2.0 * 26.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Document => Size {
                width: (width + padding_x).ceil(),
                height: ((height + padding_y) * 18.925 / 14.0).ceil(),
            },
            ShapeKind::Cylinder => Size {
                width: (width + padding_x).ceil(),
                height: (height + padding_y + 3.0 * 24.0).ceil(),
            },
            ShapeKind::Page => {
                const CORNER_WIDTH: f64 = 20.8164;
                const CORNER_HEIGHT: f64 = 20.348;
                let mut fitted_width = width + padding_x;
                let mut fitted_height = height + padding_y;
                if fitted_height < 3.0 * CORNER_HEIGHT {
                    fitted_width += CORNER_WIDTH;
                }
                fitted_width = fitted_width.max(2.0 * CORNER_WIDTH);
                fitted_height = fitted_height.max(CORNER_HEIGHT);
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::Package => {
                let inner_height = height + padding_y;
                let top_height = (inner_height * 0.2 / (1.0 - 0.2)).min(55.0);
                Size {
                    width: (width + padding_x).ceil(),
                    height: (inner_height + top_height).ceil(),
                }
            }
            ShapeKind::Step => Size {
                width: (width + padding_x + 2.0 * 35.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Callout => {
                let base_height = height + padding_y;
                Size {
                    width: (width + padding_x).ceil(),
                    height: if base_height < 45.0 {
                        (2.0 * base_height).ceil()
                    } else {
                        (base_height + 45.0).ceil()
                    },
                }
            }
            ShapeKind::StoredData => Size {
                width: (width + padding_x + 2.0 * 15.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Person => {
                const SHOULDER_FACTOR: f64 = 20.2 / 68.3;
                const ASPECT_RATIO_LIMIT: f64 = 1.5;
                let base_width = width + padding_x;
                let shoulder_width = base_width * SHOULDER_FACTOR / (1.0 - 2.0 * SHOULDER_FACTOR);
                let mut fitted_width = base_width + 2.0 * shoulder_width;
                let mut fitted_height = height + padding_y;
                if fitted_width > ASPECT_RATIO_LIMIT * fitted_height {
                    fitted_height = (fitted_width / ASPECT_RATIO_LIMIT).round();
                } else if fitted_height > ASPECT_RATIO_LIMIT * fitted_width {
                    fitted_width = (fitted_height / ASPECT_RATIO_LIMIT).round();
                }
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::C4Person => {
                const ASPECT_RATIO_LIMIT: f64 = 1.5;
                let mut fitted_width = (width + padding_x) / 0.9;
                let body_top = fitted_width * 0.22 * (1.0 + 0.8);
                let mut fitted_height = height + padding_y + body_top + fitted_width * 0.06;
                fitted_height = fitted_height.max(fitted_width * 0.95);
                if fitted_width > ASPECT_RATIO_LIMIT * fitted_height {
                    fitted_height = (fitted_width / ASPECT_RATIO_LIMIT).round();
                } else if fitted_height > ASPECT_RATIO_LIMIT * fitted_width {
                    fitted_width = (fitted_height / ASPECT_RATIO_LIMIT).round();
                }
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::Hexagon => Size {
                width: (1.5 * (width + padding_x)).ceil(),
                height: (1.5 * (height + padding_y)).ceil(),
            },
            _ => return self.shape_dimensions_to_fit(container, content, padding),
        };
        Size {
            width: node
                .desired_width
                .map_or(fitted.width, |desired| fitted.width.max(desired)),
            height: node
                .desired_height
                .map_or(fitted.height, |desired| fitted.height.max(desired)),
        }
    }

    pub(super) fn shape_dimensions_to_fit(
        &self,
        container: NodeId,
        content: Size,
        padding: Insets,
    ) -> Size {
        let node = &self.nodes[container.0 as usize];
        Self::shape_dimensions_to_fit_node(node, content, padding)
    }

    /// Shape-library `GetDimensionsToFit` for a projected node retained
    /// outside the active arena. TALA's induced graphs keep the same `*Node`
    /// in both `Graph.Nodes` and `Graph.Containers`; the Rust projection must
    /// therefore use the identical shape operation for either ownership path.
    pub(super) fn shape_dimensions_to_fit_node(
        node: &ArenaNode,
        content: Size,
        padding: Insets,
    ) -> Size {
        let padding_x = padding.left + padding.right;
        let padding_y = padding.top + padding.bottom;
        let mut width = content.width;
        let mut height = content.height;
        // Node.fitToBoundingBox consults the current label position. Labels
        // chosen outside by TALA need not have an external-label input record.
        let label_is_inside = !Self::label_position_is_outside(node.label_position);
        if label_is_inside && let Some(label) = node.label_size {
            if node.desired_width.is_none() {
                width = width.max(label.width - padding_x + 20.0);
            }
            if node.desired_height.is_none() {
                height = height.max(label.height - padding_y + 20.0);
            }
        }

        let mut fitted = match node.shape {
            ShapeKind::Circle => {
                let diameter =
                    (std::f64::consts::SQRT_2 * (width + padding_x).max(height + padding_y)).ceil();
                Size {
                    width: diameter,
                    height: diameter,
                }
            }
            ShapeKind::RealSquare => {
                let side = (width + padding_x).max(height + padding_y).ceil();
                Size {
                    width: side,
                    height: side,
                }
            }
            ShapeKind::Oval => {
                // The release dependency deliberately narrows atan2 to f32
                // before applying the ellipse fit.
                let theta = f64::from((height.atan2(width)) as f32);
                let mut fitted_width =
                    (std::f64::consts::SQRT_2 * (width + padding_x * theta.cos())).ceil();
                let mut fitted_height =
                    (std::f64::consts::SQRT_2 * (height + padding_y * theta.sin())).ceil();
                if fitted_width > 3.0 * fitted_height {
                    fitted_height = (fitted_width / 3.0).round();
                } else if fitted_height > 3.0 * fitted_width {
                    fitted_width = (fitted_height / 3.0).round();
                }
                Size {
                    width: fitted_width,
                    height: fitted_height,
                }
            }
            ShapeKind::Diamond => Size {
                width: (2.0 * (width + padding_x)).ceil(),
                height: (2.0 * (height + padding_y)).ceil(),
            },
            ShapeKind::Parallelogram => Size {
                width: (width + padding_x + 2.0 * 26.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Document => Size {
                width: (width + padding_x).ceil(),
                height: ((height + padding_y) * 18.925 / 14.0).ceil(),
            },
            ShapeKind::Page => {
                const CORNER_WIDTH: f64 = 20.8164;
                const CORNER_HEIGHT: f64 = 20.348;
                let mut fitted_width = width + padding_x;
                let mut fitted_height = height + padding_y;
                if fitted_height < 3.0 * CORNER_HEIGHT {
                    fitted_width += CORNER_WIDTH;
                }
                fitted_width = fitted_width.max(2.0 * CORNER_WIDTH);
                fitted_height = fitted_height.max(CORNER_HEIGHT);
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::Package => {
                let inner_height = height + padding_y;
                let top_height = (inner_height * 0.2 / (1.0 - 0.2)).min(55.0);
                Size {
                    width: (width + padding_x).ceil(),
                    height: (inner_height + top_height).ceil(),
                }
            }
            ShapeKind::Step => Size {
                width: (width + padding_x + 2.0 * 35.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Callout => {
                let base_height = height + padding_y;
                Size {
                    width: (width + padding_x).ceil(),
                    height: if base_height < 45.0 {
                        (2.0 * base_height).ceil()
                    } else {
                        (base_height + 45.0).ceil()
                    },
                }
            }
            ShapeKind::StoredData => Size {
                width: (width + padding_x + 2.0 * 15.0).ceil(),
                height: (height + padding_y).ceil(),
            },
            ShapeKind::Person => {
                const SHOULDER_FACTOR: f64 = 20.2 / 68.3;
                const ASPECT_RATIO_LIMIT: f64 = 1.5;
                let base_width = width + padding_x;
                let shoulder_width = base_width * SHOULDER_FACTOR / (1.0 - 2.0 * SHOULDER_FACTOR);
                let mut fitted_width = base_width + 2.0 * shoulder_width;
                let mut fitted_height = height + padding_y;
                if fitted_width > ASPECT_RATIO_LIMIT * fitted_height {
                    fitted_height = (fitted_width / ASPECT_RATIO_LIMIT).round();
                } else if fitted_height > ASPECT_RATIO_LIMIT * fitted_width {
                    fitted_width = (fitted_height / ASPECT_RATIO_LIMIT).round();
                }
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::C4Person => {
                const ASPECT_RATIO_LIMIT: f64 = 1.5;
                let mut fitted_width = (width + padding_x) / 0.9;
                let body_top = fitted_width * 0.22 * (1.0 + 0.8);
                let mut fitted_height = height + padding_y + body_top + fitted_width * 0.06;
                fitted_height = fitted_height.max(fitted_width * 0.95);
                if fitted_width > ASPECT_RATIO_LIMIT * fitted_height {
                    fitted_height = (fitted_width / ASPECT_RATIO_LIMIT).round();
                } else if fitted_height > ASPECT_RATIO_LIMIT * fitted_width {
                    fitted_width = (fitted_height / ASPECT_RATIO_LIMIT).round();
                }
                Size {
                    width: fitted_width.ceil(),
                    height: fitted_height.ceil(),
                }
            }
            ShapeKind::Hexagon => Size {
                // shapeHexagon.GetDimensionsToFit scales the padded inner
                // box by 1.5 in each axis.  Keeping this in the shared
                // refit path matters for nested hexagon containers: using
                // the rectangular fallback shrinks the vessel until its
                // child touches the boundary and causes AlignAxes to reject
                // otherwise valid candidates.
                width: (1.5 * (width + padding_x)).ceil(),
                height: (1.5 * (height + padding_y)).ceil(),
            },
            ShapeKind::Queue => {
                // `shapeQueue.GetDimensionsToFit`: the content begins after
                // one 24-unit arc and ends before the queue's two right arcs.
                Size {
                    width: (width + padding_x + 3.0 * 24.0).ceil(),
                    height: (height + padding_y).ceil(),
                }
            }
            ShapeKind::Cylinder => Size {
                // The shape library reserves two top arcs and one bottom arc
                // around the content box whenever a cylinder is refit by
                // wrapChildren. Keep this path identical to
                // shapeCylinder.GetDimensionsToFit; the bin-pack variant
                // already uses the same 3 * defaultArcDepth term.
                width: (width + padding_x).ceil(),
                height: (height + padding_y + 3.0 * 24.0).ceil(),
            },
            ShapeKind::Cloud => {
                const WIDE_WIDTH: f64 = 0.819;
                const WIDE_HEIGHT: f64 = 0.548;
                const TALL_WIDTH: f64 = 0.549;
                const TALL_HEIGHT: f64 = 0.820;
                const SQUARE_SIDE: f64 = 0.663;
                // Go evaluates the untyped constant exactly (lib/shape CLOUD_WIDE_ASPECT_BOUNDARY).
                const WIDE_BOUNDARY: f64 = f64::from_bits(0x3ff3f4c9cf6a82ce);
                const TALL_BOUNDARY: f64 = (1.0 + TALL_WIDTH / TALL_HEIGHT) / 2.0;
                let padded_width = width + padding_x;
                let padded_height = height + padding_y;
                let aspect_ratio = padded_width / padded_height;
                if aspect_ratio > WIDE_BOUNDARY {
                    Size {
                        width: (padded_width / WIDE_WIDTH).ceil(),
                        height: (padded_height / WIDE_HEIGHT).ceil(),
                    }
                } else if aspect_ratio < TALL_BOUNDARY {
                    Size {
                        width: (padded_width / TALL_WIDTH).ceil(),
                        height: (padded_height / TALL_HEIGHT).ceil(),
                    }
                } else {
                    Size {
                        width: (padded_width / SQUARE_SIDE).ceil(),
                        height: (padded_height / SQUARE_SIDE).ceil(),
                    }
                }
            }
            _ => Size {
                width: (width + padding_x).ceil(),
                height: (height + padding_y).ceil(),
            },
        };
        if let Some(desired_width) = node.desired_width {
            fitted.width = fitted.width.max(desired_width);
        }
        if let Some(desired_height) = node.desired_height {
            fitted.height = fitted.height.max(desired_height);
        }
        // layoutgraph/node.go fittedDimensions (Go a612c9933): an
        // aspect-ratio-1 shape takes the larger side after the authored
        // minimums are applied.
        if matches!(node.shape, ShapeKind::Circle | ShapeKind::RealSquare) {
            let side = fitted.width.max(fitted.height);
            fitted = Size {
                width: side,
                height: side,
            };
        }
        fitted
    }

    /// Rust translation of `Node.GetInsidePlacement`. Shape placement receives
    /// the raw child bounds, while the container dimensions above may also be
    /// widened for an inside label.
    pub(super) fn bin_pack_shape_inside_placement(
        &self,
        container: NodeId,
        content: Size,
        padding: Insets,
    ) -> Point {
        let node = &self.nodes[container.0 as usize];
        if node.grid_rows.is_some()
            || node.grid_columns.is_some()
            || self.bin_pack_shape_geometry_is_in_insets(container)
        {
            return self.shape_inside_placement(container, content, padding);
        }
        let size = node.rect.size;
        let padding_x = padding.left + padding.right;
        let padding_y = padding.top + padding.bottom;
        let inner_offset = match node.shape {
            ShapeKind::Parallelogram => Point { x: 26.0, y: 0.0 },
            ShapeKind::Cylinder => Point { x: 0.0, y: 48.0 },
            ShapeKind::Package => Point {
                x: 0.0,
                y: (size.height * 0.2).min(55.0),
            },
            ShapeKind::Step => Point { x: 35.0, y: 0.0 },
            ShapeKind::StoredData => Point { x: 15.0, y: 0.0 },
            ShapeKind::Person => Point {
                x: size.width * (20.2 / 68.3),
                y: 0.0,
            },
            ShapeKind::C4Person => Point {
                x: size.width * 0.05,
                y: size.width * 0.22 * (1.0 + 0.8) + size.height * 0.03,
            },
            ShapeKind::Hexagon => Point {
                x: size.width / 6.0,
                y: size.height / 6.0,
            },
            ShapeKind::Document | ShapeKind::Page | ShapeKind::Callout => Point::default(),
            _ => return self.shape_inside_placement(container, content, padding),
        };
        Point {
            x: (inner_offset.x + padding_x / 2.0).round() - (padding_x * 0.5).round()
                + padding.left,
            y: (inner_offset.y + padding_y / 2.0).round() - (padding_y * 0.5).round() + padding.top,
        }
    }

    pub(super) fn shape_inside_placement(
        &self,
        container: NodeId,
        content: Size,
        padding: Insets,
    ) -> Point {
        Self::shape_inside_placement_at_node(
            &self.nodes[container.0 as usize],
            content,
            padding,
            Point::default(),
        )
    }

    /// Absolute `Node.GetInsidePlacement` used by `Node.wrapChildren`.
    ///
    /// The release rounds the shape's absolute inner-box coordinate before
    /// subtracting the rounded half-padding. That operation is intentionally
    /// not translation invariant at half values, especially for negative
    /// coordinates.
    pub(super) fn shape_inside_placement_absolute(
        &self,
        container: NodeId,
        content: Size,
        padding: Insets,
    ) -> Option<Point> {
        Some(Self::shape_inside_placement_at_node(
            &self.nodes[container.0 as usize],
            content,
            padding,
            self.position(container)?,
        ))
    }

    pub(super) fn shape_inside_placement_at_node(
        node: &ArenaNode,
        content: Size,
        padding: Insets,
        origin: Point,
    ) -> Point {
        let size = node.rect.size;
        let padding_x = padding.left + padding.right;
        let padding_y = padding.top + padding.bottom;
        let mut point = match node.shape {
            ShapeKind::Circle => {
                let radius = size.width / 2.0;
                let half_length = radius * std::f64::consts::SQRT_2 / 2.0;
                let inner_offset = (radius - half_length).ceil();
                let inner_width = size.width - 2.0 * inner_offset;
                let inner_height = size.height - 2.0 * inner_offset;
                let mut x = (radius - half_length + padding_x / 2.0).ceil();
                let mut y = (radius - half_length + padding_y / 2.0).ceil();
                let total_width = content.width + padding_x;
                let total_height = content.height + padding_y;
                if inner_width > total_width {
                    x += 0.5 * (inner_width - total_width);
                }
                if inner_height > total_height {
                    y += 0.5 * (inner_height - total_height);
                }
                // Go's shapeCircle returns an absolute, potentially
                // fractional point and Node.InsidePlacement rounds only
                // after adding the container origin.  Keep these local
                // offsets fractional so negative origins retain the same
                // half-way rounding behavior (for example -62.5 rounds to
                // -63 in Go).
                Point { x, y }
            }
            ShapeKind::Oval => {
                let radius_x = size.width / 2.0;
                let radius_y = size.height / 2.0;
                let theta = f64::from((radius_y.atan2(radius_x)) as f32);
                let sin = theta.sin();
                let cos = theta.cos();
                let radius = radius_x * radius_y
                    / ((radius_x * sin).powi(2) + (radius_y * cos).powi(2)).sqrt();
                // Pinned Go arm64 emits two FMSUB operations per axis
                // (shape_oval.go:69), including their NaN sign propagation.
                // Keep the source subtraction order on other architectures;
                // those compiler/CPU combinations require separate qualification.
                #[cfg(target_arch = "aarch64")]
                let point = Point {
                    x: (-cos)
                        .mul_add((-padding_x).mul_add(0.5, radius), radius_x)
                        .ceil(),
                    y: (-sin)
                        .mul_add((-padding_y).mul_add(0.5, radius), radius_y)
                        .ceil(),
                };
                #[cfg(not(target_arch = "aarch64"))]
                let point = Point {
                    x: (radius_x - cos * (radius - padding_x / 2.0)).ceil(),
                    y: (radius_y - sin * (radius - padding_y / 2.0)).ceil(),
                };
                point
            }
            ShapeKind::Diamond => Point {
                x: size.width / 4.0 + padding_x / 2.0,
                y: size.height / 4.0 + padding_y / 2.0,
            },
            ShapeKind::Queue => Point {
                // `shapeQueue.GetInnerBox` shifts the inner top-left by one
                // arc before baseShape applies the padding. The arc is
                // reduced for collapsed (small) queues just as in D2.
                x: (if size.width < 48.0 {
                    size.width * 0.5
                } else {
                    24.0
                }) + padding_x / 2.0,
                y: padding_y / 2.0,
            },
            ShapeKind::Cloud => {
                const WIDE_X: f64 = 0.085;
                const WIDE_Y: f64 = 0.409;
                const WIDE_WIDTH: f64 = 0.819;
                const WIDE_HEIGHT: f64 = 0.548;
                const TALL_X: f64 = 0.228;
                const TALL_Y: f64 = 0.179;
                const TALL_WIDTH: f64 = 0.549;
                const TALL_HEIGHT: f64 = 0.820;
                const SQUARE_X: f64 = 0.167;
                const SQUARE_Y: f64 = 0.335;
                // Go evaluates the untyped constant exactly (lib/shape CLOUD_WIDE_ASPECT_BOUNDARY).
                const WIDE_BOUNDARY: f64 = f64::from_bits(0x3ff3f4c9cf6a82ce);
                const TALL_BOUNDARY: f64 = (1.0 + TALL_WIDTH / TALL_HEIGHT) / 2.0;
                let aspect_ratio = (content.width + padding_x) / (content.height + padding_y);
                let (x, y) = if aspect_ratio > WIDE_BOUNDARY {
                    (WIDE_X, WIDE_Y)
                } else if aspect_ratio < TALL_BOUNDARY {
                    (TALL_X, TALL_Y)
                } else {
                    (SQUARE_X, SQUARE_Y)
                };
                Point {
                    x: (size.width * x + padding_x / 2.0).ceil(),
                    y: (size.height * y + padding_y / 2.0).ceil(),
                }
            }
            // All remaining shape implementations use baseShape's
            // GetInsidePlacement, which starts at GetInnerBox().TopLeft.
            // Keep these offsets in sync with shape_inner_box and D2 v0.9.0.
            ShapeKind::Parallelogram => Point {
                x: 26.0 + padding_x / 2.0,
                y: padding_y / 2.0,
            },
            ShapeKind::Cylinder => {
                let arc = if size.height < 48.0 {
                    size.height * 0.5
                } else {
                    24.0
                };
                Point {
                    x: padding_x / 2.0,
                    y: 2.0 * arc + padding_y / 2.0,
                }
            }
            ShapeKind::Package => Point {
                x: padding_x / 2.0,
                y: (size.height * 0.2).min(55.0) + padding_y / 2.0,
            },
            ShapeKind::Step => Point {
                x: 35.0 + padding_x / 2.0,
                y: padding_y / 2.0,
            },
            ShapeKind::StoredData => Point {
                x: 15.0 + padding_x / 2.0,
                y: padding_y / 2.0,
            },
            ShapeKind::Person => Point {
                x: size.width * (20.2 / 68.3) + padding_x / 2.0,
                y: padding_y / 2.0,
            },
            ShapeKind::C4Person => Point {
                x: size.width * 0.05 + padding_x / 2.0,
                y: size.width * 0.22 * (1.0 + 0.8) + size.height * 0.03 + padding_y / 2.0,
            },
            ShapeKind::Hexagon => Point {
                x: size.width / 6.0 + padding_x / 2.0,
                y: size.height / 6.0 + padding_y / 2.0,
            },
            ShapeKind::Rectangle
            | ShapeKind::Square
            | ShapeKind::RealSquare
            | ShapeKind::Document
            | ShapeKind::Page
            | ShapeKind::Callout
            | ShapeKind::SqlTable
            | ShapeKind::Class
            | ShapeKind::Text
            | ShapeKind::Code
            | ShapeKind::Image => Point {
                x: padding_x / 2.0,
                y: padding_y / 2.0,
            },
        };
        point.x = (origin.x + point.x).round() - (padding_x * 0.5).round() + padding.left;
        point.y = (origin.y + point.y).round() - (padding_y * 0.5).round() + padding.top;
        point
    }

    /// Rounded absolute translation of `Node.GetInnerBox`.
    pub(super) fn shape_inner_box(&self, container: NodeId) -> Option<Rect> {
        let node = &self.nodes[container.0 as usize];
        let origin = self.position(container)?;
        Some(Self::shape_inner_rect(node.shape, origin, node.rect.size))
    }

    /// `Shape.GetInnerBox` of a box at `origin`, rounded as
    /// [`Self::shape_inner_box`].
    pub(super) fn shape_inner_rect(shape: ShapeKind, origin: Point, size: Size) -> Rect {
        let (offset, inner_size) = match shape {
            ShapeKind::Circle => {
                let radius = size.width * 0.5;
                let half = radius * std::f64::consts::SQRT_2 * 0.5;
                let offset = (radius - half).ceil();
                (
                    Point {
                        x: offset,
                        y: offset,
                    },
                    Size {
                        width: size.width - 2.0 * offset,
                        height: size.height - 2.0 * offset,
                    },
                )
            }
            ShapeKind::Oval => {
                let radius_x = size.width * 0.5;
                let radius_y = size.height * 0.5;
                let theta = f64::from((radius_y.atan2(radius_x)) as f32);
                let sin = theta.sin();
                let cos = theta.cos();
                let radius = radius_x * radius_y
                    / ((radius_x * sin).powi(2) + (radius_y * cos).powi(2)).sqrt();
                let offset_x = (radius_x - cos * radius).ceil();
                let offset_y = (radius_y - sin * radius).ceil();
                (
                    Point {
                        x: offset_x,
                        y: offset_y,
                    },
                    Size {
                        width: size.width - 2.0 * offset_x,
                        height: size.height - 2.0 * offset_y,
                    },
                )
            }
            ShapeKind::Diamond => (
                Point {
                    x: size.width * 0.25,
                    y: size.height * 0.25,
                },
                Size {
                    width: size.width * 0.5,
                    height: size.height * 0.5,
                },
            ),
            ShapeKind::Queue => {
                let arc = if size.width < 48.0 {
                    size.width * 0.5
                } else {
                    24.0
                };
                (
                    Point { x: arc, y: 0.0 },
                    Size {
                        width: size.width - 3.0 * arc,
                        height: size.height,
                    },
                )
            }
            ShapeKind::Parallelogram => (
                Point { x: 26.0, y: 0.0 },
                Size {
                    width: size.width - 52.0,
                    height: size.height,
                },
            ),
            ShapeKind::Cylinder => {
                let arc = if size.height < 48.0 {
                    size.height * 0.5
                } else {
                    24.0
                };
                (
                    Point {
                        x: 0.0,
                        y: 2.0 * arc,
                    },
                    Size {
                        width: size.width,
                        height: size.height - 3.0 * arc,
                    },
                )
            }
            ShapeKind::Package => {
                let tab_height = (size.height * 0.2).min(55.0);
                (
                    Point {
                        x: 0.0,
                        y: tab_height,
                    },
                    Size {
                        width: size.width,
                        height: size.height - tab_height,
                    },
                )
            }
            ShapeKind::Step => (
                Point { x: 35.0, y: 0.0 },
                Size {
                    width: size.width - 70.0,
                    height: size.height,
                },
            ),
            ShapeKind::StoredData => (
                Point { x: 15.0, y: 0.0 },
                Size {
                    width: size.width - 30.0,
                    height: size.height,
                },
            ),
            ShapeKind::Hexagon => (
                Point {
                    x: size.width / 6.0,
                    y: size.height / 6.0,
                },
                Size {
                    width: size.width * 2.0 / 3.0,
                    height: size.height * 2.0 / 3.0,
                },
            ),
            ShapeKind::Cloud => {
                const WIDE_X: f64 = 0.085;
                const WIDE_Y: f64 = 0.409;
                const WIDE_WIDTH: f64 = 0.819;
                const WIDE_HEIGHT: f64 = 0.548;
                const TALL_X: f64 = 0.228;
                const TALL_Y: f64 = 0.179;
                const TALL_WIDTH: f64 = 0.549;
                const TALL_HEIGHT: f64 = 0.820;
                const SQUARE_X: f64 = 0.167;
                const SQUARE_Y: f64 = 0.335;
                const SQUARE_SIDE: f64 = 0.663;
                // Go evaluates the untyped constant exactly (lib/shape CLOUD_WIDE_ASPECT_BOUNDARY).
                const WIDE_BOUNDARY: f64 = f64::from_bits(0x3ff3f4c9cf6a82ce);
                const TALL_BOUNDARY: f64 = (1.0 + TALL_WIDTH / TALL_HEIGHT) / 2.0;
                let aspect = size.width / size.height;
                let (x, y, width, height) = if aspect > WIDE_BOUNDARY {
                    (WIDE_X, WIDE_Y, WIDE_WIDTH, WIDE_HEIGHT)
                } else if aspect < TALL_BOUNDARY {
                    (TALL_X, TALL_Y, TALL_WIDTH, TALL_HEIGHT)
                } else {
                    (SQUARE_X, SQUARE_Y, SQUARE_SIDE, SQUARE_SIDE)
                };
                (
                    Point {
                        x: (size.width * x).ceil(),
                        y: (size.height * y).ceil(),
                    },
                    Size {
                        width: size.width * width,
                        height: size.height * height,
                    },
                )
            }
            ShapeKind::Document => (
                Point::default(),
                Size {
                    width: size.width,
                    height: size.height * 14.0 / 18.925,
                },
            ),
            ShapeKind::Page => (
                Point::default(),
                Size {
                    width: if size.height < 3.0 * 20.348 {
                        size.width - 20.8164
                    } else {
                        size.width
                    },
                    height: size.height,
                },
            ),
            ShapeKind::Callout => {
                let tip_height = if size.height < 90.0 {
                    size.height * 0.5
                } else {
                    45.0
                };
                (
                    Point::default(),
                    Size {
                        width: size.width,
                        height: size.height - tip_height,
                    },
                )
            }
            ShapeKind::Person => {
                let shoulder = size.width * (20.2 / 68.3);
                (
                    Point {
                        x: shoulder,
                        y: 0.0,
                    },
                    Size {
                        width: size.width - 2.0 * shoulder,
                        height: size.height,
                    },
                )
            }
            ShapeKind::C4Person => {
                let head_radius = size.width * 0.22;
                let body_top = head_radius + head_radius * 0.8;
                let horizontal_padding = size.width * 0.05;
                let vertical_padding = size.height * 0.03;
                (
                    Point {
                        x: horizontal_padding,
                        y: body_top + vertical_padding,
                    },
                    Size {
                        width: size.width - 2.0 * horizontal_padding,
                        height: size.height - body_top - 2.0 * vertical_padding,
                    },
                )
            }
            _ => (Point::default(), size),
        };
        Rect {
            origin: Point {
                x: (origin.x + offset.x).round(),
                y: (origin.y + offset.y).round(),
            },
            size: Size {
                width: inner_size.width.round(),
                height: inner_size.height.round(),
            },
        }
    }
}

fn label_position_is_border(position: LabelPosition) -> bool {
    matches!(
        position,
        LabelPosition::BorderTopLeft
            | LabelPosition::BorderTopCenter
            | LabelPosition::BorderTopRight
            | LabelPosition::BorderLeftTop
            | LabelPosition::BorderLeftMiddle
            | LabelPosition::BorderLeftBottom
            | LabelPosition::BorderRightTop
            | LabelPosition::BorderRightMiddle
            | LabelPosition::BorderRightBottom
            | LabelPosition::BorderBottomLeft
            | LabelPosition::BorderBottomCenter
            | LabelPosition::BorderBottomRight
    )
}

#[cfg(test)]
mod shape_setter_tests {
    use super::*;

    #[test]
    fn canonical_shape_setter_is_case_sensitive_and_keeps_the_live_box() {
        let mut input = Graph::default();
        let node = input.add_node(crate::Node::new(
            "container",
            Size {
                width: 120.0,
                height: 120.0,
            },
        ));
        let mut graph = ArenaGraph::from_input(&input);
        graph.set_position(node, Point { x: -35.0, y: -45.0 });
        let rect = graph.nodes[node.0 as usize].rect;
        let position = graph.position(node);
        assert!(!graph.set_node_shape_type(node, "circle"));
        assert_eq!(graph.nodes[node.0 as usize].shape, ShapeKind::Rectangle);
        assert_eq!(graph.node_shape_type(node), "");
        assert!(graph.set_node_shape_type(node, "Circle"));
        assert_eq!(graph.node_shape_type(node), "Circle");
        assert_eq!(graph.nodes[node.0 as usize].rect, rect);
        assert_eq!(graph.position(node), position);
        assert_eq!(
            graph.shape_inside_placement_absolute(
                node,
                Size {
                    width: 10.0,
                    height: 10.0
                },
                Insets::uniform(15.0),
            ),
            Some(Point { x: 20.0, y: 10.0 }),
        );
        graph.set_position(node, Point { x: 100.0, y: 200.0 });
        assert_eq!(
            graph.shape_inside_placement_absolute(
                node,
                Size {
                    width: 10.0,
                    height: 10.0
                },
                Insets::uniform(15.0),
            ),
            Some(Point { x: 155.0, y: 255.0 }),
        );
        assert!(!graph.set_node_shape_type(node, "CIRCLE"));
        assert_eq!(graph.nodes[node.0 as usize].shape, ShapeKind::Circle);
        assert!(graph.set_node_shape_type(node, ""));
        assert_eq!(graph.node_shape_type(node), "");
        assert!(graph.set_node_shape_type(node, "Square"));
        assert_eq!(graph.node_shape_type(node), "Square");
    }
}
