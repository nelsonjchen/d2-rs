// SPDX-License-Identifier: MPL-2.0
//! Display-clock video timeline from D2 v0.10.1 `d2cli/video_frames.go`.
//!
//! Step tweens, scenarios, and timed layer routes sample at 60 fps. Linked
//! layer camera legs use the same route timing as `planVideo`. A caption or
//! note hold uses the board's reading time as the interval floor.

use d2_rs_export::{AnimationViewports, VideoScene, VideoSceneBuilder};
use d2_rs_render::target::TargetDiagram;
use d2_rs_render::target::playback::PlaybackFrame;
use std::sync::Arc;

use super::{
    HeldFrame, NANOS_PER_MILLI, NANOS_PER_SECOND, VIDEO_FPS, VIDEO_MAX_DURATION_NANOS,
    VIDEO_MAX_HEIGHT, VIDEO_MAX_TOTAL_PIXELS, VIDEO_MAX_WIDTH, VIDEO_MIN_SIDE, VideoOptions,
    frame_instant_ns, video_frame_count,
};

const PROGRESS_HEIGHT: i32 = 6;
const PROGRESS_GAP: i32 = 8;
const PROGRESS_TRACK_OPACITY: f64 = 0.24;

pub(super) struct DisplayRequest<'a> {
    pub root: &'a TargetDiagram,
    pub options: &'a d2_rs_render::RenderOptions,
    pub sketch: bool,
    pub progress: bool,
    pub progress_color: Option<&'a str>,
    pub layer_duration_ms: i64,
    pub board_path: &'a [String],
}

struct Segment {
    /// Index of the built scene for this pose.
    scene: usize,
    /// Playback frame this pose was planned from.
    source: usize,
    start_ns: u128,
    end_ns: u128,
    elapsed_ns: u128,
    /// Non-zero while the pose must be painted on every tick.
    moving_until_ns: u128,
    group: Option<usize>,
    tween_sample: bool,
    /// Board owner, so incoming samples share the following board's gap.
    owner: usize,
    /// Camera route occupying the end of this segment. Empty when absent.
    route: Option<d2_rs_render::VideoLayerRoute>,
    route_ns: u128,
    movement_ms: i64,
    /// Rigid translations of the first sample, when the tween collapsed.
    translations: Option<std::collections::HashMap<String, d2_rs_render::ShapeTranslation>>,
}

struct Planned {
    segments: Vec<Segment>,
    period_ns: u128,
    duration_ns: u128,
    frames: u32,
    finish_on_last: bool,
    last_start_ns: u128,
}

struct Placement {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

struct Framing {
    output_w: u32,
    output_h: u32,
    content_w: u32,
    content_h: u32,
    margin_x: i32,
    margin_y: i32,
    art_height: i32,
    line_height: i32,
    scale: f64,
    placements: Vec<Placement>,
    /// Shared camera canvas for a viewport group. `None` centers the board alone.
    group_canvas: Vec<Option<(u32, u32)>>,
}

pub(super) fn render(
    request: &DisplayRequest<'_>,
    video: &VideoOptions,
) -> Result<Vec<HeldFrame>, String> {
    let interval_ms = i64::try_from(video.interval_ms).unwrap_or(i64::MAX);
    if interval_ms <= 0 {
        return Err("animation interval must be positive".into());
    }
    let requested_ns = video
        .duration
        .map(|duration| duration.as_nanos())
        .filter(|nanos| *nanos > 0);
    if let Some(nanos) = requested_ns
        && nanos > VIDEO_MAX_DURATION_NANOS
    {
        return Err("video duration must be between zero and 1h0m0s".into());
    }
    request
        .root
        .validate_render_target()
        .map_err(|error| error.to_string())?;

    let frames = board_frames(request.root, interval_ms);
    if frames.is_empty() {
        return Err("video requires at least one renderable board".into());
    }
    let mut planned = plan_segments(
        request.root,
        &frames,
        request.board_path,
        request.layer_duration_ms,
        requested_ns,
    )?;
    let scenes = build_scenes(request, &frames, &planned)?;
    for (segment, scene) in planned.segments.iter_mut().zip(&scenes) {
        if scene.animated {
            segment.moving_until_ns = segment.end_ns.saturating_sub(segment.start_ns);
        }
    }
    let framing = frame_sizes(&planned, &scenes, video, request.progress)?;
    let coded = coded_sample_count(&planned);
    let pixels = i64::from(framing.output_w) * i64::from(framing.output_h);
    if pixels > 0 && i64::from(coded) > VIDEO_MAX_TOTAL_PIXELS / pixels {
        return Err(format!(
            "video canvas {}x{} over {coded} coded samples exceeds the {VIDEO_MAX_TOTAL_PIXELS} cumulative-pixel limit; reduce --video-size, --scale, or --video-duration",
            framing.output_w, framing.output_h
        ));
    }
    let ink = progress_ink(request.progress, request.progress_color)?;
    let gaps = if ink.is_some() {
        progress_gaps(&planned, framing.output_w, framing.line_height)
    } else {
        Vec::new()
    };
    paint(&planned, &scenes, &framing, ink, &gaps)
}

fn board_frames(root: &TargetDiagram, interval_ms: i64) -> Vec<PlaybackFrame<'_>> {
    let mut frames = Vec::new();
    walk_boards(root, interval_ms, &mut frames);
    frames
}

fn walk_boards<'a>(
    board: &'a TargetDiagram,
    interval_ms: i64,
    frames: &mut Vec<PlaybackFrame<'a>>,
) {
    if !board.is_folder_only() {
        frames.extend(board.playback_frames(interval_ms));
    }
    for child in board.layers().chain(board.scenarios()).chain(board.steps()) {
        walk_boards(child, interval_ms, frames);
    }
}

