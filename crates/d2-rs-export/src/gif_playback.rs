// SPDX-License-Identifier: MPL-2.0
//! Sampled target playback from d2cli/raster.go and d2cli/gif_viewport.go.

use super::{
    ExportError, GifBoard, GifTarget, RenderOptions, append_gif_frame_delays,
    gif_animation_frame_time_ns, gif_encode, gif_frames_per_board, gif_progress, gif_quantize,
    paged_admission::{GifBoardPlanError, Resources},
    validate_gif_normalized_footprint,
};
use d2_rs_render::target::{TargetDiagram, playback::PlaybackFrame};
use std::borrow::Cow;
use std::collections::HashMap;

const MAX_FRAMES: usize = 1_800;
const MAX_ENCODED_BYTES: usize = 64 << 20;

type Bounds = [i64; 4];

#[derive(Default)]
struct Camera {
    bounds: Bounds,
    canvas: Bounds,
}

/// Shared world-coordinate viewports for related authored and sampled boards.
pub struct AnimationViewports {
    groups: HashMap<*const TargetDiagram, usize>,
    cameras: Vec<Camera>,
}

/// d2target.ScenarioPredecessors: the drawable board on screen just before
/// each scenario. A folder consumes no time; one of its children may interrupt.
struct ScenarioBases<'a> {
    boards: Vec<&'a TargetDiagram>,
    bases: HashMap<usize, usize>,
}

impl<'a> ScenarioBases<'a> {
    fn from_root(root: &'a TargetDiagram) -> Self {
        let mut boards = Vec::new();
        fn collect<'b>(board: &'b TargetDiagram, boards: &mut Vec<&'b TargetDiagram>) {
            boards.push(board);
            for layer in board.layers() {
                collect(layer, boards);
            }
            for scenario in board.scenarios() {
                collect(scenario, boards);
            }
            for step in board.steps() {
                collect(step, boards);
            }
        }
        collect(root, &mut boards);
        let index_of = boards
            .iter()
            .enumerate()
            .map(|(index, board)| (*board as *const TargetDiagram, index))
            .collect::<HashMap<_, _>>();
        let mut bases = HashMap::new();
        let mut last = None;
        let mut last_parent = None;
        fn visit(
            board: &TargetDiagram,
            scenario_parent: Option<usize>,
            index_of: &HashMap<*const TargetDiagram, usize>,
            last: &mut Option<usize>,
            last_parent: &mut Option<usize>,
            bases: &mut HashMap<usize, usize>,
        ) {
            if !board.is_folder_only() {
                let index = index_of[&(board as *const TargetDiagram)];
                if let Some(parent) = scenario_parent
                    && (*last == Some(parent) || *last_parent == Some(parent))
                    && let Some(previous) = *last
                {
                    bases.insert(index, previous);
                }
                *last = Some(index);
                *last_parent = scenario_parent;
            }
            for layer in board.layers() {
                visit(layer, None, index_of, last, last_parent, bases);
            }
            let parent = index_of[&(board as *const TargetDiagram)];
            for scenario in board.scenarios() {
                visit(scenario, Some(parent), index_of, last, last_parent, bases);
            }
            for step in board.steps() {
                visit(step, None, index_of, last, last_parent, bases);
            }
        }
        visit(
            root,
            None,
            &index_of,
            &mut last,
            &mut last_parent,
            &mut bases,
        );
        Self { boards, bases }
    }

    fn base(&self, scenario: &TargetDiagram) -> Option<&TargetDiagram> {
        let index = self
            .boards
            .iter()
            .position(|board| std::ptr::eq(*board, scenario))?;
        self.bases.get(&index).map(|base| self.boards[*base])
    }
}

impl AnimationViewports {
    pub fn new(root: &TargetDiagram, tween_scenarios: bool) -> Self {
        let mut cameras = Self {
            groups: HashMap::new(),
            cameras: Vec::new(),
        };
        if root.has_tween_samples() && (root.has_layout_continuity() || root.has_grid_motion()) {
            let group = cameras.add_group(root);
            cameras.share(root, group);
        }
        let bases = tween_scenarios.then(|| ScenarioBases::from_root(root));
        cameras.visit(root, tween_scenarios, bases.as_ref());
        cameras
    }

    fn add_group(&mut self, board: &TargetDiagram) -> usize {
        let group = self.cameras.len();
        self.cameras.push(Camera::default());
        self.groups.insert(board, group);
        group
    }

    fn share(&mut self, board: &TargetDiagram, group: usize) {
        self.groups.insert(board, group);
        for sample in board.tween_samples() {
            self.groups.insert(sample, group);
        }
    }

    fn link(&mut self, base: &TargetDiagram, child: &TargetDiagram, grid_steps: bool) {
        if !base.is_folder_only()
            && (child.has_layout_continuity()
                || child.has_grid_motion()
                || grid_steps && base.same_gif_placements(child))
        {
            let group = self.group(base).unwrap_or_else(|| self.add_group(base));
            self.share(child, group);
        }
    }

