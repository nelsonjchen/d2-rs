// SPDX-License-Identifier: MPL-2.0
//! d2cli's raster exports from the typed scene: raster_png_output.go (PNG),
//! raster.go (GIF) and paged.go (PDF/PPTX frames and their links). Each
//! board's scene is built once, then admitted and rendered by d2-rs-raster.
use super::*;
use d2_rs_raster::FrameOptions;
use d2_rs_render::go_float::go_fmsub;
use d2_rs_scenebuild as scene;
use std::sync::Arc;

/// Resolve only the caller's acquired bytes and embedded data. Admission must
/// neither fetch an asset again nor turn an unavailable image into local I/O.
#[derive(Debug)]
struct AcquiredImages {
    data: BTreeMap<String, Vec<u8>>,
    resolver: Arc<scene::RasterImageResolver>,
}
impl scene::ImageResolver for AcquiredImages {
    fn resolve(
        &self,
        source: &str,
    ) -> Result<Option<scene::ImageResource>, scene::ImageResolveError> {
        if source.starts_with("data:") {
            return scene::ImageResolver::resolve(self.resolver.as_ref(), source);
        }
        let Some(bytes) = self.data.get(source) else {
            return Err(scene::ImageResolveError {
                unavailable: true,
                message: "image unavailable".into(),
            });
        };
        self.resolver
            .resolve_acquired(source, bytes)
            .map(|asset| Some(asset.resource))
    }
}

/// One operation retains resolver accounting and immutable resource memoization
/// across boards, matching paged.go's pagedRenderer.assets and .fonts.
pub(super) struct Resources {
    pub(super) images: Arc<scene::RasterImageResolver>,
    pub(super) fonts: Arc<scene::BundledFallbackResolver>,
    gif_images: Option<Arc<AcquiredImages>>,
}

impl Resources {
    pub(super) fn new() -> Result<Self, ExportError> {
        Self::with_fonts(None)
    }

    pub(super) fn for_gif(options: &RenderOptions) -> Result<Self, ExportError> {
        let mut resources = Self::new()?;
        resources.gif_images = Some(Arc::new(AcquiredImages {
            data: options.asset_data.clone(),
            resolver: Arc::clone(&resources.images),
        }));
        Ok(resources)
    }

    fn with_fonts(fonts: Option<Arc<scene::BundledFallbackResolver>>) -> Result<Self, ExportError> {
        let images = scene::RasterImageResolver::new(
            std::path::Path::new("."),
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
            Arc::new(scene::UnrestrictedImageFiles::new()),
        )
        .map_err(|error| ExportError::Render(error.to_string()))?;
        let fonts = match fonts {
            Some(fonts) => fonts,
            None => new_font_resolver()?,
        };
        Ok(Self {
            images: Arc::new(images),
            fonts,
            gif_images: None,
        })
    }
}

fn new_font_resolver() -> Result<Arc<scene::BundledFallbackResolver>, ExportError> {
    // d2cli.newFontFallbackOptions chains bundled fallbacks to the host
    // resolver for every raster session, including paged PDF/PPTX exports.
    // Keep this identical to the already-qualified GIF scene path.
    Ok(GifFontResources::new()?.fonts)
}

fn frame_options(scale: u32, budget: &PagedFrameBudget) -> FrameOptions {
    let count = i64::try_from(budget.total_boards).unwrap_or(i64::MAX);
    let divide = |value: i64| (value / count).max(1);
    FrameOptions {
        scale: f64::from(scale),
        max_width: 32768,
        max_height: 32768,
        max_pixels: budget.remaining_pixels.min(64 << 20) as i64,
        max_nodes: divide(1_000_000),
        max_depth: 1024,
        max_path_commands: divide(10_000_000),
        max_text_runes_per_run: 100_000,
        max_font_faces_per_text: 64,
        max_text_coverage_checks: divide(10_000_000),
        max_text_shaping_runs: divide(100_000),
        max_animation_tracks: divide(1_000_000),
        max_animation_keyframes: divide(10_000_000),
        max_assets: 4096,
        max_asset_bytes: 512 << 20,
        max_decoded_asset_bytes: 512 << 20,
        max_import_depth: 1024,
        max_offscreen_bytes: 512 << 20,
        max_even_odd_clip_work: divide(250_000_000),
        max_scanline_work: divide(4_000_000_000),
        ..Default::default()
    }
}

/// One paged board as d2cli/paged.go pagedRenderer.render draws it: the
/// board's scene is built once, rendered with the document-divided frame
/// ceilings, and its links are mapped into that frame (mapPagedLinks).
/// Returns the straight-alpha RGBA frame and the board's links.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_frame(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
    scale: u32,
    budget: &mut PagedFrameBudget,
) -> Result<PagedFrame, ExportError> {
    let frame = frame_options(scale, budget);
    let count = i64::try_from(budget.total_boards).unwrap_or(i64::MAX);
    if budget.resources.is_none() {
        budget.resources = Some(Resources::new()?);
    }
    let resources = budget
        .resources
        .as_ref()
        .expect("initialized paged resources");
    let document = build_document(
        graph, result, labels, styles, options, sketch, count, &frame, resources, true,
    )?;
    let image = d2_rs_raster::render(&document, &frame)
        .map_err(|error| ExportError::Render(error.to_string()))?;
    let width = image.width();
    let height = image.height();
    let links = map_paged_links(&document, width, height, frame.scale).map_err(links_error)?;
    let rgba = if image.stride == width * 4 {
        let mut pix = image.pix;
        pix.truncate(height * width * 4);
        pix
    } else {
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let start = row * image.stride;
            rgba.extend_from_slice(&image.pix[start..start + width * 4]);
        }
        rgba
    };
    Ok(PagedFrame {
        width: width as u32,
        height: height as u32,
        rgba,
        links,
    })
}

