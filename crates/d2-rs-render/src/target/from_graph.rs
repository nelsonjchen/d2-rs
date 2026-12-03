// SPDX-License-Identifier: MPL-2.0
//! Internal source exporter handoff. Pinned d2exporter/export.go:22–76 passes
//! typed records to d2target.Diagram; JSON decoding belongs to raw-target APIs.
use super::*;

fn float(value: crate::GoFloat) -> GoFloat {
    // The old JSON boundary encoded nonfinite internal floats as null, which
    // leaves the decoder's zero-valued scalar. Public target validation remains.
    GoFloat(if value.0.is_finite() { value.0 } else { 0.0 })
}

fn url(value: crate::HashUrl) -> HashUrl {
    HashUrl {
        scheme: value.scheme,
        opaque: value.opaque,
        user: value.user.filter(|v| !v.is_null()).map(|_| UrlUser {}),
        host: value.host,
        path: value.path,
        raw_path: value.raw_path,
        omit_host: value.omit_host,
        force_query: value.force_query,
        raw_query: value.raw_query,
        fragment: value.fragment,
        raw_fragment: value.raw_fragment,
    }
}

fn text(value: SourceSqlText) -> TargetText {
    TargetText {
        label: value.label,
        font_size: value.font_size.into(),
        font_family: value.font_family,
        language: value.language,
        color: value.color,
        italic: value.italic,
        bold: value.bold,
        underline: value.underline,
        label_width: value.label_width.into(),
        label_height: value.label_height.into(),
        ..Default::default()
    }
}

fn annotation(value: crate::HashAnnotation) -> TargetAnnotation {
    TargetAnnotation {
        label: value.label,
        label_width: value.label_width,
        label_height: value.label_height,
        shape: value.shape,
        position: value.position,
        stroke: value.stroke,
        font_color: value.font_color,
        members: value.members.into(),
        cues: value.cues.into(),
        anchor: None,
        drawn: None,
    }
}

fn shape(value: crate::HashShape) -> TargetShape {
    let accents = value.target_accents.unwrap_or_default();
    TargetShape {
        id: value.id,
        shape_type: value.shape_type,
        sequence_role: value.sequence_role.to_owned(),
        classes: if value.classes.is_empty() {
            GoSlice::default()
        } else {
            value.classes.into()
        },
        motion_offset: value.motion_offset.map(|p| HashPoint {
            x: GoFloat(p.x.0),
            y: GoFloat(p.y.0),
        }),
        motion_scale: GoFloat::default(),
        motion_clip: None,
        motion_label_top_left: None,
        motion_label_box: None,
        row_reveal: None,
        outline_progress: None,
        pos: HashIntPoint {
            x: value.pos.x,
            y: value.pos.y,
        },
        width: value.width,
        height: value.height,
        opacity: float(value.opacity),
        stroke_dash: float(value.stroke_dash),
        stroke_width: value.stroke_width,
        stroke_width_offset: GoFloat::default(),
        border_radius: value.border_radius,
        fill: value.fill,
        fill_pattern: value.fill_pattern,
        sketch_fill_transition: None,
        stroke: value.stroke,
        animated: value.animated,
        shadow: value.shadow,
        three_dee: value.three_dee,
        multiple: value.multiple,
        double_border: value.double_border,
        tooltip: value.tooltip,
        link: value.link,
        pretty_link: value.pretty_link,
        icon: value.icon.map(url),
        icon_border_radius: value.icon_border_radius,
        icon_position: value.icon_position,
        image_fit: value.image_fit,
        image_position: value.image_position,
        blend: value.blend,
        fields: value.fields.map(|fields| {
            fields
                .into_iter()
                .map(|f| TargetClassField {
                    name: f.name,
                    type_text: f.type_text,
                    visibility: f.visibility,
                    underline: f.underline,
                })
                .collect::<Vec<_>>()
                .into()
        }),
        methods: value.methods.map(|methods| {
            methods
                .into_iter()
                .map(|m| TargetClassMethod {
                    name: m.name,
                    return_type: m.return_type,
                    visibility: m.visibility,
                    underline: m.underline,
                })
                .collect::<Vec<_>>()
                .into()
        }),
        columns: value.columns.map(|columns| {
            columns
                .into_iter()
                .map(|c| TargetSqlColumn {
                    name: text(c.name),
                    type_text: text(c.type_text),
                    constraint: c.constraint.map(GoSlice::from),
                    reference: c.reference,
                })
                .collect::<Vec<_>>()
                .into()
        }),
        primary_key: value
            .primary_key
            .into_iter()
            .map(|index| index as i64)
            .collect::<Vec<_>>()
            .into(),
        primary_key_label_width: value.primary_key_label_width,
        // d2exporter copies obj.ContentAspectRatio as is; a NaN or infinite
        // ratio reaches d2target render validation, which rejects it.
        // Unlike float above, keep a nonfinite ratio for validation to report.
        content_aspect_ratio: value.content_aspect_ratio.map(|ratio| GoFloat(ratio.0)),
        label: value.label,
        font_size: value.font_size,
        font_family: value.font_family,
        language: value.language,
        color: value.color,
        code_font_color: value.code_font_color,
        italic: value.italic,
        bold: value.bold,
        underline: value.underline,
        underline_progress: None,
        markdown_strike: None,
        label_width: value.label_width,
        label_height: value.label_height,
        label_fill: value.label_fill,
        label_position: value.label_position,
        tooltip_position: value.tooltip_position,
        annotation: value.annotation.map(annotation),
        leaving_annotation: None,
        z_index: value.z_index,
        level: value.level,
        primary_accent_color: accents.primary_accent_color,
        secondary_accent_color: accents.secondary_accent_color,
        neutral_accent_color: accents.neutral_accent_color,
    }
}