    fn visit(
        &mut self,
        board: &TargetDiagram,
        tween_scenarios: bool,
        bases: Option<&ScenarioBases<'_>>,
    ) {
        for layer in board.layers() {
            self.visit(layer, tween_scenarios, bases);
        }
        // Paint-only scenarios in a grid sequence keep the same camera after a
        // reflow. The flag is the parent's, as in gifViewports.
        let grid_scenarios =
            tween_scenarios && board.scenarios().any(TargetDiagram::has_grid_motion);
        for scenario in board.scenarios() {
            if !tween_scenarios {
                self.link(board, scenario, false);
            } else if let Some(base) = bases.and_then(|bases| bases.base(scenario)) {
                self.link(base, scenario, grid_scenarios);
            }
            self.visit(scenario, tween_scenarios, bases);
        }
        let grid_steps = board.steps().any(TargetDiagram::has_grid_motion);
        let mut previous = board;
        for step in board.steps() {
            self.link(previous, step, grid_steps);
            self.visit(step, tween_scenarios, bases);
            previous = step;
        }
    }

    pub fn group(&self, board: &TargetDiagram) -> Option<usize> {
        self.groups.get(&(board as *const TargetDiagram)).copied()
    }

    /// Adds a rendered pose to its viewport's unpadded world bounds.
    pub fn include(&mut self, board: &TargetDiagram) -> Result<(), String> {
        if let Some(group) = self.group(board) {
            let bounds = &mut self.cameras[group].bounds;
            *bounds = union(*bounds, board.gif_world_bounds()?);
        }
        Ok(())
    }

    pub fn world_bounds(&self, board: &TargetDiagram) -> Option<[i64; 4]> {
        self.group(board).map(|group| self.cameras[group].bounds)
    }
}

fn dimensions([x, y, right, bottom]: Bounds) -> [i64; 2] {
    [right.saturating_sub(x), bottom.saturating_sub(y)]
}

fn union(a: Bounds, b: Bounds) -> Bounds {
    let [width_a, height_a] = dimensions(a);
    if width_a <= 0 || height_a <= 0 {
        return b;
    }
    let [width_b, height_b] = dimensions(b);
    if width_b <= 0 || height_b <= 0 {
        return a;
    }
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

/// xgif.StepDelay rounds interior boundaries down and the exact endpoint up.
fn step_delay(frame: PlaybackFrame<'_>) -> usize {
    let end = frame.elapsed_ms + frame.duration_ms;
    let rounded_end = if frame.tween_sample { end } else { end + 9 };
    (rounded_end / 10 - frame.elapsed_ms / 10) as usize
}

fn motion_frames(frames: &mut Vec<PlaybackFrame<'_>>) {
    let mut end = frames.pop().expect("step endpoint");
    let slot = end.elapsed_ms + end.duration_ms;
    let ticks = (slot + 9) / 10;
    let end_start = (end.elapsed_ms / 10).min(ticks - 2) * 10;
    if end_start < 20 {
        frames.clear();
        end.elapsed_ms = 0;
        end.duration_ms = slot;
        frames.push(end);
        return;
    }
    let tick = |ms: i64| (ms + 10) / 20 * 20;
    let mut retained = 0;
    for i in 0..frames.len() {
        let frame = frames[i];
        let start = tick(frame.elapsed_ms);
        if start > end_start - 20 {
            break;
        }
        if retained > 0 && tick(frames[retained - 1].elapsed_ms) == start {
            if (frame.elapsed_ms - start).abs() < (frames[retained - 1].elapsed_ms - start).abs() {
                frames[retained - 1] = frame;
            }
            continue;
        }
        frames[retained] = frame;
        retained += 1;
    }
    frames.truncate(retained);
    for i in 0..frames.len() {
        let start = tick(frames[i].elapsed_ms);
        let next = frames
            .get(i + 1)
            .map_or(end_start, |frame| tick(frame.elapsed_ms));
        frames[i].elapsed_ms = start;
        frames[i].duration_ms = next - start;
    }
    end.elapsed_ms = end_start;
    end.duration_ms = slot - end_start;
    frames.push(end);
}

/// raster.go paintGIFFrames. A 1 cs sample was captured faster than GIF's
/// 10 ms clock. A long endpoint hold must not stretch those samples: only its
/// first two ticks are available, and a denser run keeps the 20 ms pictures.
fn paint_frames(frames: &mut Vec<PlaybackFrame<'_>>, previous: Option<&TargetDiagram>) {
    if !frames.iter().any(|frame| step_delay(*frame) == 1) {
        return;
    }
    let end = *frames.last().expect("step endpoint");
    let slot = end.elapsed_ms + end.duration_ms;
    let ticks = ((slot + 9) / 10).min(end.elapsed_ms / 10 + 2);
    let capacity = (ticks / 2).max(1);
    if capacity > 2 && frames.len() as i64 > capacity {
        motion_frames(frames);
        return;
    }
    frames.retain(|frame| step_delay(*frame) != 0);
    if capacity == 1 {
        frames.clear();
        let mut held = end;
        held.elapsed_ms = 0;
        held.duration_ms = slot;
        frames.push(held);
        return;
    }
    if frames.len() as i64 > capacity
        && previous.is_some_and(|board| board.same_gif_appearance(frames[0].diagram))
    {
        // Its starting picture already occupied the previous board slot.
        frames.remove(0);
    }
    if frames.len() as i64 > capacity {
        // Only two pictures fit. Preserve the exact endpoint.
        frames[1] = end;
        frames.truncate(2);
    }
    let mut start = 0;
    for i in 0..frames.len() {
        let next = if i + 1 == frames.len() {
            slot
        } else {
            let remaining = (frames.len() - i - 1) as i64;
            let native = frames[i + 1].elapsed_ms / 10;
            10 * (start / 10 + 2).max(native.min(ticks - 2 * remaining))
        };
        frames[i].elapsed_ms = start;
        frames[i].duration_ms = next - start;
        start = next;
    }
}

struct Segment<'a> {
    frame: PlaybackFrame<'a>,
    group: Option<usize>,
    delays: std::ops::Range<usize>,
    board: usize,
}