/// A rendered paged board: its straight-alpha frame and mapped links.
pub(super) struct PagedFrame {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) rgba: Vec<u8>,
    pub(super) links: Vec<DocumentLinkMetadata>,
}

/// d2cli/raster_png_output.go pngFrameOptions: rasterFrameOptions(2, 0)
/// with the full dimension allowance instead of the complete-frame cap.
fn png_frame_options() -> FrameOptions {
    FrameOptions {
        scale: 2.0,
        time: 0,
        background: Some(d2_rs_raster::Nrgba::new(255, 255, 255, 255)),
        max_width: 32768,
        max_height: 32768,
        max_pixels: 32768 * 32768,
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
    }
}

/// d2cli/raster.go gifFrameOptions: rasterFrameOptions(1, t) with the GIF
/// ceilings, aggregate work divided across the whole frame schedule.
fn gif_frame_options(total_frames: usize) -> FrameOptions {
    let divisor = i64::try_from(total_frames.max(1)).unwrap_or(i64::MAX);
    let divide = |value: i64| (value / divisor).max(1);
    FrameOptions {
        scale: 1.0,
        time: 0,
        background: Some(d2_rs_raster::Nrgba::new(255, 255, 255, 255)),
        max_width: 32768,
        max_height: 32768,
        max_pixels: 2 * 1024 * 1024,
        max_nodes: divide(1_000_000),
        max_depth: 1024,
        max_path_commands: divide(10_000_000),
        max_text_runes_per_run: 100_000,
        max_font_faces_per_text: 64,
        max_text_coverage_checks: divide(10_000_000),
        max_text_shaping_runs: divide(100_000),
        max_animation_tracks: divide(1_000_000),
        max_animation_keyframes: divide(10_000_000),
        max_assets: 1024,
        max_asset_bytes: 128 << 20,
        max_decoded_asset_bytes: 128 << 20,
        max_import_depth: 1024,
        max_offscreen_bytes: 128 << 20,
        max_even_odd_clip_work: divide(768 << 20),
        max_scanline_work: divide(8_000_000_000),
        ..Default::default()
    }
}

/// One GIF board as d2cli/raster.go renderGIFWithSession plans it: the scene
/// document is built once with the board-divided budgets, its logical canvas
/// admitted (gifDocumentFrameBounds), and every sampled frame rendered or
/// preflighted by d2raster with the frame-divided ceilings.
pub struct GifBoard {
    document: d2_rs_raster::SceneDocument,
    frame: FrameOptions,
}

pub(super) enum GifBoardPlanError {
    Scene(ExportError),
    FrameBounds(ExportError),
}

impl From<GifBoardPlanError> for ExportError {
    fn from(error: GifBoardPlanError) -> Self {
        match error {
            GifBoardPlanError::Scene(error) | GifBoardPlanError::FrameBounds(error) => error,
        }
    }
}

/// A source board exported to the native scene's target representation.
pub struct GifTarget {
    diagram: d2_rs_target::Diagram,
    playback: Option<Box<d2_rs_render::target::TargetDiagram>>,
}

impl GifTarget {
    #[doc(hidden)]
    pub fn graph_has_annotations(graph: &Graph) -> bool {
        graph.root_annotation.is_some()
            || !graph.node_annotations.is_empty()
            || graph.edge_annotations.iter().any(Option::is_some)
    }

    pub fn new(
        graph: &Graph,
        result: &LayoutResult,
        labels: &BTreeMap<NodeId, String>,
        styles: &BTreeMap<NodeId, SourceNodeStyle>,
        options: &RenderOptions,
        sketch: bool,
    ) -> Result<Self, ExportError> {
        let json =
            d2_rs_render::target_diagram_json(graph, result, labels, styles, options, sketch)
                .map_err(ExportError::Render)?;
        let diagram = decode_raster_target(&json)?;
        let playback = scene_semantics(graph, &diagram, &json)?;
        Ok(Self { diagram, playback })
    }

    pub(super) fn playback_frame(
        diagram: &d2_rs_render::target::TargetDiagram,
        scratch: &mut Vec<u8>,
    ) -> Result<Self, ExportError> {
        scratch.clear();
        diagram
            .write_gif_scene_json(&mut *scratch)
            .and_then(|()| serde_json::from_slice(scratch))
            .map(|diagram| Self {
                diagram,
                playback: None,
            })
            .map_err(|error| ExportError::Render(error.to_string()))
    }