fn connection(value: crate::HashConnection) -> TargetConnection {
    TargetConnection {
        id: value.id,
        sequence_number: value.sequence_number,
        sequence_number_width: value.sequence_number_width,
        sequence_role: value.sequence_role.to_owned(),
        motion_clip: None,
        motion_label: None,
        motion_tip: String::new(),
        motion_dash_offset: GoFloat::default(),
        classes: if value.classes.is_empty() {
            GoSlice::default()
        } else {
            value.classes.into()
        },
        src: value.src,
        src_arrow: value.src_arrow,
        icon_shape: value.icon_shape.clone().unwrap_or_default(),
        icon_animation: value
            .icon_animation
            .clone()
            .map(|anim| super::TargetIconAnimation {
                rate: anim.rate.map(GoFloat),
                duration_ms: anim.duration_ms,
                previous_id: None,
            }),
        src_label: value.src_label.map(text),
        dst: value.dst,
        dst_arrow: value.dst_arrow,
        dst_label: value.dst_label.map(text),
        opacity: float(value.opacity),
        stroke_dash: float(value.stroke_dash),
        stroke_width: value.stroke_width,
        stroke_width_offset: GoFloat::default(),
        stroke: value.stroke,
        fill: value.fill,
        border_radius: float(value.border_radius),
        label: value.label,
        font_size: value.font_size,
        font_family: value.font_family,
        language: value.language,
        color: value.color,
        code_font_color: value.code_font_color,
        italic: value.italic,
        bold: value.bold,
        underline: value.underline,
        underline_progress: None,
        markdown_strike: None,
        label_width: value.label_width,
        label_height: value.label_height,
        label_position: value.label_position,
        label_percentage: float(value.label_percentage),
        link: value.link,
        route: Some(
            value
                .route
                .into_iter()
                .map(|p| {
                    Some(HashPoint {
                        x: float(p.x),
                        y: float(p.y),
                    })
                })
                .collect::<Vec<_>>()
                .into(),
        ),
        is_curve: value.is_curve,
        animated: value.animated,
        tooltip: value.tooltip,
        icon: value.icon.map(url),
        icon_position: value.icon_position,
        icon_border_radius: float(value.icon_border_radius),
        annotation: value.annotation.map(annotation),
        z_index: value.z_index,
        ..Default::default()
    }
}

