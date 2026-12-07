// SPDX-License-Identifier: MPL-2.0
//! D2 d2cli/mcp_render.go. Reuses the CLI's native layout and SVG bundler.
use super::super as cli;
use super::super::{RenderOptions, layout_compiled_graph};
use super::{Server, failure, input, plural, quote, status, text};
use base64::Engine as _;
use d2_rs_core::{CancellationToken, ast::Shared, theme};
use d2_rs_language::{compiler, parse_key};
use d2_rs_layout::EngineKind;
use d2_rs_raster::{FrameOptions, Nrgba};
use d2_rs_scenebuild::{
    self as scene, ImageResolveError, ImageResolver, ImageResource, RasterImageResolver,
};
use d2_rs_target::Diagram;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

const PREVIEW_BYTES: usize = 2 << 20;
const MAX_TEXT_CELLS: usize = 1 << 20;

pub(super) fn render(server: &Server, args: &Value) -> Value {
    let theme_id = integer(&args["theme"]);
    if let Some(id) = theme_id
        && theme::find(id).is_none()
    {
        return failure(format!(
            "unknown theme {id}; call guide with topic \"reference\" for the list"
        ));
    }
    let target = args["target"].as_str().unwrap_or_default();
    if !target.is_empty() && !valid_target(target) {
        return failure(format!("invalid target {}", quote(target)));
    }
    let source = match input::resolve(&server.files, args) {
        Ok(source) => source,
        Err(error) => return failure(error),
    };
    let compiled = input::parse_source(&source)
        .and_then(|ast| input::compile(&server.files, Shared::new(ast)));
    let (compiled, root) = match compiled {
        Ok(compiled) => compiled,
        Err(error) => return error.response("render", status(false)),
    };
    // compileForRender calls d2lib.Compile without CheckSourceWarnings, so the
    // compiler logs its source warnings to stderr as the CLI compile does.
    cli::emit_source_warnings(&compiled, false, true, false);
    draw(server, args, &source, &compiled, root, target, theme_id).unwrap_or_else(failure)
}

