// SPDX-License-Identifier: MPL-2.0
//! Sampled target playback from d2cli/raster.go and d2cli/gif_viewport.go.

use super::{
    ExportError, GIF_MAX_NORMALIZED_PIXELS, GifBoard, GifTarget, RenderOptions,
    append_gif_frame_delays, gif_animation_frame_time_ns, gif_encode, gif_frames_per_board,
    gif_progress, gif_quantize,
    paged_admission::{GifBoardPlanError, Resources},
    validate_gif_normalized_footprint,
};
use d2_rs_render::playback_icons::{self, Schedules};
use d2_rs_render::target::{TargetDiagram, playback::PlaybackFrame};
use d2_rs_render::{ShapeTranslation, VideoLayerRoute};
use std::borrow::Cow;
use std::collections::HashMap;

mod layer_camera;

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
    icons: Option<Schedules<'a>>,
    icon_clock: bool,
    zoom: Vec<layer_camera::Sample>,
    translations: Option<HashMap<String, ShapeTranslation>>,
}

impl Segment<'_> {
    fn extra_translation_slots(&self) -> usize {
        if self.translations.is_some() {
            (step_delay(self.frame) / 2).saturating_sub(self.delays.len())
        } else {
            0
        }
    }
}

fn timeline<'a>(
    root: &'a TargetDiagram,
    boards: &[&'a TargetDiagram],
    cameras: &AnimationViewports,
    interval: i64,
    automatic: bool,
    routes: Option<&GifLayerRoutes>,
    delays: &mut Vec<u16>,
) -> Result<Vec<Segment<'a>>, ExportError> {
    let mut frames = Vec::new();
    let mut pictures = Vec::new();
    let mut authored = routes.is_some().then(Vec::new);
    let mut board_indices = Vec::new();
    let mut previous: Option<&TargetDiagram> = None;
    let mut film_ms = 0;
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
        for &original in &frames {
            let mut frame = original;
            if let Some((route, movement_ms)) = route_for_frame(routes, board_index, frame) {
                frame.duration_ms = frame.duration_ms.max(route.duration_ms(movement_ms));
            }
            film_ms += frame.duration_ms;
            if step_delay(frame) == 0 {
                continue;
            }
            if pictures.len() == MAX_FRAMES {
                return Err(ExportError::Render(format!(
                    "GIF animation exceeds the {MAX_FRAMES}-frame limit"
                )));
            }
            pictures.push(frame);
            if let Some(authored) = &mut authored {
                authored.push(original);
            }
            board_indices.push(board_index);
        }
        previous = Some(board);
    }
    let steady = boards.len() == 1 && !boards[0].has_tween_samples();
    if automatic && !steady {
        let minimum = boards
            .iter()
            .map(|board| playback_icons::longest_explicit_period(board))
            .fold(0.0_f64, f64::max);
        if minimum > 0.0 {
            let last = pictures.last_mut().expect("drawable boards have a hold");
            let missing_ms =
                (minimum.next_down() * 1000.0).ceil() - (film_ms - last.duration_ms) as f64;
            if missing_ms > (MAX_FRAMES / 30 * 1000) as f64 {
                return Err(ExportError::Render(format!(
                    "GIF loop needs {} seconds for its slowest icon rate, exceeding the {MAX_FRAMES}-frame limit; use SVG for continuous playback",
                    super::gif_loop::go_fmt_g(minimum)
                )));
            }
            let extension = (missing_ms as i64 - last.duration_ms).max(0);
            last.duration_ms += extension;
            film_ms += extension;
        }
    }
    let mut schedules =
        playback_icons::plan_scenes(root, authored.as_deref().unwrap_or(&pictures), 0);
    let mut timeline = Vec::with_capacity(pictures.len());
    let mut index = 0;
    while index < pictures.len() {
        let source = index;
        let mut frame = pictures[index];
        let board_index = board_indices[index];
        let board = boards[board_index];
        let icons = schedules.get_mut(index).and_then(Option::take);
        index += 1;
        let mut translations = None;
        let mut samples = 1;
        // A rigid tween uses one scene sampled on the encoded GIF clock.
        // Active icon streams still need the original pictures and routes.
        if frame.tween_sample
            && (source == 0 || board_indices[source - 1] != board_index)
            && icons.is_none()
            && cameras.group(board).is_some()
            && let Some(tracks) = board.translation_tracks()
        {
            while pictures[index].tween_sample {
                index += 1;
            }
            samples = index - source;
            frame = PlaybackFrame {
                diagram: board.tween_samples().next().expect("translation samples"),
                elapsed_ms: 0,
                duration_ms: pictures[index].elapsed_ms,
                uniform_start_ms: None,
                tween_sample: true,
            };
            translations = Some(tracks);
        }
        let icon_clock = icons.is_some() || steady && frame.diagram.has_icon_animation();
        let route = route_for_frame(routes, board_index, frame);
        let delay = step_delay(frame);
        let mut count = if frame.tween_sample {
            samples.min((delay / 2).max(1))
        } else if route.is_some()
            || icons.is_some()
            || frame.diagram.has_paint_animation()
            || steady && playback_icons::moving_until_ms(frame.diagram, None) != 0
        {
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
        let zoom = route.map_or_else(Vec::new, |(route, movement_ms)| {
            layer_camera::samples(route, movement_ms, frame.duration_ms, &delays[start..])
        });
        timeline.push(Segment {
            frame,
            group: cameras.group(frame.diagram),
            delays: start..delays.len(),
            board: board_index,
            icons,
            icon_clock,
            zoom,
            translations,
        });
    }
    if let Some(authored) = authored {
        // The icon streams inherit on the authored board clock. Extend only
        // the scene's schedule, and let the camera revisit endpoints at time zero.
        if timeline.iter().any(|segment| !segment.zoom.is_empty())
            && timeline.iter().any(|segment| {
                !segment.frame.tween_sample
                    && segment.frame.elapsed_ms > 0
                    && segment.icons.is_some()
            })
        {
            let camera_icons = playback_icons::plan_scenes(root, &authored, 1);
            let endpoints = authored
                .iter()
                .zip(camera_icons)
                .filter_map(|(frame, icons)| (!frame.tween_sample).then_some(icons));
            for (segment, icons) in timeline
                .iter_mut()
                .filter(|segment| !segment.frame.tween_sample)
                .zip(endpoints)
            {
                segment.icons = icons;
            }
        }
        for segment in &mut timeline {
            if let Some(icons) = &mut segment.icons {
                let end = segment.frame.elapsed_ms + segment.frame.duration_ms;
                for schedule in icons.values_mut() {
                    schedule.duration_ms = end - schedule.start_ms;
                    schedule.film_ms = end;
                }
            }
        }
    }
    for board in boards {
        playback_icons::validate_loop_duration(board, film_ms).map_err(ExportError::Render)?;
    }
    Ok(timeline)
}