    pub(super) fn is_animated(&self) -> bool {
        self.diagram.shapes().iter().any(|shape| shape.animated)
            || self.diagram.connections().iter().any(|edge| edge.animated)
            || self.diagram.legend.as_ref().is_some_and(|legend| {
                legend.shapes.iter().flatten().any(|shape| shape.animated)
                    || legend
                        .connections
                        .iter()
                        .flatten()
                        .any(|edge| edge.animated)
            })
    }

    /// Steady-board `automaticGIFLoopMS`. `Ok(None)` keeps the 1000 ms hold.
    pub fn automatic_gif_loop_ms(&self) -> Result<Option<u64>, String> {
        super::gif_loop::automatic_gif_loop_ms(&self.diagram, self.reading_ms())
    }

    pub(super) fn reading_ms(&self) -> i64 {
        self.playback.as_ref().map_or(0, |board| board.reading_ms())
    }

    pub(super) fn moves_continuously(&self) -> bool {
        super::gif_loop::board_moves_continuously(&self.diagram)
    }

    pub(super) fn validate_icon_loop(&self, interval_ms: u64) -> Result<(), String> {
        super::gif_loop::validate_icon_loop(&self.diagram, interval_ms)
    }

    pub fn bounds(&self) -> [i64; 4] {
        scene::diagram_bounds(&self.diagram)
    }
}

/// Font fallback state shared by the boards of one GIF export.
pub struct GifFontResources {
    fonts: Arc<scene::BundledFallbackResolver>,
}

impl GifFontResources {
    /// d2cli.newFontFallbackOptions also supplies the isometric CLI. Keep the
    /// bundled-first chain and its cumulative system search budget shared.
    pub fn resolver(&self) -> Arc<dyn scene::FallbackResolver> {
        self.fonts.clone()
    }

    pub fn new() -> Result<Self, ExportError> {
        #[cfg(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        ))]
        let next: Option<Arc<dyn scene::FallbackResolver>> = Some(Arc::new(
            scene::SystemFallbackResolver::new(scene::SystemFallbackLimits {
                max_directory_entries: 20_000,
                max_files: 4096,
                max_faces: 8192,
                max_requested_runes: 100_000,
                max_coverage_checks: 10_000_000,
                max_file_bytes: 32 << 20,
                max_scanned_bytes: 256 << 20,
                max_resolved_bytes: 128 << 20,
            })
            .map_err(ExportError::Render)?,
        ));
        #[cfg(not(any(
            target_os = "macos",
            target_os = "linux",
            target_os = "freebsd",
            target_os = "openbsd",
            target_os = "netbsd",
            target_os = "dragonfly"
        )))]
        let next = None;
        Ok(Self {
            fonts: Arc::new(
                scene::BundledFallbackResolver::new(
                    next,
                    scene::BundledFallbackLimits {
                        max_requested_runes: 100_000,
                        max_bundled_bytes: 8 << 20,
                        max_resolved_bytes: 136 << 20,
                    },
                )
                .map_err(ExportError::Render)?,
            ),
        })
    }
}