fn timeline<'a>(
    boards: &[&'a TargetDiagram],
    cameras: &AnimationViewports,
    interval: i64,
    delays: &mut Vec<u16>,
) -> Result<Vec<Segment<'a>>, ExportError> {
    let mut frames = Vec::new();
    let mut timeline = Vec::new();
    let mut previous: Option<&TargetDiagram> = None;
    for (board_index, &board) in boards.iter().enumerate() {
        frames.clear();
        frames.extend(board.playback_frames(interval));
        let dense_motion = board.has_layout_continuity()
            && frames.len() > 2
            && frames[..frames.len() - 2]
                .iter()
                .any(|frame| frame.duration_ms < 20);
        if board.has_grid_motion() || dense_motion {
            motion_frames(&mut frames);
        } else if board.has_tween_samples() {
            let same_camera = previous.filter(|base| cameras.group(base) == cameras.group(board));
            paint_frames(&mut frames, same_camera);
        }
        for &frame in &frames {
            let delay = step_delay(frame);
            if delay == 0 {
                continue;
            }
            // raster.go: still holds are one graphic-control delay
            // (`1 + (delay-1)/MaxUint16`). 30 fps is only for a layer route,
            // an active icon stream, or a paint period. Routes and icon
            // departures are not on this diagram; style.animated is the period.
            let mut count = if frame.tween_sample {
                1
            } else if frame.diagram.has_paint_animation() {
                gif_frames_per_board(frame.duration_ms as u64)?
            } else {
                1 + (delay - 1) / usize::from(u16::MAX)
            };
            if board.has_tween_samples() || board.has_grid_motion() {
                count = count.min((delay / 2).max(1));
            }
            if count > MAX_FRAMES - delays.len() {
                return Err(ExportError::Render(format!(
                    "GIF animation exceeds the {MAX_FRAMES}-frame limit"
                )));
            }
            let start = delays.len();
            append_gif_frame_delays(delays, delay, count)?;
            timeline.push(Segment {
                frame,
                group: cameras.group(frame.diagram),
                delays: start..delays.len(),
                board: board_index,
            });
        }
        previous = Some(board);
    }
    Ok(timeline)
}

fn collect_boards(root: &TargetDiagram) -> Result<Vec<&TargetDiagram>, ExportError> {
    fn visit<'a>(
        board: &'a TargetDiagram,
        boards: &mut Vec<&'a TargetDiagram>,
    ) -> Result<(), ExportError> {
        if !board.is_folder_only() {
            if boards.len() == MAX_FRAMES {
                return Err(ExportError::Render(format!(
                    "GIF board count exceeds the {MAX_FRAMES}-frame limit"
                )));
            }
            boards.push(board);
        }
        for child in board.children() {
            visit(child, boards)?;
        }
        Ok(())
    }

    let mut boards = Vec::new();
    visit(root, &mut boards)?;
    if boards.is_empty() {
        return Err(ExportError::Render(
            "GIF animation requires at least one renderable board".into(),
        ));
    }
    Ok(boards)
}

/// Renders an already laid-out target tree, including supplied tween samples.
/// The caller supplies the resolved render options and acquired image bytes.
/// `progress` paints the v0.10.1 footer and delta-encodes a configured
/// interval. An implicit hold keeps the nil-paint encoder.
pub fn render_target_gif(
    root: &TargetDiagram,
    options: &RenderOptions,
    sketch: bool,
    interval_ms: u64,
    progress: bool,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    render_target_gif_inner(
        root,
        Cow::Borrowed(options),
        sketch,
        interval_ms,
        root.animate_duration().is_some_and(|duration| duration > 0),
        progress,
        ink,
        |_| Ok(()),
    )
}