/// d2cli.densifyGIFTranslations apportions spare samples across moving
/// segments, in proportion to each segment's room for two-centisecond frames.
fn densify_translations(
    timeline: &mut [Segment<'_>],
    delays: &mut Vec<u16>,
    spare: usize,
) -> Result<(), ExportError> {
    let wanted = timeline
        .iter()
        .map(Segment::extra_translation_slots)
        .sum::<usize>();
    let extra = wanted.min(spare);
    if extra == 0 {
        return Ok(());
    }
    let mut dense = Vec::with_capacity(delays.len() + extra);
    let mut requested = 0_u64;
    let mut assigned = 0;
    for segment in timeline {
        let start = dense.len();
        if segment.translations.is_some() {
            requested += segment.extra_translation_slots() as u64;
            let next = (extra as u64 * requested / wanted as u64) as usize;
            let count = segment.delays.len() + next - assigned;
            append_gif_frame_delays(&mut dense, step_delay(segment.frame), count)?;
            assigned = next;
        } else {
            dense.extend_from_slice(&delays[segment.delays.clone()]);
        }
        segment.delays = start..dense.len();
    }
    *delays = dense;
    Ok(())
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

/// Linked routes indexed by authored board, including the return to the first.
pub struct GifLayerRoutes {
    departures: Vec<Option<VideoLayerRoute>>,
    movement_ms: i64,
}

pub fn gif_layer_routes(
    root: &TargetDiagram,
    board_path: &[String],
    movement_ms: i64,
) -> Result<Option<GifLayerRoutes>, ExportError> {
    if movement_ms <= 0 {
        return Ok(None);
    }
    let frames = collect_boards(root)?
        .into_iter()
        .map(|diagram| PlaybackFrame {
            diagram,
            uniform_start_ms: None,
            elapsed_ms: 0,
            duration_ms: 0,
            tween_sample: false,
        })
        .collect::<Vec<_>>();
    let mut departures = d2_rs_render::video_layer_departures(root, &frames, board_path);
    if let Some(last) = departures.last_mut() {
        *last = d2_rs_render::video_layer_return_route(root, &frames, board_path);
    }
    Ok(departures
        .iter()
        .any(Option::is_some)
        .then_some(GifLayerRoutes {
            departures,
            movement_ms,
        }))
}

fn route_for_frame<'a>(
    routes: Option<&'a GifLayerRoutes>,
    board: usize,
    frame: PlaybackFrame<'_>,
) -> Option<(&'a VideoLayerRoute, i64)> {
    let routes = routes.filter(|_| !frame.tween_sample)?;
    Some((routes.departures[board].as_ref()?, routes.movement_ms))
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
    if interval_ms == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    let movement = root.animate_duration().filter(|duration| *duration > 0);
    let routes = match movement {
        Some(duration) => gif_layer_routes(root, &[], duration)?,
        None => None,
    };
    render_target_gif_inner(
        root,
        Cow::Borrowed(options),
        sketch,
        interval_ms,
        movement.is_some(),
        routes.as_ref(),
        progress,
        ink,
        |_| Ok(()),
    )
}

/// Resolves source images for a GIF rooted at the document's first board.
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
    let routes = match root
        .animate_duration()
        .filter(|duration| tween_scenarios && *duration > 0)
    {
        Some(duration) => gif_layer_routes(root, &[], duration)?,
        None => None,
    };
    render_target_gif_with_assets_and_routes(
        root,
        options,
        sketch,
        interval_ms,
        tween_scenarios,
        routes.as_ref(),
        progress,
        ink,
        load,
    )
}