fn draw(
    server: &Server,
    args: &Value,
    source: &input::Source,
    compiled: &compiler::Compiler,
    root: d2_rs_core::ir::NodeId,
    target: &str,
    theme_id: Option<i64>,
) -> Result<Value, String> {
    let config = cli::source_config_from_compiled(compiled, root)?.unwrap_or_default();
    let format = args["format"].as_str().unwrap_or("png");
    let layout = args["layout"]
        .as_str()
        .or(config.layout_engine.as_deref())
        .unwrap_or("dagre");
    let engine = EngineKind::from_str(layout).map_err(|_| cli::layout_not_found(layout))?;
    let engine = if format == "txt" && engine == EngineKind::Dagre {
        EngineKind::Elk
    } else {
        engine
    };
    let target_name = if target.is_empty() { "root" } else { target };
    let selected = compiler::resolve_board_target(compiled, root, target).ok();
    let board_targets = compiler::board_target_labels(compiled, root);
    let checkpoint = compiled.variable_expansion_usage().1;
    let folder = match selected {
        Some(board) => {
            !compiler::board_is_renderable(compiled, board).map_err(|error| error.to_string())?
        }
        None => false,
    };
    compiled.restore_variable_expansion_used(checkpoint);
    let boards = board_targets
        .into_iter()
        .filter(|(_, board)| Some(*board) != selected || folder)
        .take(50)
        .map(|(name, _)| name)
        .collect::<Vec<_>>();
    let board = match selected {
        Some(board) if !folder => board,
        _ => {
            let names = if boards.is_empty() {
                "(none)".to_owned()
            } else {
                boards.join(", ")
            };
            let error = if folder {
                "has no shapes of its own"
            } else {
                "not found"
            };
            return Err(format!(
                "board {} {error}. Boards: {names}",
                quote(target_name)
            ));
        }
    };
    let sketch = args["sketch"].as_bool().or(config.sketch).unwrap_or(false);
    let (target_root_label, include_config_in_hash) =
        cli::target_metadata_for_board(compiled, root, board);
    let options = RenderOptions {
        theme_id: theme_id.or(config.theme_id).or(Some(0)),
        dark_theme_id: config.dark_theme_id,
        theme_overrides: config.theme_overrides.clone(),
        dark_theme_overrides: config.dark_theme_overrides.clone(),
        pad: config.pad.unwrap_or(100) as f64,
        center: config.center.unwrap_or(false),
        target_root_label,
        include_config_in_hash,
        ..Default::default()
    };
    let rules = options
        .theme_id
        .and_then(theme::palette)
        .map(|theme| theme.special_rules);
    let caps_lock = rules.is_some_and(|rules| rules.caps_lock);
    let mono = rules.is_some_and(|rules| rules.mono);
    let measurer = cli::load_graph_measurer_with_mode(&cli::FontPaths::default(), sketch)?;
    let lower = |board| -> Result<_, String> {
        let (mut graph, labels, styles) = match measurer.as_ref() {
            Some(measurer) => compiler::lower_render_graph_with_measurer(
                compiled, board, measurer, caps_lock, mono,
            ),
            None => compiler::lower_render_graph_with_measurer(
                compiled,
                board,
                &cli::FallbackGraphMeasurer,
                caps_lock,
                mono,
            ),
        }
        .map_err(|error| error.to_string())?;
        graph.target_theme_id = options.theme_id;
        if engine == EngineKind::Tala {
            graph.tala_seed_data = config.tala_seeds().transpose();
        }
        Ok((graph, labels, styles))
    };
    let (mut graph, labels, styles) = lower(board)?;
    let layout_options = d2_rs_tala::LayoutOptions {
        seeds: cli::DEFAULT_SEEDS.to_vec(),
        ..Default::default()
    };
    // mcp_render.go compileForRender sets LayoutReuse, so d2lib compileBoard
    // (d2.go:225-248) replays the geometry of the board a scenario or step
    // follows when their layout inputs are equal. supportsLayoutReuse reads
    // CompileOptions.Layout, the unchanged argument or config spelling.
    let replayed = match matches!(layout, "dagre" | "elk")
        .then(|| d2_rs_layout::layout_reuse::LayoutSignature::of(&graph, layout))
        .flatten()
    {
        Some(signature) => {
            // Replay is transitive along equal signatures: the board takes
            // the fresh layout of the earliest board in that run.
            let targets = compiler::board_targets(compiled, root);
            let checkpoint = compiled.variable_expansion_usage().1;
            let mut source = None;
            let mut current = board;
            while let Some(previous) = cli::board_continuity::predecessor_target(&targets, current)
                .and_then(|target| compiler::resolve_board_target(compiled, root, &target).ok())
            {
                let Ok(lowered) = lower(previous) else {
                    break;
                };
                if d2_rs_layout::layout_reuse::LayoutSignature::of(&lowered.0, layout).as_ref()
                    != Some(&signature)
                {
                    break;
                }
                source = Some(lowered.0);
                current = previous;
            }
            compiled.restore_variable_expansion_used(checkpoint);
            match source {
                Some(mut source_graph) => {
                    let source = layout_compiled_graph(
                        &mut source_graph,
                        &engine,
                        &Default::default(),
                        &layout_options,
                        None,
                    )?;
                    d2_rs_layout::layout_reuse::replay(&source_graph, &source, &graph)
                }
                None => None,
            }
        }
        None => None,
    };
    let result = layout_compiled_graph(
        &mut graph,
        &engine,
        &Default::default(),
        &layout_options,
        replayed,
    )?;
    cli::layout_features::check(engine.as_str(), &graph)?;
    // compileInput feeds the compiled d2-config back into the root
    // diagram's Config, which enters its hash.
    let source_config = if include_config_in_hash {
        d2_rs_render::SourceRenderConfig {
            animate_progress: config.animate_progress,
            animate_progress_color: config.animate_progress_color.unwrap_or_default(),
            animate_interval: config.animate_interval,
            animate_duration: config.animate_duration,
            scale: config.scale,
            force_appendix: config.force_appendix,
        }
    } else {
        Default::default()
    };
    let target_json = d2_rs_render::target_diagram_json_with_source_config(
        &graph,
        &result,
        &labels,
        &styles,
        &options,
        sketch,
        source_config.clone(),
    )?;
    let diagram: Diagram =
        serde_json::from_slice(&target_json).map_err(|error| error.to_string())?;

    let mut info = status(true);
    let (shapes, connections) = (diagram.shapes().len(), diagram.connections().len());
    info["format"] = json!(format);
    info["board"] = json!(target_name);
    info["layout"] = json!(engine.as_str());
    info["shapes"] = json!(shapes);
    info["connections"] = json!(connections);
    info["boards"] = json!(boards);
    let mut summary = format!(
        "Rendered board {} with layout {engine}: {}, {}.",
        quote(target_name),
        plural(shapes, "shape"),
        plural(connections, "connection")
    );

    let source_args = [format!("--path={}", source.path)];
    let _files = cli::LocalFilesScope::with_policy(server.files.clone());
    // d2cli/mcp_render.go: includeAppendix is ResolveForceAppendix.
    let include_appendix = config.force_appendix == Some(true);
    let svg = |appendix,
               image_size: Option<&d2_rs_render::SvgImageSize<'_>>|
     -> Result<Vec<u8>, String> {
        let svg = d2_rs_render::render_d2svg_with_image_size(
            &graph,
            &result,
            &labels,
            &styles,
            &options,
            sketch,
            source_config.clone(),
            image_size,
        )?;
        let svg = if appendix {
            d2_rs_render::d2svg_append_appendix_with_source_config(
                &graph,
                &result,
                &labels,
                &styles,
                &options,
                sketch,
                source_config.clone(),
                &svg,
            )?
        } else {
            svg
        };
        Ok(cli::finalize_svg_output(svg, false, false))
    };
    let mut warnings = Vec::new();
    let mut preview = None;
    let mut png_images = None;
    let drawing = match format {
        "txt" => {
            let target = d2_rs_render::target::TargetDiagram::decode_json(&target_json)
                .map_err(|error| error.to_string())?
                .ok_or("null target diagram")?;
            text(d2_rs_export::ascii_target::render_with_cell_limit(
                &target,
                "extended",
                MAX_TEXT_CELLS,
            )?)
        }
        "png" => {
            let max_dimension = integer(&args["max_dimension"])
                .unwrap_or(1568)
                .clamp(256, 4096);
            let mut png = png(
                &diagram,
                &options,
                sketch,
                &server.files,
                &source_args,
                max_dimension,
            )?;
            info["width"] = json!(png.width);
            info["height"] = json!(png.height);
            info["image_width"] = json!(png.image_width);
            info["image_height"] = json!(png.image_height);
            warnings.append(&mut png.warnings);
            png_images = Some(png.images);
            let _ = write!(
                summary,
                " Image {}x{} px.",
                png.image_width, png.image_height
            );
            json!({"type":"image","data":base64::engine::general_purpose::STANDARD.encode(png.bytes),"mimeType":"image/png"})
        }
        "svg" => {
            let (svg, errors) =
                cli::imgbundler_cli::render_and_bundle(&source_args, true, |image_size| {
                    svg(include_appendix, Some(image_size))
                })?;
            if !errors.is_empty() {
                // BundleWithResolver's error is already "failed to bundle images:".
                // Go prefixes one "could not bundle images:".
                warnings.push(format!(
                    "could not bundle images: {}",
                    cli::report_asset_failures(&errors)
                ));
            }
            let svg = String::from_utf8(svg).map_err(|error| error.to_string())?;
            let drawing = text(&svg);
            if server.ui && svg.len() <= PREVIEW_BYTES {
                preview = Some(svg);
            }
            drawing
        }
        _ => unreachable!("format schema allows txt, png and svg"),
    };

    if server.ui && format != "svg" {
        let bundled = svg(format == "png" || include_appendix, None).and_then(|svg| {
            if svg.len() > PREVIEW_BYTES {
                return Ok(None);
            }
            if let Some(images) = &png_images {
                let snapshot = images.snapshot.lock().unwrap();
                return cli::imgbundler_cli::raster_preview_with_limit(
                    &svg,
                    PREVIEW_BYTES,
                    |source| match snapshot.images.get(source) {
                        Some(Some(image)) => Ok((image.mime_type.as_str(), image.data.as_ref())),
                        Some(None) => {
                            Ok(("image/svg+xml", scene::UNAVAILABLE_IMAGE_SVG.as_bytes()))
                        }
                        None => Err(format!(
                            "preview image {source:?} was not resolved by the native scene"
                        )),
                    },
                );
            }
            // mcpViewerPreview: a fresh bundle resolver feeds the same
            // base64 raster-preview embedding as the PNG path.
            cli::imgbundler_cli::resolved_preview_with_limit(&source_args, &svg, PREVIEW_BYTES)
        });
        match bundled {
            Ok(Some(svg)) => preview = Some(String::from_utf8_lossy(&svg).into_owned()),
            Ok(None) => {}
            Err(error) => {
                warnings.push(format!("could not create the inline SVG preview: {error}"))
            }
        }
    }
    if !boards.is_empty() {
        let _ = write!(summary, "\nOther boards: {}", boards.join(", "));
    }
    for warning in &warnings {
        let _ = write!(summary, "\nWarning: {warning}");
    }
    info["warnings"] = json!(warnings);
    if source.inline {
        let encoded = d2_rs_lib::urlenc::encode_bytes(&source.bytes);
        let url = format!("https://play.d2lang.com/?script={encoded}");
        if url.len() <= 8192 {
            let _ = write!(summary, "\nPlayground: {url}");
            info["playground_url"] = json!(url);
        }
    }
    let mut result = json!({"content":[drawing, text(summary)],"structuredContent":info});
    if let Some(svg) = preview {
        result["_meta"] = json!({"com.d2lang/svg":svg});
    }
    Ok(result)
}