fn plan_segments(
    root: &TargetDiagram,
    frames: &[PlaybackFrame<'_>],
    board_path: &[String],
    layer_duration_ms: i64,
    requested_ns: Option<u128>,
) -> Result<Planned, String> {
    let departures = if layer_duration_ms > 0 {
        d2_rs_render::video_layer_departures(root, frames, board_path)
    } else {
        Vec::new()
    };
    let viewports = AnimationViewports::new(root, layer_duration_ms > 0);
    let mut segments: Vec<Segment> = Vec::with_capacity(frames.len());
    let mut period_ns = 0_u128;
    let mut owner = 0_usize;
    let mut sample_index = 0_usize;
    let mut first_tween = 0_usize;
    for (index, frame) in frames.iter().enumerate() {
        let route = departures
            .get(index)
            .cloned()
            .flatten()
            .filter(|route| route.duration_ms(layer_duration_ms) > 0);
        let movement_ms = if route.is_some() {
            layer_duration_ms
        } else {
            0
        };
        let route_ns = route
            .as_ref()
            .map(|route| ms_to_ns(route.duration_ms(movement_ms)))
            .unwrap_or(0);
        let duration_ns = ms_to_ns(frame.duration_ms).max(route_ns);
        let start_ns = period_ns;
        // d2cli.planVideo: a continuous board's tween samples become one
        // moving segment when every pose is a rigid translation.
        if !frame.tween_sample {
            if segments.len() > first_tween && viewports.group(frame.diagram).is_some() {
                if let Some(tracks) = frame.diagram.translation_tracks() {
                    let incoming = &mut segments[first_tween];
                    incoming.end_ns = start_ns;
                    incoming.moving_until_ns = incoming.end_ns.saturating_sub(incoming.start_ns);
                    incoming.translations = Some(tracks);
                    segments.truncate(first_tween + 1);
                }
            }
            first_tween = segments.len() + 1;
        }
        let end_ns = start_ns.checked_add(duration_ns).ok_or_else(|| {
            format!(
                "video timeline duration overflows at segment {}",
                segments.len()
            )
        })?;
        let mut segment = Segment {
            scene: segments.len(),
            source: index,
            start_ns,
            end_ns,
            elapsed_ns: ms_to_ns(frame.elapsed_ms),
            moving_until_ns: 0,
            group: viewports.group(frame.diagram),
            tween_sample: frame.tween_sample,
            owner,
            route,
            route_ns,
            movement_ms,
            translations: None,
        };
        period_ns = end_ns;
        if frame.tween_sample {
            let offset = frame.diagram.tween_start_fraction_ns(sample_index) as u128;
            sample_index += 1;
            if offset != 0
                && let Some(previous) = segments.last_mut()
            {
                segment.start_ns = segment.start_ns.saturating_add(offset);
                previous.end_ns = segment.start_ns;
            }
        } else {
            sample_index = 0;
            owner += 1;
        }
        segments.push(segment);
    }
    if segments.is_empty() {
        return Err("video renderer produced no frames".into());
    }
    if let Some(wanted) = requested_ns
        && wanted > period_ns
        && segments.len() == 1
    {
        segments[0].end_ns = wanted;
        period_ns = wanted;
    } else if let Some(wanted) = requested_ns
        && wanted > period_ns
        && layer_duration_ms > 0
        && let Some(route) = d2_rs_render::video_layer_return_route(root, frames, board_path)
        && route.duration_ms(layer_duration_ms) > 0
    {
        let route_ns = ms_to_ns(route.duration_ms(layer_duration_ms));
        let last_index = segments.len() - 1;
        let last = &mut segments[last_index];
        let extended = last
            .start_ns
            .checked_add(route_ns)
            .ok_or_else(|| format!("video timeline duration overflows at segment {last_index}"))?;
        if extended > last.end_ns {
            last.end_ns = extended;
            period_ns = extended;
        }
        last.route = Some(route);
        last.route_ns = route_ns;
        last.movement_ms = layer_duration_ms;
    }
    let duration_ns = requested_ns.unwrap_or(period_ns);
    if period_ns == 0 || duration_ns == 0 || duration_ns > VIDEO_MAX_DURATION_NANOS {
        return Err("video exceeds the 1h0m0s duration limit".into());
    }
    let frame_count = video_frame_count(duration_ns);
    if frame_count == 0 {
        return Err("video renderer produced no frames".into());
    }
    for (scene, segment) in segments.iter_mut().enumerate() {
        segment.scene = scene;
    }
    let last_start_ns = segments.last().map(|segment| segment.start_ns).unwrap_or(0);
    let finish_on_last = requested_ns.is_none_or(|wanted| wanted == period_ns)
        && frame_instant_ns(frame_count - 1) < last_start_ns;
    Ok(Planned {
        segments,
        period_ns,
        duration_ns,
        frames: frame_count,
        finish_on_last,
        last_start_ns,
    })
}

fn ms_to_ns(ms: i64) -> u128 {
    u128::try_from(ms)
        .unwrap_or(0)
        .saturating_mul(NANOS_PER_MILLI)
}

fn build_scenes(
    request: &DisplayRequest<'_>,
    frames: &[PlaybackFrame<'_>],
    planned: &Planned,
) -> Result<Vec<VideoScene>, String> {
    let mut viewports = AnimationViewports::new(request.root, request.layer_duration_ms > 0);
    for frame in frames {
        viewports
            .include(frame.diagram)
            .map_err(|error| error.to_string())?;
    }
    let mut options = request.options.clone();
    // Measure in authored coordinates. The delivery scale is applied per pose.
    options.scale = None;
    let builds = planned.segments.len().max(1);
    let mut builder = VideoSceneBuilder::new(options, request.sketch, builds)
        .map_err(|error| error.to_string())?;
    let mut scenes = Vec::with_capacity(planned.segments.len());
    for segment in &planned.segments {
        let frame = &frames[segment.source];
        let bounds = viewports.world_bounds(frame.diagram);
        let scene = builder
            .build(frame.diagram, bounds, segment.translations.as_ref())
            .map_err(|error| format!("video segment {}: {error}", segment.scene))?;
        scenes.push(scene);
    }
    Ok(scenes)
}

fn frame_sizes(
    planned: &Planned,
    scenes: &[VideoScene],
    video: &VideoOptions,
    progress: bool,
) -> Result<Framing, String> {
    let mut boxes: Vec<(f64, f64, f64, f64, Option<usize>)> = scenes
        .iter()
        .zip(&planned.segments)
        .map(|(scene, segment)| {
            let box_ = scene.document.view_box;
            (box_.x, box_.y, box_.width, box_.height, segment.group)
        })
        .collect();
    // Group ids are filled after the viewport walk. Rebuild them from the
    // scenes' shared minimum bounds: equal world bounds mean one camera.
    // The planner stores the group discovered while the diagram borrow lived.
    let mut groups: Vec<(f64, f64, f64, f64)> = Vec::new();
    let mut group_of: Vec<Option<usize>> = Vec::with_capacity(boxes.len());
    for (segment, box_) in planned.segments.iter().zip(&boxes) {
        group_of.push(segment.group.inspect(|&group| {
            if groups.len() <= group {
                groups.resize(group + 1, (f64::MAX, f64::MAX, f64::MIN, f64::MIN));
            }
            let union = &mut groups[group];
            union.0 = union.0.min(box_.0);
            union.1 = union.1.min(box_.1);
            union.2 = union.2.max(box_.0 + box_.2);
            union.3 = union.3.max(box_.1 + box_.3);
        }));
    }
    let mut width = 0.0_f64;
    let mut height = 0.0_f64;
    for (index, box_) in boxes.iter_mut().enumerate() {
        let (mut w, mut h) = (box_.2, box_.3);
        if let Some(group) = group_of[index] {
            let union = groups[group];
            w = union.2 - union.0;
            h = union.3 - union.1;
        }
        width = width.max(w);
        height = height.max(h);
    }
    if !(width > 0.0 && height > 0.0) {
        return Err(format!(
            "video canvas {width:.0}x{height:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
        ));
    }
    let requested = video.size;
    let natural = requested.is_none();
    let mut scale = video.authored_scale;
    let mut line_height = 0_i32;
    let mut art_height = requested.map(|(_, height)| height as i32).unwrap_or(0);
    if let Some((req_w, req_h)) = requested {
        super::validate_size(req_w, req_h)?;
        if progress {
            line_height = progress_line_height(req_w as i32, req_h as i32);
            art_height -= PROGRESS_GAP + line_height;
        }
        scale = (f64::from(req_w) / width).min(f64::from(art_height) / height);
    }
    if !(scale > 0.0) || scale.is_infinite() {
        return Err(format!("invalid video scale {scale}"));
    }
    let mut content_w = (width * scale).ceil();
    let mut content_h = (height * scale).ceil();
    if let Some((req_w, req_h)) = requested {
        let art = if progress {
            req_h as i32 - PROGRESS_GAP - line_height
        } else {
            req_h as i32
        };
        content_w = content_w.min(f64::from(req_w));
        content_h = content_h.min(f64::from(art.max(0)));
    }
    if !(content_w > 0.0 && content_h > 0.0)
        || content_w > f64::from(VIDEO_MAX_WIDTH)
        || content_h > f64::from(VIDEO_MAX_HEIGHT)
    {
        return Err(format!(
            "video canvas {content_w:.0}x{content_h:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
        ));
    }
    let mut content_wi = content_w as u32;
    let mut content_hi = content_h as u32;
    let (output_w, output_h, art_height) = if natural {
        content_wi += content_wi % 2;
        content_hi += content_hi % 2;
        let out_w = content_wi.max(VIDEO_MIN_SIDE);
        let mut out_h = content_hi.max(VIDEO_MIN_SIDE);
        let art = out_h as i32;
        if progress {
            line_height = progress_line_height(out_w as i32, out_h as i32);
            out_h = out_h.saturating_add((PROGRESS_GAP + line_height) as u32);
            out_h += out_h % 2;
        }
        super::validate_size(out_w, out_h).map_err(|error| {
            format!("video canvas: {error}; use --video-size=1920x1080 or reduce --scale")
        })?;
        (out_w, out_h, art)
    } else {
        let (out_w, out_h) = requested.unwrap();
        (out_w, out_h, art_height)
    };
    let margin_x = (output_w as i32 - content_wi as i32) / 2;
    let mut margin_y = (art_height - content_hi as i32) / 2;
    if !natural {
        margin_y = margin_y.min((output_h as i32 - content_hi as i32) / 2);
        margin_y = margin_y.min(art_height - content_hi as i32);
    }
    let mut placements = Vec::with_capacity(boxes.len());
    let mut group_canvas = Vec::with_capacity(boxes.len());
    for (index, box_) in boxes.iter().enumerate() {
        let pw = (box_.2 * scale).ceil().max(1.0).min(f64::from(content_wi)) as u32;
        let ph = (box_.3 * scale).ceil().max(1.0).min(f64::from(content_hi)) as u32;
        let (mut x, mut y) = (0_i32, 0_i32);
        let mut canvas = None;
        if let Some(group) = group_of[index] {
            let union = groups[group];
            let union_w = (union.2 - union.0) * scale;
            let union_h = (union.3 - union.1) * scale;
            let gw = union_w.ceil().max(f64::from(pw)).min(f64::from(content_wi)) as u32;
            let gh = union_h.ceil().max(f64::from(ph)).min(f64::from(content_hi)) as u32;
            x = ((box_.0 - union.0) * scale)
                .round()
                .clamp(0.0, (f64::from(gw) - f64::from(pw)).max(0.0)) as i32;
            y = ((box_.1 - union.1) * scale)
                .round()
                .clamp(0.0, (f64::from(gh) - f64::from(ph)).max(0.0)) as i32;
            canvas = Some((gw, gh));
        }
        placements.push(Placement {
            x,
            y,
            width: pw,
            height: ph,
        });
        group_canvas.push(canvas);
    }
    Ok(Framing {
        output_w,
        output_h,
        content_w: content_wi,
        content_h: content_hi,
        margin_x,
        margin_y,
        art_height,
        line_height,
        scale,
        placements,
        group_canvas,
    })
}

fn paint(
    planned: &Planned,
    scenes: &[VideoScene],
    framing: &Framing,
    ink: Option<ProgressInk>,
    gaps: &[(i32, i32)],
) -> Result<Vec<HeldFrame>, String> {
    let mut rendered = Vec::new();
    let mut tick = 0_u32;
    while tick < planned.frames {
        let sampled = sample(planned, tick);
        let mut repeats = sampled.repeats;
        if ink.is_some() {
            repeats = cap_progress_repeat(planned, framing.output_w, tick, repeats);
        }
        let final_hold = tick + repeats >= planned.frames;
        let split = final_hold && repeats > 1;
        let count = if split { repeats - 1 } else { repeats };
        rendered.push(emit_sample(
            planned, scenes, framing, &sampled, tick, count, ink, gaps,
        )?);
        if split {
            let mut tail = sample(planned, tick);
            tail.local_ns = tail
                .local_ns
                .saturating_add(u128::from(count) * NANOS_PER_SECOND / u128::from(VIDEO_FPS));
            rendered.push(emit_sample(
                planned,
                scenes,
                framing,
                &tail,
                tick + count,
                1,
                ink,
                gaps,
            )?);
        }
        tick += repeats;
    }
    Ok(rendered)
}

fn emit_sample(
    planned: &Planned,
    scenes: &[VideoScene],
    framing: &Framing,
    sampled: &Sample,
    tick: u32,
    repeats: u32,
    ink: Option<ProgressInk>,
    gaps: &[(i32, i32)],
) -> Result<HeldFrame, String> {
    if sampled.leg.is_some() {
        camera_frame(planned, scenes, framing, sampled, tick, repeats, ink, gaps)
    } else {
        held_frame(
            planned,
            scenes,
            framing,
            sampled.segment,
            sampled.local_ns,
            tick,
            repeats,
            ink,
            gaps,
        )
    }
}
fn held_frame(
    planned: &Planned,
    scenes: &[VideoScene],
    framing: &Framing,
    segment: usize,
    local_ns: u128,
    tick: u32,
    repeats: u32,
    ink: Option<ProgressInk>,
    gaps: &[(i32, i32)],
) -> Result<HeldFrame, String> {
    let scene = &scenes[planned.segments[segment].scene];
    let placement = &framing.placements[segment];
    let mut document = scene.document.clone();
    document.logical_width = f64::from(placement.width);
    document.logical_height = f64::from(placement.height);
    let mut frame = VideoSceneBuilder::frame_options(1);
    frame.scale = framing.scale;
    frame.time = i64::try_from(local_ns).unwrap_or(i64::MAX);
    frame.background = Some(d2_rs_raster::Nrgba::new(
        scene.matte[0],
        scene.matte[1],
        scene.matte[2],
        255,
    ));
    let image = d2_rs_raster::render(&document, &frame).map_err(|error| error.to_string())?;
    let (ox, oy) = content_offset(framing, segment);
    Ok(letterbox(
        framing,
        &image,
        framing.margin_x + ox,
        framing.margin_y + oy,
        scene.matte,
        scene.footer,
        ink,
        tick,
        planned.frames,
        gaps,
        repeats,
    ))
}

fn camera_frame(
    planned: &Planned,
    scenes: &[VideoScene],
    framing: &Framing,
    sampled: &Sample,
    tick: u32,
    repeats: u32,
    ink: Option<ProgressInk>,
    gaps: &[(i32, i32)],
) -> Result<HeldFrame, String> {
    let leg = sampled.leg.as_ref().expect("camera frame");
    let route = planned.segments[sampled.segment]
        .route
        .as_ref()
        .ok_or("video layer route leaves the selected boards")?;
    if leg.from >= scenes.len() || leg.to >= scenes.len() {
        return Err("video layer route leaves the selected boards".into());
    }
    let (parent_index, child_index) = if leg.inward {
        (leg.from, leg.to)
    } else {
        (leg.to, leg.from)
    };
    let parent_matrix = board_matrix(scenes, framing, parent_index)?;
    let child_matrix = board_matrix(scenes, framing, child_index)?;
    let portal = project_portal(leg.portal, parent_matrix);
    let canvas = (i64::from(framing.content_w), i64::from(framing.content_h));
    let (parent_pose, child_pose) = if route.pullback {
        let previous = neighbor_portal(scenes, framing, route, leg.index.checked_sub(1))?;
        let next = neighbor_portal(scenes, framing, route, leg.index.checked_add(1))?;
        d2_rs_render::video_pullback_poses(canvas, previous, portal, next, leg.progress)
    } else {
        d2_rs_render::video_zoom_poses(portal, leg.inward, canvas, leg.progress)
    };
    let matte_progress = if route.pullback {
        leg.route_progress
    } else {
        leg.progress
    };
    let (from_scene, to_scene) = if route.pullback {
        let dest = route.legs.last().map(|leg| leg.to).unwrap_or(leg.to);
        if dest >= scenes.len() {
            return Err("video layer route leaves the selected boards".into());
        }
        (planned.segments[sampled.segment].scene, dest)
    } else {
        (leg.from, leg.to)
    };
    let board = blend_channels(
        scenes[from_scene].matte,
        scenes[to_scene].matte,
        matte_progress,
    );
    let footer = blend_channels(
        scenes[from_scene].footer,
        scenes[to_scene].footer,
        matte_progress,
    );
    let mut pixels = vec![0_u8; framing.content_w as usize * framing.content_h as usize * 4];
    fill_rect(
        &mut pixels,
        framing.content_w,
        0,
        0,
        i32::try_from(framing.content_w).unwrap_or(i32::MAX),
        i32::try_from(framing.content_h).unwrap_or(i32::MAX),
        board,
    );
    let parent_time = if leg.inward { sampled.local_ns } else { 0 };
    let child_time = if leg.inward { 0 } else { sampled.local_ns };
    paint_camera_layer(
        &mut pixels,
        framing,
        &scenes[parent_index],
        parent_matrix,
        parent_pose,
        parent_time,
    )?;
    paint_camera_layer(
        &mut pixels,
        framing,
        &scenes[child_index],
        child_matrix,
        child_pose,
        child_time,
    )?;
    let image = d2_rs_raster::NrgbaImage {
        pix: pixels,
        stride: framing.content_w as usize * 4,
        rect: d2_rs_raster::Rect::new(0, 0, canvas.0, canvas.1),
    };
    Ok(letterbox(
        framing,
        &image,
        framing.margin_x,
        framing.margin_y,
        board,
        footer,
        ink,
        tick,
        planned.frames,
        gaps,
        repeats,
    ))
}

fn neighbor_portal(
    scenes: &[VideoScene],
    framing: &Framing,
    route: &d2_rs_render::VideoLayerRoute,
    index: Option<usize>,
) -> Result<Option<(i64, i64, i64, i64)>, String> {
    let Some(index) = index else {
        return Ok(None);
    };
    if index >= route.legs.len() {
        return Ok(None);
    }
    let leg = &route.legs[index];
    if leg.to >= scenes.len() {
        return Err("video layer route leaves the selected boards".into());
    }
    Ok(Some(project_portal(
        (
            leg.portal_x,
            leg.portal_y,
            leg.portal_width,
            leg.portal_height,
        ),
        board_matrix(scenes, framing, leg.to)?,
    )))
}

fn board_matrix(
    scenes: &[VideoScene],
    framing: &Framing,
    index: usize,
) -> Result<PlacementMatrix, String> {
    if index >= scenes.len() || index >= framing.placements.len() {
        return Err("video layer route leaves the selected boards".into());
    }
    let place = &framing.placements[index];
    placement_matrix(
        &scenes[index],
        (place.width, place.height),
        content_offset(framing, index),
    )
}

#[derive(Clone, Copy)]
struct PlacementMatrix {
    a: f64,
    d: f64,
    e: f64,
    f: f64,
}

fn placement_matrix(
    scene: &VideoScene,
    size: (u32, u32),
    offset: (i32, i32),
) -> Result<PlacementMatrix, String> {
    let view = scene.document.view_box;
    if !(view.width > 0.0 && view.height > 0.0) {
        return Err("video layer camera: invalid viewBox".into());
    }
    let width = f64::from(size.0);
    let height = f64::from(size.1);
    let scale = (width / view.width).min(height / view.height);
    let mut dx = f64::from(offset.0);
    let mut dy = f64::from(offset.1);
    if scene.document.viewport_align == d2_rs_scene::ViewportAlign::X_MID_Y_MID {
        dx += (width - view.width * scale) / 2.0;
        dy += (height - view.height * scale) / 2.0;
    }
    Ok(PlacementMatrix {
        a: scale,
        d: scale,
        e: dx - view.x * scale,
        f: dy - view.y * scale,
    })
}

fn project_portal(portal: (i64, i64, i64, i64), matrix: PlacementMatrix) -> (i64, i64, i64, i64) {
    let x = (portal.0 as f64 * matrix.a + matrix.e).round() as i64;
    let y = (portal.1 as f64 * matrix.d + matrix.f).round() as i64;
    let width = (portal.2 as f64 * matrix.a).round() as i64;
    let height = (portal.3 as f64 * matrix.d).round() as i64;
    (x, y, width.max(1), height.max(1))
}

fn content_offset(framing: &Framing, index: usize) -> (i32, i32) {
    let place = &framing.placements[index];
    let (group_w, group_h, ox, oy) = framing.group_canvas[index]
        .map_or((place.width, place.height, 0, 0), |(width, height)| {
            (width, height, place.x, place.y)
        });
    (
        (framing.content_w as i32 - group_w as i32) / 2 + ox,
        (framing.content_h as i32 - group_h as i32) / 2 + oy,
    )
}

fn paint_camera_layer(
    canvas: &mut [u8],
    framing: &Framing,
    scene: &VideoScene,
    placement: PlacementMatrix,
    pose: d2_rs_render::VideoCameraPose,
    local_ns: u128,
) -> Result<(), String> {
    let opacity = (pose.opacity * 255.0).round() as u8;
    if opacity == 0 {
        return Ok(());
    }
    let scale = pose.scale * placement.a;
    if !scale.is_finite() || scale == 0.0 {
        return Ok(());
    }
    let width = f64::from(framing.content_w);
    let height = f64::from(framing.content_h);
    let mut document = scene.document.clone();
    document.logical_width = width;
    document.logical_height = height;
    document.view_box = d2_rs_scene::Box {
        x: -(pose.scale * placement.e + pose.dx) / scale,
        y: -(pose.scale * placement.f + pose.dy) / scale,
        width: width / scale,
        height: height / scale,
    };
    document.viewport_fit = d2_rs_scene::ViewportFit::STRETCH;
    if pose.blur > 0.0 {
        let sigma = pose.blur / scale;
        if let Some(child) = document.root.take() {
            let mut wrapper = d2_rs_scene::Node::new(None);
            wrapper.children = Some(vec![*child]);
            wrapper.filters = Some(vec![d2_rs_scene::Filter::GaussianBlur {
                linear_rgb: false,
                sigma_x: sigma,
                sigma_y: sigma,
            }]);
            document.root = Some(std::boxed::Box::new(wrapper));
        }
    }
    let mut frame = VideoSceneBuilder::frame_options(1);
    frame.scale = 1.0;
    frame.time = i64::try_from(local_ns).unwrap_or(i64::MAX);
    frame.background = None;
    let image = d2_rs_raster::render(&document, &frame).map_err(|error| error.to_string())?;
    composite_layer(canvas, framing.content_w, &image, opacity);
    Ok(())
}

fn composite_layer(dst: &mut [u8], dst_w: u32, src: &d2_rs_raster::NrgbaImage, opacity: u8) {
    if opacity == 0 || dst_w == 0 {
        return;
    }
    const FULL: u32 = 0xffff;
    let mask = u32::from(opacity) * 0x101;
    let width = src.width().min(dst_w as usize);
    let height = src.height().min(dst.len() / (dst_w as usize * 4));
    for y in 0..height {
        for x in 0..width {
            let src_at = y * src.stride + x * 4;
            let dst_at = (y * dst_w as usize + x) * 4;
            if src_at + 4 > src.pix.len() || dst_at + 4 > dst.len() {
                break;
            }
            let s = &src.pix[src_at..src_at + 4];
            if s[3] == 0 {
                continue;
            }
            if s[3] == 255 && opacity == 255 {
                dst[dst_at..dst_at + 4].copy_from_slice(s);
                continue;
            }
            let alpha = u32::from(s[3]) * 0x101;
            let inverse = (FULL - alpha * mask / FULL) * 0x101;
            for channel in 0..3 {
                let premultiplied = u32::from(s[channel]) * alpha / 0xff;
                dst[dst_at + channel] =
                    (((u32::from(dst[dst_at + channel]) * inverse + premultiplied * mask) / FULL)
                        >> 8) as u8;
            }
            dst[dst_at + 3] =
                (((u32::from(dst[dst_at + 3]) * inverse + alpha * mask) / FULL) >> 8) as u8;
        }
    }
}

fn blend_channels(from: [u8; 4], to: [u8; 4], progress: f64) -> [u8; 4] {
    let mixed = blend([from[0], from[1], from[2]], [to[0], to[1], to[2]], progress);
    [mixed[0], mixed[1], mixed[2], 255]
}

fn letterbox(
    framing: &Framing,
    image: &d2_rs_raster::NrgbaImage,
    origin_x: i32,
    origin_y: i32,
    matte: [u8; 4],
    footer: [u8; 4],
    ink: Option<ProgressInk>,
    tick: u32,
    frames: u32,
    gaps: &[(i32, i32)],
    repeats: u32,
) -> HeldFrame {
    let mut canvas = vec![0_u8; framing.output_w as usize * framing.output_h as usize * 4];
    fill_rect(
        &mut canvas,
        framing.output_w,
        0,
        0,
        framing.output_w as i32,
        framing.art_height.max(0),
        matte,
    );
    if framing.art_height < framing.output_h as i32 {
        fill_rect(
            &mut canvas,
            framing.output_w,
            0,
            framing.art_height,
            framing.output_w as i32,
            framing.output_h as i32,
            footer,
        );
    }
    blit(&mut canvas, framing.output_w, origin_x, origin_y, image);
    if let Some(explicit) = ink {
        paint_progress(&mut canvas, framing, footer, explicit, tick, frames, gaps);
    }
    HeldFrame {
        rgba: Arc::from(canvas),
        width: framing.output_w,
        height: framing.output_h,
        repeats,
    }
}

struct Sample {
    segment: usize,
    local_ns: u128,
    repeats: u32,
    leg: Option<ActiveLeg>,
}

struct ActiveLeg {
    from: usize,
    to: usize,
    inward: bool,
    portal: (i64, i64, i64, i64),
    progress: f64,
    route_progress: f64,
    index: usize,
}

fn sample(planned: &Planned, index: u32) -> Sample {
    let at = frame_instant_ns(index);
    let mut in_cycle = at % planned.period_ns;
    if planned.finish_on_last && index + 1 == planned.frames {
        in_cycle = planned.last_start_ns;
    }
    let segment = planned
        .segments
        .iter()
        .position(|segment| segment.end_ns > in_cycle)
        .unwrap_or(planned.segments.len() - 1);
    let pose = &planned.segments[segment];
    let mut local = pose.elapsed_ns + in_cycle.saturating_sub(pose.start_ns);
    if pose.route_ns > 0
        && let Some(route) = pose.route.as_ref()
    {
        let stop = pose.end_ns.saturating_sub(pose.route_ns);
        if in_cycle >= stop {
            let elapsed_ns = in_cycle - stop;
            let route_progress = elapsed_ns as f64 / pose.route_ns as f64;
            let (n, progress) = if route.pullback {
                route.pullback_at(route_progress)
            } else {
                route.sample(pose.movement_ms, elapsed_ns as f64 / NANOS_PER_MILLI as f64)
            };
            let n = n.min(route.legs.len().saturating_sub(1));
            let leg = route.legs[n];
            if n > 0 {
                local = 0;
            }
            return Sample {
                segment,
                local_ns: local,
                repeats: 1,
                leg: Some(ActiveLeg {
                    from: leg.from,
                    to: leg.to,
                    inward: leg.inward,
                    portal: (
                        leg.portal_x,
                        leg.portal_y,
                        leg.portal_width,
                        leg.portal_height,
                    ),
                    progress,
                    route_progress,
                    index: n,
                }),
            };
        }
    }
    if local < pose.moving_until_ns {
        return Sample {
            segment,
            local_ns: local,
            repeats: 1,
            leg: None,
        };
    }
    let stop = if pose.route_ns > 0 {
        pose.end_ns.saturating_sub(pose.route_ns)
    } else {
        pose.end_ns
    };
    let boundary = at
        + stop
            .saturating_sub(in_cycle)
            .min(planned.duration_ns.saturating_sub(at));
    let mut end = video_frame_count(boundary).min(planned.frames);
    if planned.finish_on_last && index + 1 < planned.frames {
        end = end.min(planned.frames - 1);
    }
    Sample {
        segment,
        local_ns: local,
        repeats: end.saturating_sub(index).max(1),
        leg: None,
    }
}

fn coded_sample_count(planned: &Planned) -> u32 {
    let mut count = 0_u32;
    let mut tick = 0_u32;
    while tick < planned.frames {
        let repeats = sample(planned, tick).repeats;
        count += 1;
        if tick + repeats >= planned.frames && repeats > 1 {
            count += 1;
        }
        tick += repeats;
    }
    count
}

fn cap_progress_repeat(planned: &Planned, width: u32, tick: u32, repeats: u32) -> u32 {
    let start = progress_width(width, tick, planned.frames, tick + 1 == planned.frames);
    let mut kept = 1_u32;
    while kept < repeats {
        let at = tick + kept;
        let last = at + 1 == planned.frames;
        if progress_width(width, at, planned.frames, last) != start {
            break;
        }
        if sample(planned, at).segment != sample(planned, tick).segment {
            break;
        }
        kept += 1;
    }
    kept
}

fn progress_width(width: u32, elapsed: u32, total: u32, last: bool) -> u32 {
    if last || elapsed >= total {
        return width;
    }
    u32::try_from(u64::from(width) * u64::from(elapsed) / u64::from(total.max(1))).unwrap_or(width)
}

fn progress_line_height(width: i32, height: i32) -> i32 {
    if width <= 0 || height <= 0 {
        return 0;
    }
    let shorter = width.min(height);
    PROGRESS_HEIGHT
        .min((f64::from(shorter) / 100.0).round() as i32)
        .max(2)
}

fn progress_gaps(planned: &Planned, width: u32, line_height: i32) -> Vec<(i32, i32)> {
    let boards = planned
        .segments
        .iter()
        .filter(|segment| !segment.tween_sample)
        .count();
    if boards <= 1 || width < 2 || line_height <= 0 {
        return Vec::new();
    }
    let mut gaps = Vec::new();
    let mut previous = -1_i32;
    let mut tick = 0_u32;
    while tick < planned.frames {
        let sampled = sample(planned, tick);
        let (segment, repeats) = (sampled.segment, sampled.repeats);
        let owner = planned.segments[segment].owner as i32;
        if tick > 0 && owner != previous {
            let center = progress_tick_x(tick, planned.frames, width as i32);
            push_gap(&mut gaps, width as i32, line_height, center);
        }
        previous = owner;
        tick += repeats;
    }
    gaps
}

fn progress_tick_x(elapsed: u32, total: u32, width: i32) -> i32 {
    if width < 2 || elapsed == 0 {
        return 0;
    }
    if elapsed >= total {
        return width;
    }
    let x = (f64::from(elapsed) / f64::from(total) * f64::from(width)).round();
    if x >= f64::from(width) {
        width - 1
    } else {
        (x as i32).max(1)
    }
}

fn push_gap(gaps: &mut Vec<(i32, i32)>, width: i32, line_height: i32, center: i32) {
    let previous_end = gaps.last().map(|(_, right)| *right).unwrap_or(0);
    let gap = line_height.min(4) + 2;
    let left = center - gap / 2;
    if left - previous_end < gap || width - left < 2 * gap {
        return;
    }
    gaps.push((left, left + gap));
}

#[derive(Clone, Copy)]
enum ProgressInk {
    /// Unset color: inverse of the footer, matching Go's default.
    Automatic,
    /// An authored opaque color, including black.
    Explicit([u8; 3]),
}

fn progress_ink(progress: bool, color: Option<&str>) -> Result<Option<ProgressInk>, String> {
    if !progress {
        return Ok(None);
    }
    let Some(color) = color.filter(|color| !color.is_empty()) else {
        return Ok(Some(ProgressInk::Automatic));
    };
    let parsed = d2_rs_math::svg_color::parse_rgba(color)
        .filter(|parsed| parsed[3] == 255)
        .ok_or_else(|| {
            format!(
                "expected an opaque named color or a hex color (#RGB or #RRGGBB), got {color:?}"
            )
        })?;
    Ok(Some(ProgressInk::Explicit([
        parsed[0], parsed[1], parsed[2],
    ])))
}

fn paint_progress(
    canvas: &mut [u8],
    framing: &Framing,
    footer: [u8; 4],
    ink: ProgressInk,
    tick: u32,
    frames: u32,
    gaps: &[(i32, i32)],
) {
    if framing.line_height <= 0 {
        return;
    }
    let ink = match ink {
        ProgressInk::Automatic => inverse_contrast([footer[0], footer[1], footer[2]]),
        ProgressInk::Explicit(color) => color,
    };
    let track = blend(
        [footer[0], footer[1], footer[2]],
        inverse_contrast([footer[0], footer[1], footer[2]]),
        PROGRESS_TRACK_OPACITY,
    );
    let top = framing.output_h as i32 - framing.line_height;
    let played = progress_width(framing.output_w, tick, frames, tick + 1 == frames) as i32;
    fill_spans(
        canvas,
        framing.output_w,
        top,
        framing.output_h as i32,
        0,
        played,
        gaps,
        [ink[0], ink[1], ink[2], 255],
    );
    // The played span was painted first. The track fill starts at `played`
    // so it cannot cover that ink.
    fill_spans(
        canvas,
        framing.output_w,
        top,
        framing.output_h as i32,
        played,
        framing.output_w as i32,
        gaps,
        [track[0], track[1], track[2], 255],
    );
}

fn fill_spans(
    canvas: &mut [u8],
    width: u32,
    top: i32,
    bottom: i32,
    start: i32,
    end: i32,
    gaps: &[(i32, i32)],
    color: [u8; 4],
) {
    let mut cursor = start.max(0);
    for &(left, right) in gaps {
        if left >= end {
            break;
        }
        if left > cursor {
            fill_rect(canvas, width, cursor, top, left.min(end), bottom, color);
        }
        cursor = cursor.max(right);
    }
    if cursor < end {
        fill_rect(canvas, width, cursor, top, end, bottom, color);
    }
}

fn fill_rect(canvas: &mut [u8], width: u32, x0: i32, y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
    let x0 = x0.max(0) as usize;
    let y0 = y0.max(0) as usize;
    let x1 = x1.max(0) as usize;
    let y1 = y1.max(0) as usize;
    let row_stride = width as usize * 4;
    for y in y0..y1 {
        if y * row_stride >= canvas.len() {
            break;
        }
        for x in x0..x1 {
            let offset = y * row_stride + x * 4;
            if offset + 4 > canvas.len() {
                break;
            }
            canvas[offset..offset + 4].copy_from_slice(&color);
        }
    }
}

fn blit(
    canvas: &mut [u8],
    canvas_w: u32,
    origin_x: i32,
    origin_y: i32,
    image: &d2_rs_raster::NrgbaImage,
) {
    let copy_w = image.width();
    let copy_h = image.height();
    let stride = image.stride;
    for y in 0..copy_h {
        let dest_y = origin_y + y as i32;
        if dest_y < 0 {
            continue;
        }
        let dest_y = dest_y as usize;
        for x in 0..copy_w {
            let dest_x = origin_x + x as i32;
            if dest_x < 0
                || dest_x as u32 >= canvas_w
                || dest_y >= canvas.len() / (canvas_w as usize * 4)
            {
                continue;
            }
            let src = y * stride + x * 4;
            if src + 4 > image.pix.len() {
                break;
            }
            let dst = (dest_y * canvas_w as usize + dest_x as usize) * 4;
            if dst + 4 > canvas.len() {
                break;
            }
            canvas[dst..dst + 4].copy_from_slice(&image.pix[src..src + 4]);
        }
    }
}

fn inverse_contrast(background: [u8; 3]) -> [u8; 3] {
    let luminance = |color: [u8; 3]| -> f64 {
        let linear = |channel: u8| -> f64 {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(color[0]) + 0.7152 * linear(color[1]) + 0.0722 * linear(color[2])
    };
    let inverse = [
        255 - background[0],
        255 - background[1],
        255 - background[2],
    ];
    let background_l = luminance(background) + 0.05;
    let ink_l = luminance(inverse) + 0.05;
    if background_l.max(ink_l) >= 3.0 * background_l.min(ink_l) {
        return inverse;
    }
    if background_l / 0.05 >= 1.05 / background_l {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

fn blend(from: [u8; 3], to: [u8; 3], progress: f64) -> [u8; 3] {
    let mix = |left: u8, right: u8| -> u8 {
        (f64::from(left) + (f64::from(right) - f64::from(left)) * progress).round() as u8
    };
    [
        mix(from[0], to[0]),
        mix(from[1], to[1]),
        mix(from[2], to[2]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagram(json: &str) -> TargetDiagram {
        TargetDiagram::decode_json(json.as_bytes())
            .unwrap_or_else(|error| panic!("decode: {error}"))
            .unwrap_or_else(|| panic!("null diagram"))
    }

    fn shape(id: &str) -> String {
        format!(r#"{{"id":"{id}","type":"rectangle","width":80,"height":40,"label":"{id}"}}"#)
    }

    fn board(id: &str, extra: &str) -> String {
        let shape = shape(id);
        if extra.is_empty() {
            format!(r#"{{"name":"{id}","root":{shape}}}"#)
        } else {
            format!(r#"{{"name":"{id}","root":{shape},{extra}}}"#)
        }
    }

    fn owners(root: &TargetDiagram, interval_ms: i64, duration_ns: Option<u128>) -> Vec<usize> {
        let frames = board_frames(root, interval_ms);
        let planned = plan_segments(root, &frames, &[], 0, duration_ns).unwrap();
        let mut ticks = Vec::new();
        let mut index = 0_u32;
        while index < planned.frames {
            let sampled = sample(&planned, index);
            let owner = planned.segments[sampled.segment].owner;
            ticks.extend(std::iter::repeat_n(owner, sampled.repeats as usize));
            index += sampled.repeats;
        }
        ticks
    }

    #[test]
    fn two_boards_hold_sixty_frames_each() {
        let root = diagram(&format!(
            r#"{{"root":{},"steps":[{},{}]}}"#,
            shape("root"),
            board("a", r#""isFolderOnly":false"#),
            board("b", r#""isFolderOnly":false"#)
        ));
        let ticks = owners(&root, 1000, None);
        assert_eq!(ticks.len(), 180, "root plus two steps");
        assert!(ticks[..60].iter().all(|owner| *owner == 0));
        assert!(ticks[60..120].iter().all(|owner| *owner == 1));
        assert!(ticks[120..].iter().all(|owner| *owner == 2));
    }

    #[test]
    fn single_board_extends_to_the_requested_duration() {
        let root = diagram(&format!(r#"{{"root":{}}}"#, shape("root")));
        let frames = board_frames(&root, 1000);
        let planned = plan_segments(&root, &frames, &[], 0, Some(2_500 * NANOS_PER_MILLI)).unwrap();
        assert_eq!(planned.frames, 150);
        let sampled = sample(&planned, 0);
        assert_eq!(sampled.segment, 0);
        assert_eq!(sampled.repeats, 150);
    }

    #[test]
    fn explicit_millisecond_boundary_lands_on_the_next_sample() {
        let root = diagram(&format!(
            r#"{{"root":{},"steps":[{{"name":"s","root":{},"tweenDurationMS":50,"tweenFrameEndsMS":[16,33,50],"tweenFrames":[{{"root":{}}},{{"root":{}}},{{"root":{}}}]}}]}}"#,
            shape("root"),
            shape("step"),
            shape("t0"),
            shape("t1"),
            shape("t2")
        ));
        let frames = board_frames(&root, 34);
        let planned = plan_segments(&root, &frames, &[], 0, None).unwrap();
        // Tick 3 is 50 ms, the exclusive end of the first tween sample.
        let sampled = sample(&planned, 3);
        assert!(planned.segments[sampled.segment].tween_sample);
        assert_eq!(
            planned.segments[sampled.segment].elapsed_ns,
            16 * NANOS_PER_MILLI
        );
    }

    #[test]
    fn short_holds_round_onto_the_60fps_clock() {
        let root = diagram(&format!(
            r#"{{"root":{},"steps":[{},{}]}}"#,
            shape("root"),
            board("a", ""),
            board("b", "")
        ));
        let ticks = owners(&root, 39, Some(300 * NANOS_PER_MILLI));
        assert_eq!(
            ticks,
            vec![0, 0, 0, 1, 1, 2, 2, 2, 0, 0, 1, 1, 2, 2, 2, 0, 0, 1]
        );
    }

    #[test]
    fn explicit_black_progress_is_not_the_automatic_sentinel() {
        let ink = progress_ink(true, Some("#000000")).unwrap();
        assert!(matches!(ink, Some(ProgressInk::Explicit([0, 0, 0]))));
        let automatic = progress_ink(true, None).unwrap();
        assert!(matches!(automatic, Some(ProgressInk::Automatic)));
        assert!(progress_ink(false, Some("#fff")).unwrap().is_none());
    }

    #[test]
    fn track_fill_starts_after_played_ink() {
        let mut canvas = vec![0_u8; 8 * 4];
        fill_spans(&mut canvas, 8, 0, 1, 0, 4, &[], [1, 0, 0, 255]);
        fill_spans(&mut canvas, 8, 0, 1, 4, 8, &[], [0, 1, 0, 255]);
        assert_eq!(&canvas[0..4], &[1, 0, 0, 255]);
        assert_eq!(&canvas[12..16], &[1, 0, 0, 255]);
        assert_eq!(&canvas[16..20], &[0, 1, 0, 255]);
    }

    #[test]
    fn linked_layer_route_occupies_the_end_of_the_hold() {
        let root = diagram(
            r#"{
                "shapes":[{"id":"portal","type":"rectangle","width":40,"height":20,"pos":{"x":10,"y":10},"link":"root.layers.inner"}],
                "layers":[{"name":"inner","shapes":[{"id":"back","type":"rectangle","width":20,"height":10,"pos":{"x":4,"y":4},"link":"root"}]}]
            }"#,
        );
        let frames = board_frames(&root, 1000);
        let planned = plan_segments(&root, &frames, &[], 300, None).unwrap();
        assert_eq!(planned.segments.len(), 2);
        let route = planned.segments[0].route.as_ref().expect("departure");
        assert_eq!(route.legs.len(), 1);
        assert!(!route.pullback);
        assert_eq!(planned.segments[0].route_ns, 300 * NANOS_PER_MILLI);
        assert!(planned.segments[1].route.is_none());
        let hold = sample(&planned, 41);
        assert!(hold.leg.is_none());
        let leg = sample(&planned, 42);
        let active = leg.leg.expect("camera leg");
        assert_eq!(leg.repeats, 1);
        assert_eq!((active.from, active.to, active.inward), (0, 1, true));
        let short = board_frames(&root, 100);
        let longer = plan_segments(&root, &short, &[], 400, Some(1_000 * NANOS_PER_MILLI)).unwrap();
        let last = longer.segments.last().unwrap();
        assert!(last.route.is_some(), "return route");
        assert_eq!(last.route_ns, 400 * NANOS_PER_MILLI);
        assert_eq!(longer.period_ns, last.start_ns + 400 * NANOS_PER_MILLI);
    }

    #[test]
    fn layout_continuity_boards_share_a_viewport_group() {
        let root = diagram(&format!(
            r#"{{"root":{},"steps":[{{"name":"moved","root":{},"layoutContinuity":true,"tweenDurationMS":100,"tweenFrames":[{{"root":{{"id":"sample","type":"rectangle","width":80,"height":40}}}}]}},{}]}}"#,
            shape("root"),
            shape("moved"),
            board("loose", "")
        ));
        let frames = board_frames(&root, 1000);
        let planned = plan_segments(&root, &frames, &[], 0, None).unwrap();
        assert_eq!(
            planned.segments.len(),
            4,
            "root, sample, arrival, independent step"
        );
        let shared = planned.segments[0]
            .group
            .expect("root joins the continuous step");
        assert_eq!(planned.segments[1].group, Some(shared), "tween sample");
        assert!(planned.segments[1].tween_sample);
        assert_eq!(planned.segments[2].group, Some(shared), "arrival");
        assert!(
            planned.segments[3].group.is_none(),
            "step without continuity"
        );
    }

    #[test]
    fn caption_hold_uses_reading_time() {
        let silent = diagram(&format!(r#"{{"root":{}}}"#, shape("root")));
        let frames = board_frames(&silent, 800);
        let planned = plan_segments(&silent, &frames, &[], 0, None).unwrap();
        assert_eq!(
            planned.segments[0].end_ns - planned.segments[0].start_ns,
            800 * NANOS_PER_MILLI,
            "silent board keeps the interval"
        );

        let short = diagram(
            r#"{"root":{"id":"a","type":"rectangle","width":100,"height":60,"annotation":{"label":"Go."}}}"#,
        );
        let frames = board_frames(&short, 5000);
        let planned = plan_segments(&short, &frames, &[], 0, None).unwrap();
        assert_eq!(
            planned.segments[0].end_ns - planned.segments[0].start_ns,
            5000 * NANOS_PER_MILLI,
            "short caption fits in the interval"
        );

        // d2animate.TestBoardIsHeldLongEnoughToRead. 55 readable characters
        // at 58 ms, plus the 700 ms settle, is 3890 ms.
        let sentence = diagram(
            r#"{"root":{"id":"a","type":"rectangle","width":100,"height":60,"annotation":{"label":"One replica has fallen four seconds behind the primary."}}}"#,
        );
        let frames = board_frames(&sentence, 800);
        let planned = plan_segments(&sentence, &frames, &[], 0, None).unwrap();
        assert_eq!(
            planned.segments[0].end_ns - planned.segments[0].start_ns,
            3890 * NANOS_PER_MILLI
        );

        let sampled = diagram(
            r#"{"root":{"id":"a","type":"rectangle","width":100,"height":60,"annotation":{"label":"One replica has fallen four seconds behind the primary."}},"tweenDurationMS":400,"tweenFrames":[{"root":{"id":"s0","type":"rectangle","width":100,"height":60}},{"root":{"id":"s1","type":"rectangle","width":100,"height":60}}]}"#,
        );
        let frames = board_frames(&sampled, 800);
        let planned = plan_segments(&sampled, &frames, &[], 0, None).unwrap();
        let total: u128 = planned
            .segments
            .iter()
            .map(|segment| segment.end_ns - segment.start_ns)
            .sum();
        assert_eq!(
            total,
            3890 * NANOS_PER_MILLI,
            "samples share the reading hold"
        );
        let last = planned.segments.last().unwrap();
        assert!(!last.tween_sample);
        assert_eq!(last.end_ns - last.start_ns, (3890 - 400) * NANOS_PER_MILLI);
    }

    #[test]
    fn continuous_translation_collapses_tween_samples() {
        let moving = r#"{
            "name":"moved",
            "layoutContinuity":true,
            "tweenDurationMS":100,
            "root":{"id":"r","type":"rectangle","width":10,"height":10},
            "shapes":[{"id":"a","type":"rectangle","pos":{"x":10,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}],
            "tweenFrames":[
                {"root":{"id":"r","type":"rectangle","width":10,"height":10},"shapes":[{"id":"a","type":"rectangle","pos":{"x":0,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}]},
                {"root":{"id":"r","type":"rectangle","width":10,"height":10},"shapes":[{"id":"a","type":"rectangle","pos":{"x":5,"y":0},"width":20,"height":20,"motionOffset":{"x":0,"y":0}}]}
            ]
        }"#;
        let root = diagram(&format!(
            r#"{{"root":{{"id":"root","type":"rectangle","width":10,"height":10}},"steps":[{moving}]}}"#
        ));
        let frames = board_frames(&root, 1000);
        let planned = plan_segments(&root, &frames, &[], 0, None).unwrap();
        assert_eq!(planned.segments.len(), 3, "root, collapsed tween, arrival");
        let tween = &planned.segments[1];
        assert!(tween.tween_sample);
        let track = tween
            .translations
            .as_ref()
            .expect("collapsed")
            .get("a")
            .expect("shape");
        assert_eq!(track.keyframes.last().unwrap().x, 10.0);
        assert_eq!(tween.end_ns - tween.start_ns, 100 * NANOS_PER_MILLI);
        assert_eq!(tween.moving_until_ns, 100 * NANOS_PER_MILLI);
        assert_eq!(tween.source, 1, "first sample remains the scene");
        let mid = sample(&planned, 63);
        assert_eq!(mid.segment, 1);
        assert_eq!(mid.repeats, 1);
        assert!(mid.local_ns > 0 && mid.local_ns < 100 * NANOS_PER_MILLI);

        let held = diagram(&format!(
            r#"{{"root":{{"id":"root","type":"rectangle","width":10,"height":10}},"steps":[{}]}}"#,
            moving.replace("\"layoutContinuity\":true,", "")
        ));
        let frames = board_frames(&held, 1000);
        let planned = plan_segments(&held, &frames, &[], 0, None).unwrap();
        assert_eq!(planned.segments.len(), 4, "no shared viewport, no collapse");
        assert!(
            planned
                .segments
                .iter()
                .all(|segment| segment.translations.is_none())
        );
    }
}