/// Resolves source images after admitting the sampled frame schedule.
/// `tween_scenarios` is d2cli's `layers.duration > 0`: scenario cameras follow
/// ScenarioPredecessors instead of the parent board.
/// A zero interval requests the automatic GIF loop.
pub fn render_target_gif_with_assets_and_routes(
    root: &TargetDiagram,
    options: RenderOptions,
    sketch: bool,
    interval_ms: u64,
    tween_scenarios: bool,
    routes: Option<&GifLayerRoutes>,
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
        routes,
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
            target,
            options,
            sketch,
            total,
            total,
            &resources,
            None,
            Some(diagram),
            None,
            None,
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
    routes: Option<&GifLayerRoutes>,
    progress: bool,
    ink: Option<[u8; 3]>,
    load: impl FnOnce(&mut Cow<'_, RenderOptions>) -> Result<(), ExportError>,
) -> Result<Vec<u8>, ExportError> {
    let automatic = interval_ms == 0;
    let interval_ms = if automatic { 1000 } else { interval_ms };
    let frames_30 = admit_gif_frames_per_board(interval_ms)?;
    options
        .custom_fonts
        .register()
        .map_err(ExportError::Render)?;
    root.validate_render_target().map_err(ExportError::Render)?;
    let boards = collect_boards(root)?;
    let has_icons = boards.iter().any(|board| board.has_icon_animation());
    if frames_30.saturating_mul(boards.len()) > MAX_FRAMES
        && !has_icons
        && routes.is_none()
        && !root.has_annotation_boards()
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
    let mut timeline = timeline(
        root,
        &boards,
        &cameras,
        interval_ms as i64,
        automatic,
        routes,
        &mut delays,
    )?;
    for (index, segment) in timeline.iter().enumerate() {
        if let Some(group) = segment.group {
            let bounds = &mut cameras.cameras[group].bounds;
            let mut include = |diagram: &TargetDiagram| -> Result<(), ExportError> {
                let frame = diagram
                    .gif_world_bounds()
                    .map_err(|error| segment_error(index, ExportError::Render(error)))?;
                *bounds = union(*bounds, frame);
                Ok(())
            };
            if segment.translations.is_some() {
                for sample in boards[segment.board].tween_samples() {
                    include(sample)?;
                }
            } else {
                include(segment.frame.diagram)?;
            }
        }
    }
    load(&mut options)?;
    let resources = Resources::for_gif(&options)?;
    let extra_paints = timeline
        .iter()
        .map(|segment| segment.zoom.len())
        .sum::<usize>();
    let base_frames = delays.len();
    let paint_count = base_frames + extra_paints;
    let has_zoom = extra_paints != 0;
    let sparse = timeline
        .iter()
        .any(|segment| segment.extra_translation_slots() > 0);
    let premeasure = has_zoom || sparse;
    let exact_segments = if has_zoom {
        let mut indices = vec![None; boards.len()];
        for (index, segment) in timeline.iter().enumerate() {
            if !segment.frame.tween_sample {
                indices[segment.board] = Some(index);
            }
        }
        indices
    } else {
        Vec::new()
    };
    let build_count = if premeasure {
        layer_camera::scene_build_count(&timeline, &exact_segments, routes)
    } else {
        timeline.len()
    };
    let mut segments = Vec::with_capacity(timeline.len());
    let mut placements = Vec::new();
    let mut canvas = [0, 0];
    let mut scratch = Vec::new();
    let camera_bounds = cameras
        .cameras
        .iter()
        .map(|camera| camera.bounds)
        .collect::<Vec<_>>();
    let mut cache = layer_camera::SceneCache::default();
    let mut build_board = |index, segment: &Segment<'_>| -> Result<_, ExportError> {
        let target = GifTarget::playback_frame(segment.frame.diagram, &mut scratch)
            .map_err(|error| segment_error(index, error))?;
        let animated = target.is_animated();
        let board = GifBoard::plan_target_with_resources(
            target,
            &options,
            sketch,
            build_count,
            paint_count.max(build_count),
            &resources,
            segment.group.map(|group| camera_bounds[group]),
            Some(segment.frame.diagram),
            segment.icons.as_ref(),
            segment.translations.as_ref(),
        )
        .map_err(|error| match error {
            GifBoardPlanError::Scene(error) => {
                ExportError::Render(format!("GIF board {index} scene: {error}"))
            }
            GifBoardPlanError::FrameBounds(error) => segment_error(index, error),
        })?;
        Ok((board, animated))
    };
    let mut measure = |index, segment: &Segment<'_>, board: &GifBoard| {
        let camera = segment
            .group
            .map(|group| &mut cameras.cameras[group].canvas);
        let minimum = segment.group.map(|group| camera_bounds[group]);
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
        let frame_canvas = camera.map_or(bounds, |canvas| {
            *canvas = union(*canvas, bounds);
            *canvas
        });
        let [w, h] = dimensions(frame_canvas);
        canvas[0] = canvas[0].max(w);
        canvas[1] = canvas[1].max(h);
        let [w, h] = canvas.map(|value| u32::try_from(value).unwrap_or(u32::MAX));
        let height = if premeasure && progress {
            let height = h.saturating_add(gif_progress::footer_height(w, h));
            if height > 32_768 {
                return Err(ExportError::Render(
                    "GIF progress footer exceeds the 32768-pixel height limit".into(),
                ));
            }
            height
        } else {
            h
        };
        validate_gif_normalized_footprint(w, height, base_frames)
            .map_err(|error| segment_error(index, error))?;
        Ok(bounds)
    };
    if premeasure {
        placements.reserve(timeline.len());
        for (index, segment) in timeline.iter().enumerate() {
            let board = cache.load(index, || build_board(index, segment))?;
            let board = board.0.borrow();
            let bounds = measure(index, segment, &board)?;
            placements.push((bounds, board.camera_geometry()));
        }
        if has_zoom && canvas[0] * canvas[1] > 2 * 1024 * 1024 {
            return Err(ExportError::Render(
                "GIF layer zoom canvas exceeds the 2097152-pixel frame limit".into(),
            ));
        }
        let size = canvas_size(canvas)?;
        if sparse {
            let [w, h] = size.map(u32::from);
            let footer = if progress {
                gif_progress::footer_height(w, h)
            } else {
                0
            };
            let pixels = i64::from(w) * i64::from(h + footer);
            let capacity = (GIF_MAX_NORMALIZED_PIXELS / pixels).min(MAX_FRAMES as i64) as usize;
            densify_translations(
                &mut timeline,
                &mut delays,
                capacity.saturating_sub(base_frames),
            )?;
        }
        let paint_count = delays.len() + extra_paints;
        let mut load_board = |index| -> Result<_, ExportError> {
            let board = cache.load(index, || build_board(index, &timeline[index]))?;
            board.0.borrow_mut().set_paint_count(paint_count);
            Ok(board)
        };
        let framing = placements
            .iter()
            .zip(&timeline)
            .map(|((bounds, geometry), segment)| {
                let offset = frame_offset(*bounds, segment.group, &cameras, size[0], size[1]);
                geometry.placement(offset.map(f64::from))
            })
            .collect::<Vec<_>>();
        for (index, segment) in timeline.iter().enumerate() {
            let board = load_board(index)?;
            let mut frames = render_segment(
                &mut board.0.borrow_mut(),
                segment,
                board.1,
                &delays[segment.delays.clone()],
                progress,
            )
            .map_err(|error| segment_error(index, error))?;
            drop(board);
            if !segment.zoom.is_empty() {
                layer_camera::render_samples(
                    &mut frames,
                    segment,
                    routes.expect("zoom samples have a route"),
                    &boards,
                    &exact_segments,
                    &framing,
                    size,
                    &delays[segment.delays.clone()],
                    &options,
                    progress,
                    &mut load_board,
                )
                .map_err(|error| segment_error(index, error))?;
            }
            segments.push((placements[index].0, segment, frames));
        }
    } else {
        for (index, segment) in timeline.iter().enumerate() {
            let (mut board, animated) = build_board(index, segment)?;
            let bounds = measure(index, segment, &board)?;
            let frames = render_segment(
                &mut board,
                segment,
                animated,
                &delays[segment.delays.clone()],
                progress,
            )
            .map_err(|error| segment_error(index, error))?;
            segments.push((bounds, segment, frames));
        }
    }

    let [width, height] = canvas_size(canvas)?;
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
        let normalize = |raster: PlaybackRaster| {
            let offset = if raster.zoom_matte.is_some() {
                [0, 0]
            } else {
                offset
            };
            raster
                .quantized
                .expect("raster was quantized")
                .normalize([width, height], offset, 0)
        };
        let mut frame = normalize(frames.next().expect("positive segment count"));
        for &delay in &delays[segment.delays.clone()] {
            frame.delay = delay;
            encoder.write_frame(&frame);
            if encoder.encoded_len() >= MAX_ENCODED_BYTES {
                return Err(ExportError::Gif(format!(
                    "GIF encoded output exceeds the {MAX_ENCODED_BYTES}-byte limit"
                )));
            }
            if let Some(next) = frames.next() {
                frame = normalize(next);
            }
        }
    }
    Ok(encoder.finish())
}