/// Resolves source images after admitting the sampled frame schedule.
/// `tween_scenarios` is d2cli's `layers.duration > 0`: scenario cameras follow
/// ScenarioPredecessors instead of the parent board.
pub fn render_target_gif_with_assets(
    root: &TargetDiagram,
    options: RenderOptions,
    sketch: bool,
    interval_ms: u64,
    tween_scenarios: bool,
    progress: bool,
    ink: Option<[u8; 3]>,
    load: impl FnOnce(&mut RenderOptions) -> Result<(), String>,
) -> Result<Vec<u8>, ExportError> {
    render_target_gif_inner(
        root,
        Cow::Owned(options),
        sketch,
        interval_ms,
        tween_scenarios,
        progress,
        ink,
        |options| load(options.to_mut()).map_err(ExportError::Render),
    )
}

/// `d2cli/raster.go` admits an interval in `1..=1800*65535*10`. The 30fps
/// count is a planning figure; a motionless board that would exceed 1800
/// frames is one still hold, not a per-board reject.
pub fn admit_gif_frames_per_board(interval_ms: u64) -> Result<usize, ExportError> {
    const GIF_MAX_BOARD_INTERVAL_MS: u64 = 1_800 * 65_535 * 10;
    if interval_ms > GIF_MAX_BOARD_INTERVAL_MS {
        return Err(ExportError::Render(format!(
            "GIF board interval {interval_ms}ms is outside the supported range"
        )));
    }
    gif_frames_per_board(interval_ms)
}
fn encode_motionless_gif(
    boards: &[&TargetDiagram],
    options: &RenderOptions,
    sketch: bool,
    interval_ms: u64,
    progress: bool,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    let resources = Resources::for_gif(options)?;
    let total = boards.len();
    let mut rendered = Vec::with_capacity(total);
    let mut scratch = Vec::new();
    for (index, diagram) in boards.iter().enumerate() {
        let target = GifTarget::playback_frame(diagram, &mut scratch)
            .map_err(|error| segment_error(index, error))?;
        let mut board = GifBoard::plan_target_with_resources(
            target, options, sketch, total, total, &resources, None,
        )
        .map_err(|error| match error {
            GifBoardPlanError::Scene(error) => {
                ExportError::Render(format!("GIF board {index} scene: {error}"))
            }
            GifBoardPlanError::FrameBounds(error) => segment_error(index, error),
        })?;
        board
            .preflight()
            .map_err(|error| segment_error(index, error))?;
        let (width, height, rgba) = board
            .render(0, 0)
            .map_err(|error| segment_error(index, error))?;
        rendered.push((rgba, width, height));
    }
    let samples = rendered
        .iter()
        .map(|(rgba, width, height)| (rgba.as_slice(), *width, *height))
        .collect::<Vec<_>>();
    // Configured interval: paint the footer and split the hold, matching
    // raster.go once the 30fps product is no longer the admission count.
    super::gif_progress::encode_still_boards(&samples, None, None, interval_ms, None, progress, ink)
}