pub(crate) fn export(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
    source_render_config: SourceRenderConfig,
) -> Result<TargetDiagram, String> {
    let legend = match graph.legend.as_ref() {
        None => None,
        Some(legend) => match legend.source_graph.as_deref() {
            Some(source) => crate::target_legend_metadata(source, options.theme_id)
                .map_err(|e| e.to_string())?
                .map(|value| serde_json::from_slice(&serde_json::to_vec(&value)?))
                .transpose()
                .map_err(|e| e.to_string())?,
            None => return Err("d2svg target export: legend without its source graph".into()),
        },
    };
    let mut explicit_default_stroke_widths = BTreeMap::new();
    let mut shapes = crate::target_node_ids(graph)
        .into_iter()
        .filter_map(|id| {
            let exported = crate::target_hash_shape(graph, result, labels, styles, id)?;
            if exported.stroke_width == 2
                && styles.get(&id).is_some_and(|s| s.stroke_width.is_some())
            {
                explicit_default_stroke_widths.insert(exported.id.clone(), true);
            }
            Some(exported)
        })
        .collect::<Vec<_>>();
    crate::append_sequence_repeats(graph, result, labels, styles, &mut shapes);
    let mut connections = graph
        .edges()
        .filter_map(|(id, _)| crate::target_hash_connection(graph, result, id))
        .collect::<Vec<_>>();
    connections.extend(crate::target_hash_lifelines(graph, result, styles));
    let mut root = crate::target_hash_root(graph, options);
    crate::finish_exported_annotations(graph, &mut shapes, &mut root);
    let shapes = shapes.into_iter().map(shape).collect::<Vec<_>>();
    let connections = connections.into_iter().map(connection).collect::<Vec<_>>();
    let root = shape(root);
    let config = if options.include_config_in_hash {
        // Config data intentionally retains encoding/json's untyped float64
        // interpretation. It is one small record, outside the bulk shape path.
        let value = crate::HashConfig::from_graph(graph, options, sketch, source_render_config);
        Some(
            serde_json::from_slice(&serde_json::to_vec(&value).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?,
        )
    } else {
        None
    };
    let (font_family, mono_font_family) = crate::target_font_families(graph, options, sketch)?;
    Ok(TargetDiagram {
        config,
        font_family: Some(font_family.into()),
        mono_font_family: Some(mono_font_family.into()),
        shapes: Some(shapes.into()),
        connections: Some(connections.into()),
        root,
        legend,
        explicit_default_stroke_widths,
        layout_continuity: graph.target_layout_continuity,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_null_floats_and_empty_slices_retain_json_semantics() {
        let mut value = crate::target_hash_root(&Graph::default(), &RenderOptions::default());
        value.opacity = crate::GoFloat(f64::NAN);
        value.stroke_dash = crate::GoFloat(-0.0);
        value.content_aspect_ratio = Some(crate::GoFloat(f64::INFINITY));
        value.fields = Some(Vec::new());
        let mut target = shape(value);
        assert_eq!(target.opacity.0.to_bits(), 0.0_f64.to_bits());
        assert_eq!(target.stroke_dash.0.to_bits(), (-0.0_f64).to_bits());
        assert!(
            target
                .content_aspect_ratio
                .is_some_and(|ratio| ratio.0 == f64::INFINITY)
        );
        // As with json.Marshal, a nonfinite ratio cannot be encoded.
        assert!(serde_json::to_value(&target).is_err());
        target.content_aspect_ratio = None;
        // Omitted classes stay nil; explicitly allocated empty members stay [].
        let json = serde_json::to_value(target).unwrap();
        assert!(json.get("classes").is_none());
        assert_eq!(json["fields"], serde_json::json!([]));
    }
}

#[cfg(test)]
mod crease_metadata_contract {
    use super::*;
    use d2_rs_core::{LayoutReport, Score, ast::Shared};
    use d2_rs_language::{
        compiler::{compile_ir, lower_graph_with_measurer_and_labels},
        parse,
    };
    #[test]
    fn authored_and_class_inherited_default_widths_survive_both_export_paths() {
        // ee46aaeba d2exporter.TestAuthoredDefaultStrokeWidth.
        let parsed = parse("width.d2",b"classes: { pen: { style.stroke-width: 2 } }\nplain\nauthored.style.stroke-width: 2\ninherited.class: pen\nwide.style.stroke-width: 5\n",None);
        assert!(parsed.error.is_none());
        let (compiler, root) = compile_ir(Shared::new(parsed.map)).unwrap();
        let (graph, labels, styles) =
            lower_graph_with_measurer_and_labels(&compiler, root, &|_: &str| Size {
                width: 100.0,
                height: 70.0,
            })
            .unwrap();
        let result = LayoutResult {
            node_motion_offsets: Default::default(),
            content_aspect_ratios: Default::default(),
            removed_edges: Default::default(),
            source_edge_storage: Default::default(),
            synthetic_root: None,
            route_curves: Default::default(),
            sequence_lifelines: vec![],
            sequence_v2: Default::default(),
            boxes: graph
                .nodes()
                .map(|(id, node)| {
                    (
                        id,
                        d2_rs_core::Rect {
                            origin: d2_rs_core::Point::default(),
                            size: node.size,
                        },
                    )
                })
                .collect(),
            routes: Default::default(),
            edge_labels: Default::default(),
            edge_label_percentage_commits: Default::default(),
            node_labels: Default::default(),
            report: LayoutReport {
                selected_seed: 0,
                selected_pass: 0,
                score: Score::default(),
                improvement_passes: 0,
                candidates: vec![],
                warnings: vec![],
            },
        };
        let opts = RenderOptions::default();
        let typed = export(
            &graph,
            &result,
            &labels,
            &styles,
            &opts,
            false,
            Default::default(),
        )
        .unwrap();
        let raw =
            crate::target_diagram_json(&graph, &result, &labels, &styles, &opts, false).unwrap();
        let decoded = TargetDiagram::decode_json(&raw).unwrap().unwrap();
        let want = BTreeMap::from([
            ("authored".to_owned(), true),
            ("inherited".to_owned(), true),
        ]);
        assert_eq!(typed.explicit_default_stroke_widths, want);
        assert_eq!(decoded.explicit_default_stroke_widths, want);
    }
}