fn canvas_size([width, height]: [i64; 2]) -> Result<[u16; 2], ExportError> {
    Ok([
        u16::try_from(width)
            .map_err(|_| ExportError::Gif("GIF canvas width exceeds 65535 pixels".into()))?,
        u16::try_from(height)
            .map_err(|_| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?,
    ])
}

fn segment_error(index: usize, error: ExportError) -> ExportError {
    ExportError::Render(format!("GIF board {index}: {error}"))
}

struct PlaybackRaster {
    quantized: Option<gif_quantize::QuantizedFrame>,
    rgba: Option<Vec<u8>>,
    size: [u32; 2],
    zoom_matte: Option<gif_progress::GifRasterMatte>,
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
    segments: Vec<(Bounds, &Segment<'_>, Vec<PlaybackRaster>)>,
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
        for &delay in &delays[segment.delays.clone()] {
            elapsed += u64::from(delay);
            if fresh {
                let owner = held.len();
                held.push(HeldPose {
                    rgba: current.rgba.take().expect("progress keeps the raster"),
                    size: current.size,
                    offset: current.zoom_matte.map_or(offset.map(u32::from), |_| [0, 0]),
                    matte: current.zoom_matte.unwrap_or(matte),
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
    board: &mut GifBoard,
    segment: &Segment<'_>,
    animated: bool,
    delays: &[u16],
    keep_rgba: bool,
) -> Result<Vec<PlaybackRaster>, ExportError> {
    board.preflight()?;
    let translating = segment.translations.is_some();
    let moving_until = if animated || translating || !segment.zoom.is_empty() {
        i64::MAX
    } else if segment.icon_clock && delays.len() > 1 {
        playback_icons::moving_until_ms(segment.frame.diagram, segment.icons.as_ref())
    } else {
        0
    };
    let mut frames = Vec::new();
    let mut elapsed = segment.frame.elapsed_ms;
    for (i, &delay) in delays[..delays.len() - segment.zoom.len()]
        .iter()
        .enumerate()
    {
        let timestamp = if segment.icon_clock || translating {
            elapsed * 1_000_000
        } else {
            segment.frame.elapsed_ms * 1_000_000 + gif_animation_frame_time_ns(i)?
        };
        let (width, height, rgba) = board.render(i, timestamp)?;
        frames.push(PlaybackRaster::new([width, height], rgba, keep_rgba, None));
        // Paint the first static pose once, then reuse it over the remaining
        // delays while the progress overlay continues ticking.
        if elapsed >= moving_until {
            break;
        }
        elapsed += i64::from(delay) * 10;
    }
    Ok(frames)
}

impl PlaybackRaster {
    fn new(
        size: [u32; 2],
        rgba: Vec<u8>,
        keep_rgba: bool,
        zoom_matte: Option<gif_progress::GifRasterMatte>,
    ) -> Self {
        // Progress keeps RGBA and quantizes once in place_board. These indices
        // are discarded, so building them is a second median cut.
        let quantized = if keep_rgba {
            None
        } else {
            Some(gif_quantize::quantize(&rgba, size[0] as u16))
        };
        Self {
            quantized,
            rgba: keep_rgba.then_some(rgba),
            size,
            zoom_matte,
        }
    }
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
    fn sparse_translation_paints_each_centisecond_pair() {
        // d2cli.TestRasterInterpolationOfSparseSubpixelMotion supplies two
        // tween poses and gets 50 distinct pictures over the one-second move.
        let start = swatch("a", "#ff0000", 0);
        let mut midpoint = swatch("a", "#ff0000", 3);
        midpoint["motionOffset"] = json!({"x": -0.5, "y": 0});
        let end = swatch("a", "#ff0000", 5);
        let make_root = |frame_ends: Value| {
            target(json!({
                "shapes": [start],
                "steps": [{
                    "shapes": [end],
                    "layoutContinuity": true,
                    "tweenDurationMS": 1000,
                    "tweenFrameEndsMS": frame_ends,
                    "tweenFrames": [{"shapes": [start]}, {"shapes": [midpoint]}]
                }]
            }))
        };
        let (width, frames) = decode(&make_root(Value::Null), 1200);
        assert_eq!(width, 25);
        assert_eq!(frames.len(), 52);
        assert_eq!(frames[0].0, 120);
        assert_eq!(frames[51].0, 20);
        assert!(frames[1..51].iter().all(|frame| frame.0 == 2));
        let poses: std::collections::HashSet<_> =
            frames[1..51].iter().map(|frame| &frame.1).collect();
        assert_eq!(poses.len(), 50);

        let (_, held) = decode(&make_root(json!([500, 1000])), 1200);
        let delays: Vec<_> = held.iter().map(|frame| frame.0).collect();
        assert_eq!(delays, [120, 50, 50, 20]);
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