fn integer(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        let n = value.as_f64()?;
        (n >= i64::MIN as f64 && n < -(i64::MIN as f64) && n.fract() == 0.).then_some(n as i64)
    })
}

fn valid_target(target: &str) -> bool {
    parse_key(target.as_bytes()).is_ok_and(|key| {
        // The shared parser on the integrated base accepts an incomplete
        // key after its last segment. Keep the MCP boundary strict.
        let remainder = target
            .get(key.range.end.byte as usize..)
            .unwrap_or_default();
        !remainder.trim_start_matches([' ', '\t']).starts_with('.')
    })
}

#[derive(Debug)]
struct ToolImages {
    resolver: RasterImageResolver,
    cancellation: Option<CancellationToken>,
    snapshot: Mutex<ImageSnapshot>,
}

#[derive(Debug, Default)]
struct ImageSnapshot {
    images: BTreeMap<String, Option<ImageResource>>,
    missing: Vec<String>,
}

impl ImageResolver for ToolImages {
    fn resolve(&self, source: &str) -> Result<Option<ImageResource>, ImageResolveError> {
        match self
            .resolver
            .resolve_with_context(source, self.cancellation.as_ref())
        {
            Ok(image) => {
                self.snapshot
                    .lock()
                    .unwrap()
                    .images
                    .insert(source.into(), Some(image.resource.clone()));
                Ok(Some(image.resource))
            }
            Err(error) => {
                if error.unavailable {
                    let mut snapshot = self.snapshot.lock().unwrap();
                    if snapshot.images.insert(source.into(), None).is_none() {
                        snapshot.missing.push(error.to_string());
                    }
                }
                Err(error)
            }
        }
    }
}

