// SPDX-License-Identifier: MPL-2.0
//! Sampled target playback from d2cli/raster.go and d2cli/gif_viewport.go.

use super::{
    ExportError, GifBoard, GifTarget, RenderOptions, append_gif_frame_delays,
    gif_animation_frame_time_ns, gif_encode, gif_frames_per_board, gif_quantize,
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

fn paint_frames(frames: &mut Vec<PlaybackFrame<'_>>, previous: Option<&TargetDiagram>) {
    if !frames.iter().any(|frame| step_delay(*frame) == 1) {
        return;
    }
    let mut end = *frames.last().expect("step endpoint");
    let slot = end.elapsed_ms + end.duration_ms;
    let ticks = (slot + 9) / 10;
    let capacity = (ticks / 2).max(1) as usize;
    frames.retain(|frame| step_delay(*frame) != 0);
    if capacity == 1 {
        frames.clear();
        end.elapsed_ms = 0;
        end.duration_ms = slot;
        frames.push(end);
        return;
    }
    if frames.len() > capacity
        && previous.is_some_and(|board| board.same_gif_appearance(frames[0].diagram))
    {
        // Its starting picture already occupied the previous board slot.
        frames.remove(0);
    }
    if frames.len() > capacity {
        let intervals = capacity - 1;
        for i in 0..capacity {
            let index = (i * (frames.len() - 1) + intervals / 2) / intervals;
            frames[i] = frames[index];
        }
        frames.truncate(capacity);
    }
    let mut start = 0;
    for i in 0..frames.len() {
        let next = frames.get(i + 1).map_or(slot, |next| {
            let remaining = (frames.len() - i - 1) as i64;
            10 * (start / 10 + 2).max((next.elapsed_ms / 10).min(ticks - 2 * remaining))
        });
        frames[i].elapsed_ms = start;
        frames[i].duration_ms = next - start;
        start = next;
    }
}

struct Segment<'a> {
    frame: PlaybackFrame<'a>,
    group: Option<usize>,
    delays: std::ops::Range<usize>,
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
    for &board in boards {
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
            let mut count = if frame.tween_sample {
                1
            } else {
                gif_frames_per_board(frame.duration_ms as u64)?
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
pub fn render_target_gif(
    root: &TargetDiagram,
    options: &RenderOptions,
    sketch: bool,
    interval_ms: u64,
) -> Result<Vec<u8>, ExportError> {
    render_target_gif_inner(
        root,
        Cow::Borrowed(options),
        sketch,
        interval_ms,
        root.animate_duration().is_some_and(|duration| duration > 0),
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
    load: impl FnOnce(&mut RenderOptions) -> Result<(), String>,
) -> Result<Vec<u8>, ExportError> {
    render_target_gif_inner(
        root,
        Cow::Owned(options),
        sketch,
        interval_ms,
        tween_scenarios,
        |options| load(options.to_mut()).map_err(ExportError::Render),
    )
}

/// The per-board frame ceiling applies before collecting boards or loading assets.
pub fn admit_gif_frames_per_board(interval_ms: u64) -> Result<usize, ExportError> {
    let frames = gif_frames_per_board(interval_ms)?;
    if frames > MAX_FRAMES {
        return Err(ExportError::Render(format!(
            "GIF requires {frames} frames per board, exceeding the {MAX_FRAMES}-frame limit"
        )));
    }
    Ok(frames)
}

fn render_target_gif_inner(
    root: &TargetDiagram,
    mut options: Cow<'_, RenderOptions>,
    sketch: bool,
    interval_ms: u64,
    tween_scenarios: bool,
    load: impl FnOnce(&mut Cow<'_, RenderOptions>) -> Result<(), ExportError>,
) -> Result<Vec<u8>, ExportError> {
    if interval_ms == 0 {
        return Err(ExportError::Gif(
            "GIF animation interval must be positive".into(),
        ));
    }
    admit_gif_frames_per_board(interval_ms)?;
    options
        .custom_fonts
        .register()
        .map_err(ExportError::Render)?;
    root.validate_render_target().map_err(ExportError::Render)?;
    let boards = collect_boards(root)?;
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
        let frames = render_segment(board, &segment, animated)
            .map_err(|error| segment_error(index, error))?;
        segments.push((bounds, segment, frames));
    }

    let [width, height] = [
        u16::try_from(canvas[0])
            .map_err(|_| ExportError::Gif("GIF canvas width exceeds 65535 pixels".into()))?,
        u16::try_from(canvas[1])
            .map_err(|_| ExportError::Gif("GIF canvas height exceeds 65535 pixels".into()))?,
    ];
    let mut encoder = gif_encode::Encoder::new(delays.len(), true);
    for (bounds, segment, frames) in segments {
        let group = segment
            .group
            .map_or(bounds, |group| cameras.cameras[group].canvas);
        let [w, h] = dimensions(group);
        let offset = [
            ((i64::from(width) - w) / 2 + bounds[0] - group[0]) as u16,
            ((i64::from(height) - h) / 2 + bounds[1] - group[1]) as u16,
        ];
        let mut frames = frames.into_iter();
        let mut frame =
            frames
                .next()
                .expect("positive segment count")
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
                frame = next.normalize([width, height], offset, 0);
            }
        }
    }
    Ok(encoder.finish())
}

fn segment_error(index: usize, error: ExportError) -> ExportError {
    ExportError::Render(format!("GIF board {index}: {error}"))
}

fn render_segment(
    mut board: GifBoard,
    segment: &Segment<'_>,
    animated: bool,
) -> Result<Vec<gif_quantize::QuantizedFrame>, ExportError> {
    board.preflight()?;
    let count = if animated { segment.delays.len() } else { 1 };
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let timestamp = segment.frame.elapsed_ms * 1_000_000 + gif_animation_frame_time_ns(i)?;
        let (width, _, rgba) = board.render(i, timestamp)?;
        frames.push(gif_quantize::quantize(&rgba, width as u16));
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
        let result = render_target_gif(root, &options, false, interval).unwrap();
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
        assert_eq!(
            colors(&frames),
            [(2, red), (3, red), (3, purple), (2, blue)]
        );
        let (_, selected) = decode(root.steps().next().unwrap(), 50);
        assert_eq!(colors(&selected), [(3, red), (2, blue)]);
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
            [3, 3, 2, 2, 2, 3, 3]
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
}