fn render_target_gif_inner(
    root: &TargetDiagram,
    mut options: Cow<'_, RenderOptions>,
    sketch: bool,
    interval_ms: u64,
    tween_scenarios: bool,
    progress: bool,
    ink: Option<[u8; 3]>,
    load: impl FnOnce(&mut Cow<'_, RenderOptions>) -> Result<(), ExportError>,
) -> Result<Vec<u8>, ExportError> {
    if interval_ms == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    let frames_30 = admit_gif_frames_per_board(interval_ms)?;
    options
        .custom_fonts
        .register()
        .map_err(ExportError::Render)?;
    root.validate_render_target().map_err(ExportError::Render)?;
    let boards = collect_boards(root)?;
    if frames_30.saturating_mul(boards.len()) > MAX_FRAMES
        && boards.iter().all(|board| {
            !board.has_tween_samples() && !board.has_grid_motion() && !board.has_paint_animation()
        })
    {
        load(&mut options)?;
        return encode_motionless_gif(&boards, &options, sketch, interval_ms, progress, ink);
    }
    let has_shared_camera = boards
        .iter()
        .any(|board| board.has_grid_motion() || board.has_layout_continuity());
    let mut cameras = if has_shared_camera {
        AnimationViewports::new(root, tween_scenarios)
    } else {
        AnimationViewports {
            groups: HashMap::new(),
            cameras: Vec::new(),
        }
    };
    let mut delays = Vec::new();
    let timeline = timeline(&boards, &cameras, interval_ms as i64, &mut delays)?;
    for (index, segment) in timeline.iter().enumerate() {
        if let Some(group) = segment.group {
            let frame = segment
                .frame
                .diagram
                .gif_world_bounds()
                .map_err(|error| segment_error(index, ExportError::Render(error)))?;
            let bounds = &mut cameras.cameras[group].bounds;
            *bounds = union(*bounds, frame);
        }
    }
    load(&mut options)?;
    let resources = Resources::for_gif(&options)?;
    let segment_count = timeline.len();
    let mut segments = Vec::with_capacity(segment_count);
    let mut canvas = [0, 0];
    let mut scratch = Vec::new();
    for (index, segment) in timeline.into_iter().enumerate() {
        let target = GifTarget::playback_frame(segment.frame.diagram, &mut scratch)
            .map_err(|error| segment_error(index, error))?;
        let camera = segment.group.map(|group| &mut cameras.cameras[group]);
        let minimum = camera.as_ref().map(|camera| camera.bounds);
        let animated = target.is_animated();
        let board = GifBoard::plan_target_with_resources(
            target,
            &options,
            sketch,
            segment_count,
            delays.len(),
            &resources,
            minimum,
        )
        .map_err(|error| match error {
            GifBoardPlanError::Scene(error) => {
                ExportError::Render(format!("GIF board {index} scene: {error}"))
            }
            GifBoardPlanError::FrameBounds(error) => segment_error(index, error),
        })?;
        let (width, height) = board.size();
        let [x, y] = minimum.map_or([0, 0], |bounds| {
            board.viewport_offset(bounds, options.scale.unwrap_or(1.0))
        });
        let bounds = [
            x,
            y,
            x.saturating_add(i64::from(width)),
            y.saturating_add(i64::from(height)),
        ];
        let frame_canvas = camera.map_or(bounds, |camera| {
            camera.canvas = union(camera.canvas, bounds);
            camera.canvas
        });
        let [w, h] = dimensions(frame_canvas);
        canvas[0] = canvas[0].max(w);
        canvas[1] = canvas[1].max(h);
        let [w, h] = canvas.map(|value| u32::try_from(value).unwrap_or(u32::MAX));
        validate_gif_normalized_footprint(w, h, delays.len())
            .map_err(|error| segment_error(index, error))?;
        let frames = render_segment(board, &segment, animated, progress)
            .map_err(|error| segment_error(index, error))?;
        segments.push((bounds, segment, frames));
    }

    let [width, height] = [
        u16::try_from(canvas[0])
            .map_err(|_| ExportError::Gif("GIF canvas width exceeds 65535 pixels".into()))?,
        u16::try_from(canvas[1])
            .map_err(|_| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?,
    ];
    if progress {
        let encoded = encode_playback_progress(
            segments,
            &cameras,
            &delays,
            width,
            height,
            options.as_ref(),
            ink,
        )?;
        if encoded.len() >= MAX_ENCODED_BYTES {
            return Err(ExportError::Gif(format!(
                "GIF encoded output exceeds the {MAX_ENCODED_BYTES}-byte limit"
            )));
        }
        return Ok(encoded);
    }
    let mut encoder = gif_encode::Encoder::new(delays.len(), true);
    for (bounds, segment, frames) in segments {
        let offset = frame_offset(bounds, segment.group, &cameras, width, height);
        let mut frames = frames.into_iter();
        let mut frame = frames
            .next()
            .expect("positive segment count")
            .quantized
            .expect("motionless GIF frames are quantized before encoding")
            .normalize([width, height], offset, 0);
        for &delay in &delays[segment.delays] {
            frame.delay = delay;
            encoder.write_frame(&frame);
            if encoder.encoded_len() >= MAX_ENCODED_BYTES {
                return Err(ExportError::Gif(format!(
                    "GIF encoded output exceeds the {MAX_ENCODED_BYTES}-byte limit"
                )));
            }
            if let Some(next) = frames.next() {
                frame = next
                    .quantized
                    .expect("motionless GIF frames are quantized before encoding")
                    .normalize([width, height], offset, 0);
            }
        }
    }
    Ok(encoder.finish())
}

fn segment_error(index: usize, error: ExportError) -> ExportError {
    ExportError::Render(format!("GIF board {index}: {error}"))
}

struct PlaybackRaster {
    quantized: Option<gif_quantize::QuantizedFrame>,
    rgba: Option<Vec<u8>>,
    size: [u32; 2],
}

fn frame_offset(
    bounds: Bounds,
    group: Option<usize>,
    cameras: &AnimationViewports,
    width: u16,
    height: u16,
) -> [u16; 2] {
    let group_bounds = group.map_or(bounds, |group| cameras.cameras[group].canvas);
    let [w, h] = dimensions(group_bounds);
    [
        ((i64::from(width) - w) / 2 + bounds[0] - group_bounds[0]) as u16,
        ((i64::from(height) - h) / 2 + bounds[1] - group_bounds[1]) as u16,
    ]
}

struct HeldPose {
    rgba: Vec<u8>,
    size: [u32; 2],
    offset: [u32; 2],
    matte: gif_progress::GifRasterMatte,
}

fn encode_playback_progress(
    segments: Vec<(Bounds, Segment<'_>, Vec<PlaybackRaster>)>,
    cameras: &AnimationViewports,
    delays: &[u16],
    width: u16,
    height: u16,
    options: &RenderOptions,
    ink: Option<[u8; 3]>,
) -> Result<Vec<u8>, ExportError> {
    let mut held = Vec::new();
    let mut owners = Vec::new();
    let mut starts = Vec::new();
    let mut elapsed = 0_u64;
    let mut last_board = None;
    for (bounds, segment, frames) in segments {
        if last_board.is_some() && last_board != Some(segment.board) && elapsed > 0 {
            starts.push(elapsed);
        }
        last_board = Some(segment.board);
        let offset = frame_offset(bounds, segment.group, cameras, width, height);
        let matte = super::gif_fill_matte(segment.frame.diagram.root_fill(), options);
        let mut rasters = frames.into_iter();
        let mut current = rasters.next().expect("positive segment count");
        let mut fresh = true;
        for &delay in &delays[segment.delays] {
            elapsed += u64::from(delay);
            if fresh {
                let owner = held.len();
                held.push(HeldPose {
                    rgba: current.rgba.take().expect("progress keeps the raster"),
                    size: current.size,
                    offset: [u32::from(offset[0]), u32::from(offset[1])],
                    matte,
                });
                owners.push(owner);
                fresh = false;
            } else {
                owners.push(*owners.last().expect("pose"));
            }
            if let Some(next) = rasters.next() {
                current = next;
                fresh = true;
            }
        }
    }
    let poses = held
        .iter()
        .map(|pose| gif_progress::OverlayPose {
            rgba: &pose.rgba,
            width: pose.size[0],
            height: pose.size[1],
            offset: pose.offset,
            matte: Some(pose.matte),
        })
        .collect::<Vec<_>>();
    gif_progress::encode_scheduled_progress(
        &poses,
        &owners,
        delays,
        [u32::from(width), u32::from(height)],
        &starts,
        ink,
    )
}

fn render_segment(
    mut board: GifBoard,
    segment: &Segment<'_>,
    animated: bool,
    keep_rgba: bool,
) -> Result<Vec<PlaybackRaster>, ExportError> {
    board.preflight()?;
    let count = if animated { segment.delays.len() } else { 1 };
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let timestamp = segment.frame.elapsed_ms * 1_000_000 + gif_animation_frame_time_ns(i)?;
        let (width, height, rgba) = board.render(i, timestamp)?;
        // Progress keeps RGBA and quantizes once in place_board. These indices
        // are discarded, so building them is a second median cut.
        let quantized = if keep_rgba {
            None
        } else {
            Some(gif_quantize::quantize(&rgba, width as u16))
        };
        frames.push(PlaybackRaster {
            quantized,
            rgba: keep_rgba.then_some(rgba),
            size: [width, height],
        });
    }
    Ok(frames)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn swatch(id: &str, fill: &str, x: i64) -> Value {
        json!({
            "id": id, "type": "rectangle", "width": 20, "height": 20,
            "pos": {"x": x, "y": 0}, "fill": fill, "opacity": 1
        })
    }

    fn target(value: Value) -> TargetDiagram {
        serde_json::from_value(value).unwrap()
    }

    fn decode(root: &TargetDiagram, interval: u64) -> (u16, Vec<(u16, Vec<u8>)>) {
        let options = RenderOptions {
            pad: 0.0,
            ..Default::default()
        };
        let result = render_target_gif(root, &options, false, interval, false, None).unwrap();
        let mut options = gif::DecodeOptions::new();
        options.set_color_output(gif::ColorOutput::RGBA);
        let mut reader = options.read_info(std::io::Cursor::new(result)).unwrap();
        let mut frames = Vec::new();
        while let Some(frame) = reader.read_next_frame().unwrap() {
            assert_eq!(frame.height, 20);
            assert_eq!(frame.buffer.len(), usize::from(frame.width) * 20 * 4);
            frames.push((frame.delay, frame.buffer.clone().into_owned()));
        }
        assert!(!frames.is_empty());
        (reader.width(), frames)
    }

    #[test]
    fn short_paint_reserves_time_for_midpoint_and_exact_endpoint() {
        // d2cli.TestShortGIFPaintTransition (41ms within a 50ms slot).
        let red = swatch("a", "#ff0000", 0);
        let step = json!({
            "root": {"label": "change"},
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 41,
            "tweenFrames": [
                {"shapes": [red]},
                {"shapes": [swatch("a", "#800080", 0)]}
            ]
        });
        let root = target(json!({"shapes": [red], "steps": [step]}));
        let (_, frames) = decode(&root, 50);
        let colors = |frames: &[(u16, Vec<u8>)]| {
            frames
                .iter()
                .map(|(delay, pixels)| (*delay, <[u8; 4]>::try_from(&pixels[..4]).unwrap()))
                .collect::<Vec<_>>()
        };
        let red = [255, 0, 0, 255];
        let purple = [128, 0, 128, 255];
        let blue = [0, 0, 255, 255];
        assert_eq!(colors(&frames), [(5, red), (3, purple), (2, blue)]);
        let (_, selected) = decode(root.steps().next().unwrap(), 50);
        assert_eq!(colors(&selected), [(3, red), (2, blue)]);
    }

    #[test]
    fn dense_paint_keeps_twenty_millisecond_samples_and_the_endpoint_hold() {
        // raster_test.go TestGIFDensePaintKeepsEndpointHold.
        let sample = json!({"shapes": [swatch("a", "#ff0000", 0)]});
        let board = target(json!({
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 1000,
            "tweenFrames": vec![sample; 60],
        }));
        let mut frames: Vec<_> = board.playback_frames(3000).collect();
        paint_frames(&mut frames, None);
        assert_eq!(
            frames.len(),
            51,
            "60 paint samples must fit as 50 pictures plus the hold"
        );
        for (i, frame) in frames.iter().take(50).enumerate() {
            assert!(frame.tween_sample);
            assert_eq!((frame.elapsed_ms, frame.duration_ms), (i as i64 * 20, 20));
        }
        let endpoint = frames[50];
        assert!(!endpoint.tween_sample);
        assert_eq!((endpoint.elapsed_ms, endpoint.duration_ms), (1000, 2000));
    }

    #[test]
    fn sparse_paint_keeps_the_authored_hold() {
        // raster_test.go TestSparseGIFPaintKeepsHeldPose.
        let frames = (0..6)
            .map(|i| json!({"shapes": [swatch("a", "#ff0000", i)]}))
            .collect::<Vec<_>>();
        let board = target(json!({
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 100,
            "tweenFrameEndsMS": [10, 20, 30, 80, 90, 100],
            "tweenFrames": frames,
        }));
        let samples = board.tween_samples().collect::<Vec<_>>();
        let mut shown: Vec<_> = board.playback_frames(500).collect();
        paint_frames(&mut shown, None);
        let at = |ms: i64| {
            shown
                .iter()
                .find(|frame| frame.elapsed_ms <= ms && ms < frame.elapsed_ms + frame.duration_ms)
                .map(|frame| frame.diagram)
        };
        assert!(std::ptr::eq(at(60).unwrap(), samples[3]));
    }

    #[test]
    fn uniform_paint_at_the_interval_keeps_twenty_millisecond_pictures() {
        // 200 ms at 60 fps is 12 samples. paintGIFFrames keeps ten 20 ms pictures.
        let sample = json!({"shapes": [swatch("a", "#ff0000", 0)]});
        let board = target(json!({
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 200,
            "tweenFrames": vec![sample; 12],
        }));
        let mut frames: Vec<_> = board.playback_frames(200).collect();
        paint_frames(&mut frames, None);
        assert_eq!(frames.len(), 10);
        assert!(frames.iter().all(|frame| frame.duration_ms == 20));
        assert!(!frames.last().unwrap().tween_sample);
        assert_eq!(frames.last().unwrap().elapsed_ms, 180);
    }

    #[test]
    fn grid_holds_keep_the_camera_of_a_shrinking_board() {
        // d2cli.gifViewports links a stationary successor in a grid sequence.
        let anchor = swatch("anchor", "red", 0);
        let wide = json!([anchor, swatch("departing", "blue", 40)]);
        let shrink = json!({
            "shapes": [anchor],
            "gridMotion": true,
            "tweenDurationMS": 60,
            "tweenFrameEndsMS": [16, 34, 60],
            "tweenFrames": [{"shapes": wide}, {"shapes": wide}, {"shapes": [anchor]}]
        });
        let root = target(json!({"shapes": wide, "steps": [shrink, {"shapes": [anchor]}]}));
        let (width, frames) = decode(&root, 60);
        assert_eq!(width, 60);
        assert_eq!(
            frames.iter().map(|(delay, _)| *delay).collect::<Vec<_>>(),
            [6, 2, 2, 2, 6]
        );
        for (_, pixels) in frames {
            assert_eq!(&pixels[..4], &[255, 0, 0, 255]);
            assert_eq!(&pixels[20 * 4..21 * 4], &[255, 255, 255, 255]);
        }
    }

    #[test]
    fn duration_links_a_scenario_to_its_drawable_sibling_not_its_parent() {
        // d2cli.gifViewports with tweenScenarios, and
        // TestGIFScenarioCameraFollowsDrawableSibling. Root sits at x=0.
        // First has no continuity, so it does not join the root. Second
        // continues and must join first (x=300), not the root. A layer under
        // second interrupts the chain, so third stays independent.
        let root = target(json!({
            "config": {"animateDuration": 80},
            "shapes": [swatch("root", "#ff0000", 0)],
            "scenarios": [
                {"name": "first", "shapes": [swatch("b", "#ff0000", 300)]},
                {
                    "name": "second",
                    "layoutContinuity": true,
                    "shapes": [swatch("b", "#ff0000", 380)],
                    "layers": [{"name": "child", "shapes": [swatch("c", "#0000ff", 0)]}]
                },
                {
                    "name": "third",
                    "layoutContinuity": true,
                    "shapes": [swatch("b", "#ff0000", 900)]
                }
            ]
        }));
        let (width, _) = decode(&root, 1000);
        assert_eq!(width, 100);
    }

    #[test]
    fn still_hold_is_one_graphic_control_not_thirty_fps() {
        // raster.go count: no route, no icon stream, rasterMovingUntil == 0.
        // A 1000 ms root and an 800 ms endpoint must not become 30 fps repeats.
        let red = swatch("a", "#ff0000", 0);
        let step = json!({
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 200,
            "tweenFrames": vec![json!({"shapes": [red.clone()]}); 5],
        });
        let root = target(json!({"shapes": [red], "steps": [step]}));
        let (_, frames) = decode(&root, 1000);
        let delays: Vec<_> = frames.iter().map(|(delay, _)| *delay).collect();
        assert_eq!(delays, [100, 4, 4, 4, 4, 4, 80]);
    }

    #[test]
    fn paint_period_hold_uses_the_thirty_fps_schedule() {
        // rasterMovingUntil stays open for style.animated, so the hold is
        // AnimationFrameCount rather than one graphic-control delay.
        let board = target(json!({
            "shapes": [{
                "id": "a", "type": "rectangle", "width": 20, "height": 20,
                "pos": {"x": 0, "y": 0}, "fill": "#ff0000", "opacity": 1,
                "animated": true
            }]
        }));
        let (_, frames) = decode(&board, 100);
        let delays: Vec<_> = frames.iter().map(|(delay, _)| *delay).collect();
        assert_eq!(delays, [3, 3, 4]);
    }

    #[test]
    fn progress_paints_the_footer_and_crops_changed_rectangles() {
        let red = swatch("a", "#ff0000", 0);
        let step = json!({
            "root": {"label": "change"},
            "shapes": [swatch("a", "#0000ff", 0)],
            "tweenDurationMS": 40,
            "tweenFrames": [
                {"shapes": [red.clone()]},
                {"shapes": [red.clone()]},
                {"shapes": [red.clone()]},
                {"shapes": [red.clone()]},
            ]
        });
        let root = target(json!({"shapes": [red.clone()], "steps": [step]}));
        let options = RenderOptions {
            pad: 0.0,
            ..Default::default()
        };
        let encoded = render_target_gif(&root, &options, false, 200, true, None).unwrap();
        let (width, height, frames) = gif_structure(&encoded);
        assert_eq!((width, height), (20, 30));
        assert!(frames.iter().any(|frame| frame.disposal == 1));
        assert!(frames.iter().any(|frame| frame.height < height));
    }

    struct GifFrame {
        height: u16,
        disposal: u8,
    }

    fn gif_structure(bytes: &[u8]) -> (u16, u16, Vec<GifFrame>) {
        let width = u16::from_le_bytes([bytes[6], bytes[7]]);
        let height = u16::from_le_bytes([bytes[8], bytes[9]]);
        let mut index = 13;
        if bytes[10] & 0x80 != 0 {
            index += 3 * (1usize << ((bytes[10] & 7) + 1));
        }
        let mut frames = Vec::new();
        let mut disposal = 0_u8;
        while index < bytes.len() {
            match bytes[index] {
                0x21 => {
                    if bytes[index + 1] == 0xF9 {
                        disposal = (bytes[index + 3] >> 2) & 7;
                    }
                    index += 2;
                    loop {
                        let size = usize::from(bytes[index]);
                        index += 1 + size;
                        if size == 0 {
                            break;
                        }
                    }
                }
                0x2C => {
                    frames.push(GifFrame {
                        height: u16::from_le_bytes([bytes[index + 7], bytes[index + 8]]),
                        disposal,
                    });
                    disposal = 0;
                    index += 10;
                    if bytes[index - 1] & 0x80 != 0 {
                        index += 3 * (1usize << ((bytes[index - 1] & 7) + 1));
                    }
                    index += 1;
                    loop {
                        let size = usize::from(bytes[index]);
                        index += 1 + size;
                        if size == 0 {
                            break;
                        }
                    }
                }
                _ => break,
            }
        }
        (width, height, frames)
    }
}