struct Png {
    bytes: Vec<u8>,
    width: i64,
    height: i64,
    image_width: usize,
    image_height: usize,
    warnings: Vec<String>,
    images: Arc<ToolImages>,
}

fn png(
    diagram: &Diagram,
    options: &RenderOptions,
    sketch: bool,
    files: &scene::ImageLocalFiles,
    source_args: &[String],
    max_dimension: i64,
) -> Result<Png, String> {
    let base = cli::raster_asset::resolver_base(source_args);
    let resolver = RasterImageResolver::new(
        &base,
        scene::ImageAssetLimits {
            max_fetched_bytes: 32 << 20,
            max_encoded_bytes: 32 << 20,
            max_decompressed_bytes: 32 << 20,
            max_svg_bytes: 256 << 10,
            max_decoded_width: 32768,
            max_decoded_height: 32768,
            max_decoded_pixels: 64 << 20,
            max_assets: 4032,
            max_cumulative_encoded_bytes: 448 << 20,
            max_cumulative_decoded_bytes: 512 << 20,
        },
        Arc::new(files.clone()),
    )
    .map_err(|error| error.to_string())?
    .with_owned_http_client(Box::new(scene::NativeImageHttpClient::default()));
    let images = Arc::new(ToolImages {
        resolver,
        cancellation: cli::watch::active_cancellation_token(),
        snapshot: Mutex::new(ImageSnapshot::default()),
    });
    let assets = scene::AssetOptions {
        resolver_impl: Some(images.clone()),
        svg_import_limits: scene::SvgImportLimits {
            max_decoded_raster_bytes: 1 << 20,
            max_bytes: 256 << 10,
            max_depth: 32,
            max_elements: 2048,
            max_attributes: 4096,
            max_attribute_bytes: 256 << 10,
            max_path_commands: 16384,
            max_transform_functions: 512,
            max_use_depth: 8,
            max_resources: 512,
        },
        svg_import_budget: scene::SvgImportBudget {
            max_source_bytes: 1 << 20,
            max_elements: 4096,
            max_attributes: 8192,
            max_attribute_bytes: 1 << 20,
            max_path_commands: 65536,
            max_transform_functions: 2048,
            max_declared_resources: 1024,
            max_expanded_use_instances: 1024,
        },
        ..Default::default()
    };
    let font_resolver = scene::BundledFallbackResolver::new(
        None,
        scene::BundledFallbackLimits {
            max_requested_runes: 100_000,
            max_bundled_bytes: 8 << 20,
            max_resolved_bytes: 136 << 20,
        },
    )?;
    let overrides = options
        .theme_overrides
        .iter()
        .map(|(key, value)| (key.to_ascii_lowercase(), value))
        .collect::<std::collections::BTreeMap<_, _>>();
    let theme_overrides =
        serde_json::from_value(json!(overrides)).map_err(|error| error.to_string())?;
    let scene = scene::build(
        diagram,
        &scene::Options {
            pad: Some(options.pad as i64),
            scale: Some(1.0),
            center: Some(options.center),
            theme_id: options.theme_id,
            theme_overrides,
            max_nodes: 1_000_000,
            max_path_commands: 10_000_000,
            sketch,
            sketch_budget: scene::SketchBudget {
                max_operation_sets: 1_000_000,
                max_operations: 10_000_000,
                max_path_commands: 10_000_000,
            },
            link_budget: scene::LinkBudget {
                max_regions: 4096,
                max_string_bytes: 1 << 20,
            },
            appendix: true,
            assets: Some(assets),
            fonts: Some(scene::FontFallbackOptions {
                resolver_impl: Some(Arc::new(font_resolver)),
                max_assets: 64,
                max_bytes: 64 << 20,
                max_runes_per_text: 100_000,
                max_total_runes: 10_000_000,
                max_coverage_checks: 50_000_000,
                max_font_faces_per_text: 64,
                max_shaping_runs: 100_000,
                max_shaped_glyphs: 10_000_000,
                ..Default::default()
            }),
        },
    )
    .map_err(|error| error.to_string())?;
    let (width, height) = (
        scene.logical_width.ceil() as i64,
        scene.logical_height.ceil() as i64,
    );
    let longest = scene.logical_width.max(scene.logical_height);
    let mut scale = (max_dimension as f64 / longest).min(2.);
    if scale * longest > max_dimension as f64 {
        scale = scale.next_down();
    }
    let frame = d2_rs_raster::render(
        &scene,
        &FrameOptions {
            scale,
            background: Some(Nrgba {
                r: 255,
                g: 255,
                b: 255,
                a: 255,
            }),
            max_width: max_dimension,
            max_height: max_dimension,
            max_pixels: 64 << 20,
            max_nodes: 1_000_000,
            max_depth: 1024,
            max_path_commands: 10_000_000,
            max_text_runes_per_run: 100_000,
            max_font_faces_per_text: 64,
            max_text_coverage_checks: 10_000_000,
            max_text_shaping_runs: 100_000,
            max_animation_tracks: 1_000_000,
            max_animation_keyframes: 10_000_000,
            max_assets: 4096,
            max_asset_bytes: 512 << 20,
            max_decoded_asset_bytes: 512 << 20,
            max_import_depth: 1024,
            max_offscreen_bytes: 512 << 20,
            max_even_odd_clip_work: 250_000_000,
            max_scanline_work: 4_000_000_000,
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())?;
    let bytes = d2_rs_export::encode_png_frame(&frame).map_err(|error| error.to_string())?;
    let mut warnings = Vec::new();
    {
        let snapshot = images.snapshot.lock().unwrap();
        if let Some(first) = snapshot.missing.first() {
            warnings.push(format!(
                "could not bundle {}: {first}",
                plural(snapshot.missing.len(), "image")
            ));
        }
    }
    let min_font = diagram
        .shapes()
        .iter()
        .map(|shape| &shape.text)
        .chain(
            diagram
                .connections()
                .iter()
                .map(|connection| &connection.text),
        )
        .filter_map(|text| (!text.label.is_empty() && text.font_size > 0).then_some(text.font_size))
        .min();
    if let Some(size) = min_font
        && size as f64 * scale < 9.0
    {
        let pixels = (size as f64 * scale).round() as i64;
        let mut warning = format!(
            "smallest text is about {pixels} px tall in this image and may be unreadable. Split the diagram into layers"
        );
        let suggested = ((width.max(height) as f64 * 10. / size as f64).ceil() as i64).min(4096);
        if suggested > max_dimension {
            let _ = write!(warning, ", or pass max_dimension {suggested}");
        }
        warning.push('.');
        warnings.push(warning);
    }
    Ok(Png {
        bytes,
        width,
        height,
        image_width: frame.width(),
        image_height: frame.height(),
        warnings,
        images,
    })
}