impl GifBoard {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan(
        graph: &Graph,
        result: &LayoutResult,
        labels: &BTreeMap<NodeId, String>,
        styles: &BTreeMap<NodeId, SourceNodeStyle>,
        options: &RenderOptions,
        sketch: bool,
        total_boards: usize,
        total_frames: usize,
    ) -> Result<Self, ExportError> {
        let fonts = GifFontResources::new()?;
        Self::plan_with_fonts(
            graph,
            result,
            labels,
            styles,
            options,
            sketch,
            total_boards,
            total_frames,
            Some(&fonts),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_with_fonts(
        graph: &Graph,
        result: &LayoutResult,
        labels: &BTreeMap<NodeId, String>,
        styles: &BTreeMap<NodeId, SourceNodeStyle>,
        options: &RenderOptions,
        sketch: bool,
        total_boards: usize,
        total_frames: usize,
        fonts: Option<&GifFontResources>,
    ) -> Result<Self, ExportError> {
        let target = GifTarget::new(graph, result, labels, styles, options, sketch)?;
        Self::plan_target(
            target,
            options,
            sketch,
            total_boards,
            total_frames,
            fonts,
            None,
        )
    }

    pub(super) fn plan_target(
        target: GifTarget,
        options: &RenderOptions,
        sketch: bool,
        total_boards: usize,
        total_frames: usize,
        fonts: Option<&GifFontResources>,
        minimum_bounds: Option<[i64; 4]>,
    ) -> Result<Self, ExportError> {
        let resources = Resources::with_fonts(fonts.map(|state| Arc::clone(&state.fonts)))?;
        Self::plan_target_with_resources(
            target,
            options,
            sketch,
            total_boards,
            total_frames,
            &resources,
            minimum_bounds,
            None,
            None,
            None,
        )
        .map_err(ExportError::from)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn plan_target_with_resources(
        target: GifTarget,
        options: &RenderOptions,
        sketch: bool,
        total_boards: usize,
        total_frames: usize,
        resources: &Resources,
        minimum_bounds: Option<[i64; 4]>,
        playback: Option<&d2_rs_render::target::TargetDiagram>,
        icon_schedules: Option<&d2_rs_render::playback_icons::Schedules<'_>>,
        translations: Option<&std::collections::HashMap<String, d2_rs_render::ShapeTranslation>>,
    ) -> Result<Self, GifBoardPlanError> {
        let frame = gif_frame_options(total_frames);
        let boards = i64::try_from(total_boards.max(1)).unwrap_or(i64::MAX);
        let document = build_target_document(
            target.diagram,
            options,
            sketch,
            boards,
            &frame,
            resources,
            minimum_bounds,
            true,
            translations,
            playback.or(target.playback.as_deref()),
            icon_schedules,
        )
        .map_err(GifBoardPlanError::Scene)?;
        validate_gif_frame_dimensions(document.logical_width, document.logical_height)
            .map_err(GifBoardPlanError::FrameBounds)?;
        Ok(Self { document, frame })
    }

    pub(super) fn set_paint_count(&mut self, total_frames: usize) {
        self.frame = gif_frame_options(total_frames);
    }

    pub(super) fn camera_geometry(&self) -> super::raster_camera::Geometry {
        super::raster_camera::Geometry::new(
            &self.document,
            [self.document.logical_width, self.document.logical_height],
        )
    }

    pub(super) fn paint_camera_layer(
        &mut self,
        canvas: &mut [u8],
        size: [u32; 2],
        placement: super::raster_camera::Placement,
        pose: d2_rs_render::VideoCameraPose,
        time_ns: i64,
    ) -> Result<(), d2_rs_raster::RenderError> {
        super::raster_camera::paint_layer(
            canvas,
            size,
            &mut self.document,
            &self.frame,
            placement,
            pose,
            time_ns,
        )
    }

    /// The planned frame bounds: the ceiling of the logical canvas.
    pub fn size(&self) -> (u32, u32) {
        (
            self.document.logical_width.ceil() as u32,
            self.document.logical_height.ceil() as u32,
        )
    }

    /// Frame origin in scaled pixels relative to the shared world bounds.
    pub fn viewport_offset(&self, bounds: [i64; 4], scale: f64) -> [i64; 2] {
        let view = &self.document.view_box;
        [
            ((view.x - bounds[0] as f64) * scale).round() as i64,
            ((view.y - bounds[1] as f64) * scale).round() as i64,
        ]
    }

    /// d2raster's per-frame preflight of the first sample, whose limit
    /// failures raster.go reports as "GIF frame 0: ...".
    pub(super) fn preflight(&self) -> Result<(), ExportError> {
        d2_rs_raster::preflight(&self.document, &self.frame)
            .map_err(|error| ExportError::Render(format!("GIF frame 0: {error}")))
    }

    /// Renders one sample as opaque RGBA rows (straight and premultiplied
    /// alpha coincide over the white background).
    pub(super) fn render(
        &mut self,
        frame_index: usize,
        time_ns: i64,
    ) -> Result<(u32, u32, Vec<u8>), ExportError> {
        self.frame.time = time_ns;
        let image = d2_rs_raster::render(&self.document, &self.frame)
            .map_err(|error| ExportError::Render(format!("GIF frame {frame_index}: {error}")))?;
        let width = image.width();
        let height = image.rect.dy() as usize;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let start = row * image.stride;
            rgba.extend_from_slice(&image.pix[start..start + width * 4]);
        }
        Ok((width as u32, height as u32, rgba))
    }
}

/// One video board. Measurement and playback share the GIF scene builder but
/// skip the GIF dimension check: video frames are bounded by the 4096×2304
/// canvas, not by `gifMaxNormalizedPixels`.
pub struct VideoBoard {
    document: d2_rs_raster::SceneDocument,
    frame: FrameOptions,
    /// Each video sample renders at its own local time while the board moves.
    moves_continuously: bool,
}

fn video_frame_options() -> FrameOptions {
    FrameOptions {
        scale: 1.0,
        time: 0,
        background: Some(d2_rs_raster::Nrgba::new(255, 255, 255, 255)),
        max_width: 4096,
        max_height: 2304,
        max_pixels: 4096 * 2304,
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
    }
}

impl VideoBoard {
    pub(super) fn plan(
        graph: &Graph,
        result: &LayoutResult,
        labels: &BTreeMap<NodeId, String>,
        styles: &BTreeMap<NodeId, SourceNodeStyle>,
        options: &RenderOptions,
        sketch: bool,
    ) -> Result<Self, ExportError> {
        let target = target_diagram(graph, result, labels, styles, options, sketch)?;
        let moves_continuously = super::gif_loop::board_moves_continuously(&target);
        let resources = Resources::with_fonts(None)?;
        let frame = video_frame_options();
        // video_frames.go sets omitAppendix = !forceAppendix. GIF and PNG keep
        // the appendix; video follows the SVG flag.
        let document = build_target_document(
            target,
            options,
            sketch,
            1,
            &frame,
            &resources,
            None,
            options.force_appendix,
            None,
            None,
            None,
        )?;
        Ok(Self {
            document,
            frame,
            moves_continuously,
        })
    }

    /// Unscaled view box from a scale-1 measurement pass.
    pub fn view_size(&self) -> (f64, f64) {
        (self.document.view_box.width, self.document.view_box.height)
    }

    /// Opaque RGBA rows at the scene's current scale.
    pub fn render_rgba(&mut self) -> Result<(u32, u32, Vec<u8>), ExportError> {
        let image = d2_rs_raster::render(&self.document, &self.frame)
            .map_err(|error| ExportError::Render(format!("video frame: {error}")))?;
        let width = image.width();
        let height = image.rect.dy() as usize;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let start = row * image.stride;
            rgba.extend_from_slice(&image.pix[start..start + width * 4]);
        }
        Ok((width as u32, height as u32, rgba))
    }

    /// Same raster as [`render_rgba`] at a sample's local time, in nanoseconds.
    pub fn render_rgba_at(&mut self, time_ns: i64) -> Result<(u32, u32, Vec<u8>), ExportError> {
        self.frame.time = time_ns;
        self.render_rgba()
    }

    /// Whether pulses, dashes or icon departures run for the entire hold.
    pub fn moves_continuously(&self) -> bool {
        self.moves_continuously
    }
}

/// d2cli loadFonts registers --font-* faces as the "custom" and "customMono"
/// families (d2fonts.AddFontFamily) and d2exporter.Export names them on the
/// diagram, a mono theme still selecting SourceCodePro; d2scenebuild then
/// looks the faces up by family. The registration is process-wide in Go too;
/// a repeated set of faces is registered once.
fn apply_custom_fonts(
    diagram: &mut d2_rs_target::Diagram,
    fonts: &d2_rs_text::d2fonts::CustomFonts,
) -> Result<(), ExportError> {
    fonts.register().map_err(ExportError::Render)?;
    // from_graph names SourceCodePro only for a mono theme, which overrides
    // the custom family in d2exporter.Export.
    if !fonts.regular.is_empty() && diagram.font_family.as_deref() != Some("SourceCodePro") {
        diagram.font_family = Some("custom".into());
    }
    if !fonts.mono.is_empty() {
        diagram.mono_font_family = Some("customMono".into());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn build_document(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
    count: i64,
    frame: &FrameOptions,
    resources: &Resources,
    transparent_root: bool,
) -> Result<d2_rs_raster::SceneDocument, ExportError> {
    let json = d2_rs_render::target_diagram_json(graph, result, labels, styles, options, sketch)
        .map_err(ExportError::Render)?;
    let mut diagram = decode_raster_target(&json)?;
    let semantics = scene_semantics(graph, &diagram, &json)?;
    if transparent_root {
        diagram.root.fill = "transparent".into();
    }
    build_target_document(
        diagram,
        options,
        sketch,
        count,
        frame,
        resources,
        None,
        true,
        None,
        semantics.as_deref(),
        None,
    )
}

fn target_diagram(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
) -> Result<d2_rs_target::Diagram, ExportError> {
    let json = d2_rs_render::target_diagram_json(graph, result, labels, styles, options, sketch)
        .map_err(ExportError::Render)?;
    decode_raster_target(&json)
}

/// The exported board with the semantics d2scenebuild reads from
/// d2target.Diagram beyond paint: annotation marks and captions, and the
/// sequence roles behind lifeline label gaps and overlaid frame captions.
fn scene_semantics(
    graph: &Graph,
    diagram: &d2_rs_target::Diagram,
    json: &[u8],
) -> Result<Option<Box<d2_rs_render::target::TargetDiagram>>, ExportError> {
    let annotated = GifTarget::graph_has_annotations(graph);
    let sequence = diagram
        .shapes()
        .iter()
        .any(|shape| !shape.sequence_role.is_empty());
    if !annotated && !sequence {
        return Ok(None);
    }
    let mut board = d2_rs_render::target::TargetDiagram::decode_json(json)
        .map_err(|error| ExportError::Render(error.to_string()))?
        .expect("a source board was exported");
    if annotated {
        board
            .align_annotation_canvas()
            .map_err(ExportError::Render)?;
    }
    Ok(Some(board.into()))
}

fn decode_raster_target(json: &[u8]) -> Result<d2_rs_target::Diagram, ExportError> {
    let mut diagram: d2_rs_target::Diagram =
        serde_json::from_slice(json).map_err(|error| ExportError::Render(error.to_string()))?;
    // Graph API callers can attach icons after layout, without a positioned
    // label state. Default them to inside-middle-center at this bridge, as the
    // earlier SVG raster bridge did; source-compiled diagrams already carry
    // their positions.
    for shape in diagram.shapes.iter_mut().flatten() {
        if shape.icon.is_some() && shape.icon_position.is_empty() {
            shape.icon_position = d2_rs_core::LabelPosition::InsideMiddleCenter
                .d2_name()
                .into();
        }
    }
    Ok(diagram)
}

#[allow(clippy::too_many_arguments)]
fn build_target_document(
    mut diagram: d2_rs_target::Diagram,
    options: &RenderOptions,
    sketch: bool,
    count: i64,
    frame: &FrameOptions,
    resources: &Resources,
    minimum_bounds: Option<[i64; 4]>,
    appendix: bool,
    translations: Option<&std::collections::HashMap<String, d2_rs_render::ShapeTranslation>>,
    playback: Option<&d2_rs_render::target::TargetDiagram>,
    icon_schedules: Option<&d2_rs_render::playback_icons::Schedules<'_>>,
) -> Result<d2_rs_raster::SceneDocument, ExportError> {
    let divide = |value: i64| (value / count).max(1);
    apply_custom_fonts(&mut diagram, &options.custom_fonts)?;
    let overrides = options
        .theme_overrides
        .iter()
        .map(|(key, value)| (key.to_ascii_lowercase(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let theme_overrides = serde_json::from_value(
        serde_json::to_value(overrides).map_err(|error| ExportError::Render(error.to_string()))?,
    )
    .map_err(|error| ExportError::Render(error.to_string()))?;
    scene::build_playback_with_icons(
        &diagram,
        &scene::Options {
            pad: Some(options.pad as i64),
            scale: Some(options.scale.unwrap_or(1.0)),
            center: Some(options.center),
            theme_id: options.theme_id,
            theme_overrides: Some(theme_overrides),
            max_nodes: frame.max_nodes,
            max_path_commands: frame.max_path_commands,
            sketch,
            sketch_budget: scene::SketchBudget {
                max_operation_sets: 1_000_000,
                max_operations: 10_000_000,
                max_path_commands: 10_000_000,
            },
            link_budget: scene::LinkBudget {
                max_regions: divide(65536).min(4096),
                max_string_bytes: divide(64 << 20).min(1 << 20),
            },
            appendix,
            assets: Some(scene::AssetOptions {
                resolver_impl: Some(resources.gif_images.clone().unwrap_or_else(|| {
                    Arc::new(AcquiredImages {
                        data: options.asset_data.clone(),
                        resolver: Arc::clone(&resources.images),
                    })
                })),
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
                    max_source_bytes: (1 << 20) / count,
                    max_elements: 4096 / count,
                    max_attributes: 8192 / count,
                    max_attribute_bytes: (1 << 20) / count,
                    max_path_commands: 65536 / count,
                    max_transform_functions: 2048 / count,
                    max_declared_resources: 1024 / count,
                    max_expanded_use_instances: 1024 / count,
                },
                ..Default::default()
            }),
            fonts: Some(scene::FontFallbackOptions {
                resolver_impl: Some(resources.fonts.clone()),
                max_assets: 64,
                max_bytes: 64 << 20,
                max_runes_per_text: 100_000,
                max_total_runes: divide(10_000_000),
                max_coverage_checks: divide(50_000_000),
                max_font_faces_per_text: 64,
                max_shaping_runs: divide(100_000),
                max_shaped_glyphs: divide(10_000_000),
                ..Default::default()
            }),
        },
        minimum_bounds,
        translations,
        playback,
        icon_schedules,
    )
    .map_err(|error| ExportError::Render(error.to_string()))
}

/// A native video scene and the colors used outside its artwork.
pub struct VideoScene {
    pub document: d2_rs_raster::SceneDocument,
    pub matte: [u8; 4],
    pub footer: [u8; 4],
    pub animated: bool,
}

/// Reuses acquired assets and font fallback state across a video export.
pub struct VideoSceneBuilder {
    options: RenderOptions,
    resources: Resources,
    scratch: Vec<u8>,
    sketch: bool,
    scene_divisor: usize,
}

impl VideoSceneBuilder {
    pub fn new(
        mut options: RenderOptions,
        sketch: bool,
        builds: usize,
    ) -> Result<Self, ExportError> {
        options.scale = None;
        Ok(Self {
            resources: Resources::for_gif(&options)?,
            options,
            scratch: Vec::new(),
            sketch,
            scene_divisor: builds.div_ceil(64).max(1),
        })
    }

    pub fn frame_options(paints: usize) -> FrameOptions {
        let mut frame = gif_frame_options(paints.div_ceil(64));
        frame.max_pixels = 4096 * 2160;
        frame
    }

    pub fn build(
        &mut self,
        board: &d2_rs_render::target::TargetDiagram,
        minimum_bounds: Option<[i64; 4]>,
        translations: Option<&std::collections::HashMap<String, d2_rs_render::ShapeTranslation>>,
    ) -> Result<VideoScene, ExportError> {
        self.build_with_icons(board, minimum_bounds, translations, None)
    }

    pub fn build_with_icons(
        &mut self,
        board: &d2_rs_render::target::TargetDiagram,
        minimum_bounds: Option<[i64; 4]>,
        translations: Option<&std::collections::HashMap<String, d2_rs_render::ShapeTranslation>>,
        icon_schedules: Option<&d2_rs_render::playback_icons::Schedules<'_>>,
    ) -> Result<VideoScene, ExportError> {
        let target = GifTarget::playback_frame(board, &mut self.scratch)?;
        let animated = target.is_animated();
        let options = &self.options;
        let fill = &target.diagram.root.fill;
        let theme = d2_rs_core::theme::palette(options.theme_id.unwrap_or(0));
        let resolve = |fill: &str| {
            let paint = options
                .theme_overrides
                .get(fill)
                .map(String::as_str)
                .or_else(|| {
                    theme.and_then(|palette| d2_rs_core::theme::resolve_color(palette, fill))
                })
                .unwrap_or(fill);
            d2_rs_math::svg_color::parse_rgba(paint)
                .filter(|color| color[3] == 255)
                .unwrap_or([255; 4])
        };
        let matte = resolve(fill);
        let footer = if fill.contains("gradient(") {
            resolve("N7")
        } else {
            matte
        };
        let document = build_target_document(
            target.diagram,
            options,
            self.sketch,
            self.scene_divisor as i64,
            &gif_frame_options(self.scene_divisor),
            &self.resources,
            minimum_bounds,
            options.force_appendix,
            translations,
            Some(board),
            icon_schedules,
        )?;
        Ok(VideoScene {
            document,
            matte,
            footer,
            animated,
        })
    }
}

/// Largest band (bytes) encoded on a second thread while the next band
/// renders. Overlap holds two bands; past this size one band, as in Go, keeps
/// peak memory under Go's on wide frames (corpus grid boards).
const PNG_OVERLAP_BAND_BYTES: usize = 8 << 20;

/// d2cli/raster_png_output.go renderPNGToWriter and encodePNGBands: the
/// scene is built once with buildScene's undivided budgets and rendered in
/// 256-row bands with pngFrameOptions. RenderBands admits the complete frame
/// before the first band; each band streams into the encoder, which writes
/// RGB rows because the white background makes every pixel opaque.
pub(super) fn render_png(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
    scale: u32,
) -> Result<Vec<u8>, ExportError> {
    let mut frame = png_frame_options();
    frame.scale = f64::from(scale);
    let resources = Resources::new()?;
    let document = build_document(
        graph, result, labels, styles, options, sketch, 1, &frame, &resources, false,
    )?;
    // encodePNGBands: the stream height is ceil(LogicalHeight * Scale).
    let height = (document.logical_height * frame.scale).ceil() as u32;
    // Like d2cli's rasterPNGBandEncoder, encode each band once it is drawn.
    // A second thread filters and compresses a band while the next renders;
    // the rendezvous queue keeps one band in flight, and a frame that fits in
    // one band is encoded in place.
    std::thread::scope(|scope| {
        let (bands, queue) = std::sync::mpsc::sync_channel::<(usize, Vec<u8>)>(0);
        let (reuse, recycled) = std::sync::mpsc::channel::<Vec<u8>>();
        let encoder = scope.spawn(move || {
            let mut stream: Option<go_png::RowStream> = None;
            for (width, band) in queue {
                stream
                    .get_or_insert_with(|| go_png::RowStream::new(width as u32, height, 3))
                    .push_rows(&band, 4);
                let _ = reuse.send(band);
            }
            stream.map(go_png::RowStream::finish)
        });
        let mut whole: Option<Vec<u8>> = None;
        let mut inline: Option<go_png::RowStream> = None;
        let mut band_in_flight = false;
        let rendered = d2_rs_raster::render_bands(&document, &frame, 256, &mut |band| {
            let width = band.width();
            let rows = band.rect.dy() as usize;
            let row_bytes = width * 4;
            // A second band in flight costs a full band of memory. For wide
            // frames, encode on this thread as Go does and keep one band.
            if inline.is_some() || (!band_in_flight && rows * row_bytes > PNG_OVERLAP_BAND_BYTES) {
                let stream =
                    inline.get_or_insert_with(|| go_png::RowStream::new(width as u32, height, 3));
                for row in 0..rows {
                    let start = row * band.stride;
                    stream.push_rows(&band.pix[start..start + row_bytes], 4);
                }
                return Ok(());
            }
            if whole.is_none() && !band_in_flight && rows as u32 == height {
                let mut stream = go_png::RowStream::new(width as u32, height, 3);
                if band.stride == row_bytes {
                    stream.push_rows(&band.pix[..rows * row_bytes], 4);
                } else {
                    for row in 0..rows {
                        let start = row * band.stride;
                        stream.push_rows(&band.pix[start..start + row_bytes], 4);
                    }
                }
                whole = Some(stream.finish());
                return Ok(());
            }
            // Hand the rendered pixels to the encoder and give the renderer
            // the band the encoder has finished with, so at most two bands
            // exist and none is copied. render_bands repaints the swapped-in
            // buffer before drawing into it.
            let spare = if band_in_flight {
                recycled.recv().unwrap_or_default()
            } else {
                band_in_flight = true;
                Vec::new()
            };
            let mut buffer = std::mem::replace(&mut band.pix, spare);
            if band.stride != row_bytes {
                let mut packed = Vec::with_capacity(rows * row_bytes);
                for row in 0..rows {
                    let start = row * band.stride;
                    packed.extend_from_slice(&buffer[start..start + row_bytes]);
                }
                buffer = packed;
            } else {
                buffer.truncate(rows * row_bytes);
            }
            // The encoder runs until the queue closes; a send cannot fail.
            let _ = bands.send((width, buffer));
            Ok(())
        });
        drop(bands);
        drop(recycled);
        let encoded = encoder.join().expect("PNG band encoder thread");
        rendered.map_err(|error| ExportError::Render(error.to_string()))?;
        whole
            .or(inline.map(go_png::RowStream::finish))
            .or(encoded)
            .ok_or_else(|| ExportError::Render("d2raster: PNG renderer produced no rows".into()))
    })
}

/// d2cli/paged.go mapPagedLinks (lines 270-342): the viewbox-to-frame
/// mapping d2raster applies, so every link lands in the frame's source
/// pixels. The packagers take logical coordinates, so each mapped box is
/// returned divided by `scale` (png.SCALE = 2 divides exactly): PDF's
/// pdfLinkShapes divides by png.SCALE and PPTX multiplies it back before
/// rounding outward. Tooltip-only regions stay, with an empty `href`, so
/// link indexes in packaging errors match Go's.
fn map_paged_links(
    document: &d2_rs_raster::SceneDocument,
    frame_width: usize,
    frame_height: usize,
    scale: f64,
) -> Result<Vec<DocumentLinkMetadata>, String> {
    let Some(links) = document.links.as_deref().filter(|links| !links.is_empty()) else {
        return Ok(Vec::new());
    };
    if frame_width == 0 || frame_height == 0 {
        return Err("renderer returned an invalid source-pixel frame".into());
    }
    let width = document.logical_width * scale;
    let height = document.logical_height * scale;
    let view = &document.view_box;
    if !width.is_finite()
        || !height.is_finite()
        || width <= 0.0
        || height <= 0.0
        || view.width <= 0.0
        || view.height <= 0.0
    {
        return Err("document has invalid viewport dimensions".into());
    }
    let (mut scale_x, mut scale_y) = (width / view.width, height / view.height);
    let (mut offset_x, mut offset_y) = (0.0, 0.0);
    if document.viewport_fit == d2_rs_scene::ViewportFit::MEET {
        let (frame_width, frame_height) = (frame_width as f64, frame_height as f64);
        let uniform = d2_rs_scene::go_min(frame_width / view.width, frame_height / view.height);
        (scale_x, scale_y) = (uniform, uniform);
        if document.viewport_align == d2_rs_scene::ViewportAlign::X_MID_Y_MID {
            // ARM64 paged.go:299-300: FMSUBD.
            offset_x = go_fmsub(view.width, uniform, frame_width) / 2.0;
            offset_y = go_fmsub(view.height, uniform, frame_height) / 2.0;
        }
    }
    // ARM64 paged.go:305-306: FMSUBD. The inlined Matrix.Point fuses its
    // first product, as d2_rs_scene::Matrix::point does.
    let mapping = d2_rs_scene::Matrix {
        a: scale_x,
        b: 0.0,
        c: 0.0,
        d: scale_y,
        e: go_fmsub(view.x, scale_x, offset_x),
        f: go_fmsub(view.y, scale_y, offset_y),
    };
    if !mapping.is_finite() {
        return Err("document link mapping is non-finite".into());
    }
    let mut mapped = Vec::with_capacity(links.len());
    for (index, link) in links.iter().enumerate() {
        let b = &link.r#box;
        let top_left = mapping.point(d2_rs_scene::Point::new(b.x, b.y));
        let bottom_right = mapping.point(d2_rs_scene::Point::new(b.x + b.width, b.y + b.height));
        let (x, y) = (top_left.x, top_left.y);
        let (width, height) = (bottom_right.x - x, bottom_right.y - y);
        if !(x.is_finite() && y.is_finite() && width.is_finite() && height.is_finite())
            || width <= 0.0
            || height <= 0.0
        {
            return Err(format!("link {index} maps to an invalid source-pixel box"));
        }
        // A board target wins over the URL, as in pdfLinkShapes and
        // addPPTXLinks; the packagers resolve and validate either.
        let board_target = !link.target.is_empty();
        let href = if board_target {
            &link.target
        } else {
            &link.url
        };
        mapped.push(DocumentLinkMetadata {
            tooltip: link.tooltip.clone(),
            board_target,
            region: DocumentLinkRegion {
                href: href.clone(),
                rect: Rect {
                    origin: Point {
                        x: x / scale,
                        y: y / scale,
                    },
                    size: d2_rs_core::Size {
                        width: width / scale,
                        height: height / scale,
                    },
                },
            },
        });
    }
    Ok(mapped)
}

/// paged.go's per-board link error, which the CLI numbers by board.
pub(super) const LINKS_ERROR_PREFIX: &str = "paged links: ";

fn links_error(error: String) -> ExportError {
    ExportError::Render(format!("{LINKS_ERROR_PREFIX}{error}"))
}

/// The links of one paged board without its pixels: the same scene and
/// admission as `render_frame`, mapped into the frame it would render.
pub(super) fn document_links(
    graph: &Graph,
    result: &LayoutResult,
    labels: &BTreeMap<NodeId, String>,
    styles: &BTreeMap<NodeId, SourceNodeStyle>,
    options: &RenderOptions,
    sketch: bool,
) -> Result<Vec<DocumentLinkMetadata>, ExportError> {
    let budget = PagedFrameBudget::default();
    let frame = frame_options(2, &budget);
    let resources = Resources::new()?;
    let document = build_document(
        graph, result, labels, styles, options, sketch, 1, &frame, &resources, true,
    )?;
    d2_rs_raster::preflight(&document, &frame)
        .map_err(|error| ExportError::Render(error.to_string()))?;
    // d2raster sizes the frame as the ceiling of the scaled logical canvas.
    let width = (document.logical_width * frame.scale).ceil() as usize;
    let height = (document.logical_height * frame.scale).ceil() as usize;
    map_paged_links(&document, width, height, frame.scale).map_err(links_error)
}
