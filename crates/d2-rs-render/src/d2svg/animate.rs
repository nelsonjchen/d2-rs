// SPDX-License-Identifier: MPL-2.0
// Port of D2 d2renderers/d2animate/d2animate.go.

use std::borrow::Cow;
use std::fmt::Write as _;
use std::io::Write as _;

use super::render::RenderOpts;
use crate::SvgPlaybackOptions;
use crate::target::{TargetDiagram, playback::PlaybackFrame};

mod compact;
mod frame_xml;
pub(crate) mod icon_timeline;
mod layer_camera;
mod layer_links;
mod layer_navigation;
mod layer_pullback;
mod motion_shape;
mod native_motion;
mod progress;
mod static_shapes;
pub(super) mod underline;

pub(crate) fn has_layer_portal(root: &TargetDiagram) -> bool {
    layer_navigation::Navigation::new(root, &[], &[]).has_layer_portal()
}

/// Layer zooms already introduce a board, so their destination starts with
/// its complete annotations.
pub(crate) fn annotation_camera_entries<'a>(
    root: &'a TargetDiagram,
    boards: impl Iterator<Item = (&'a TargetDiagram, bool)>,
) -> Vec<bool> {
    let (frames, clean): (Vec<_>, Vec<_>) = boards
        .map(|(diagram, clean)| {
            (
                PlaybackFrame {
                    diagram,
                    duration_ms: 1,
                    elapsed_ms: 0,
                    tween_sample: false,
                    uniform_start_ms: None,
                },
                clean,
            )
        })
        .unzip();
    let nav = layer_navigation::Navigation::new(root, &[], &frames);
    if !nav.has_layer_portal() {
        return vec![false; frames.len()];
    }
    clean
        .into_iter()
        .enumerate()
        .map(|(i, clean)| {
            (i != 0 && !nav.route_to(i - 1, i).is_empty()) || (clean && nav.has_inward_zoom(i))
        })
        .collect()
}

fn percentage(milliseconds: i64, total_ms: i64, uniform_start_ms: Option<f64>) -> String {
    let mut percent =
        100. * (milliseconds as f64 + uniform_start_ms.unwrap_or(0.)) / total_ms as f64;
    if uniform_start_ms.is_some() {
        // The old pose must be hidden on the display tick at the boundary.
        percent = (percent * 1e9).floor() / 1e9;
    }
    format_percentage(percent)
}

fn format_percentage(percent: f64) -> String {
    let value = format!("{percent:.9}");
    let trimmed = value.trim_end_matches('0').trim_end_matches('.');
    format!("{trimmed}%")
}

struct FrameClock<'a> {
    hash: &'a str,
    total_ms: i64,
    hidden: &'a str,
    visible: &'a str,
}

impl FrameClock<'_> {
    fn write(
        &self,
        output: &mut String,
        name: &str,
        index: usize,
        time: [i64; 2],
        fraction: [Option<f64>; 2],
    ) {
        let [start, end] = time;
        let [from, to] = fraction;
        let Self {
            hash,
            total_ms,
            hidden,
            visible,
        } = *self;
        write!(output, "@keyframes {name}-{hash}-{index}{{").unwrap();
        if start > 0 {
            write!(output, "0%{hidden}").unwrap();
        }
        write!(output, "{}{visible}", percentage(start, total_ms, from)).unwrap();
        if end < total_ms {
            write!(output, "{},100%{hidden}", percentage(end, total_ms, to)).unwrap();
        } else {
            write!(output, "100%{visible}").unwrap();
        }
        output.push('}');
    }
}

/// d2animate.Timeline. The caller has validated the target and interval.
pub(crate) fn timeline(
    root: &TargetDiagram,
    interval_ms: i64,
    descendants: bool,
) -> Vec<PlaybackFrame<'_>> {
    fn walk<'a>(
        frames: &mut Vec<PlaybackFrame<'a>>,
        board: &'a TargetDiagram,
        interval_ms: i64,
        descendants: bool,
    ) {
        if !board.is_folder_only || !descendants {
            frames.extend(board.playback_frames(interval_ms));
        }
        if descendants {
            for child in board.children() {
                walk(frames, child, interval_ms, true);
            }
        }
    }

    let mut frames = Vec::new();
    walk(&mut frames, root, interval_ms, descendants);
    frames
}

/// d2animate.Wrap.
pub(crate) fn wrap(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    interval_ms: i64,
) -> Result<Vec<u8>, String> {
    if interval_ms <= 0 || svgs.len() as u64 > (i64::MAX / interval_ms) as u64 {
        return Err("SVG animation duration must be positive and fit in milliseconds".into());
    }
    wrap_timed(root, svgs, opts, &vec![interval_ms; svgs.len()], true)
}

/// d2animate.WrapTimed.
pub(crate) fn wrap_timed(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    durations_ms: &[i64],
    share_artwork: bool,
) -> Result<Vec<u8>, String> {
    wrap_frames(root, svgs, opts, durations_ms, share_artwork, None)
}

fn layer_duration(root: &TargetDiagram, playback: Option<&SvgPlaybackOptions>) -> i64 {
    playback.map_or(0, |playback| {
        playback
            .layer_duration_ms
            .or_else(|| root.config.as_ref()?.animate_duration)
            .unwrap_or_default()
    })
}

pub(super) fn icon_schedules<'a>(
    root: &'a TargetDiagram,
    board_path: &[String],
    frames: &[PlaybackFrame<'a>],
    playback: Option<&SvgPlaybackOptions>,
) -> Result<Vec<Option<icon_timeline::Schedules<'a>>>, String> {
    let movement_ms = layer_duration(root, playback);
    icon_timeline::plan(root, board_path, frames, movement_ms)
}

pub(crate) fn wrap_timeline(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    durations_ms: &[i64],
    frames: &[PlaybackFrame<'_>],
    playback: &SvgPlaybackOptions,
    board_path: &[String],
) -> Result<Vec<u8>, String> {
    wrap_frames(
        root,
        svgs,
        opts,
        durations_ms,
        true,
        Some(DisplayTimeline {
            frames,
            playback,
            board_path,
        }),
    )
}

struct DisplayTimeline<'a> {
    frames: &'a [PlaybackFrame<'a>],
    playback: &'a SvgPlaybackOptions,
    board_path: &'a [String],
}

fn wrap_frames(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    opts: &RenderOpts,
    durations_ms: &[i64],
    share_artwork: bool,
    timeline: Option<DisplayTimeline<'_>>,
) -> Result<Vec<u8>, String> {
    super::target_validation::validate(root)?;
    if svgs.len() != durations_ms.len() {
        return Err("animation requires one duration per SVG frame".into());
    }
    let movement_ms = layer_duration(root, timeline.as_ref().map(|timeline| timeline.playback));
    if !(0..=d2_rs_language::compiler::MAX_TWEEN_DURATION_MS).contains(&movement_ms) {
        return Err(format!("invalid layer transition duration {movement_ms}ms"));
    }
    let mut total_ms = 0i64;
    let mut uniform = true;
    for &duration in durations_ms {
        if duration <= 0 || duration > i64::MAX - total_ms {
            return Err("animation duration must be positive and fit in milliseconds".into());
        }
        total_ms += duration;
        uniform &= duration == durations_ms[0];
    }

    let diagram_hash = root.hash_id(opts.salt.as_deref())?;
    let frames = timeline
        .as_ref()
        .map_or(&[][..], |timeline| timeline.frames);
    let mut nav = timeline
        .as_ref()
        .filter(|_| layer_links::has_links(frames))
        .map(|timeline| layer_navigation::Navigation::new(root, timeline.board_path, frames));
    let routes = nav
        .as_ref()
        .filter(|_| movement_ms > 0)
        .map_or_else(layer_camera::Routes::new, |nav| nav.playback_routes(frames));
    let mut durations_ms = Cow::Borrowed(durations_ms);
    if !routes.is_empty() {
        let durations = durations_ms.to_mut();
        for (&i, route) in &routes {
            durations[i] =
                durations[i].max(layer_camera::RouteTiming::new(route, movement_ms).duration_ms());
        }
        total_ms = durations
            .iter()
            .try_fold(0i64, |sum, &ms| sum.checked_add(ms))
            .ok_or("animation duration must be positive and fit in milliseconds")?;
        uniform = durations.iter().all(|&ms| ms == durations[0]);
    }
    let layer_links::BoundLinks {
        artwork: linked_artwork,
        mut links,
    } = nav
        .as_mut()
        .map_or_else(layer_links::BoundLinks::default, |nav| {
            layer_links::bind(nav, frames, svgs, &diagram_hash, movement_ms)
        });
    let slots = nav
        .as_ref()
        .map_or_else(Vec::new, |nav| layer_links::slots(nav, frames, &links));
    let has_camera = !routes.is_empty() || links.iter().any(layer_links::Link::has_camera);
    let has_pullback = routes
        .values()
        .chain(links.iter().map(|link| &link.legs))
        .any(|legs| layer_pullback::is_pullback(legs));
    let pad = opts.pad.unwrap_or(super::render::DEFAULT_PADDING);
    let camera = if has_camera {
        Some(layer_camera::Viewport::fit(
            nav.as_ref().unwrap(),
            frames,
            svgs,
            pad,
        )?)
    } else {
        None
    };
    let (left, top, width, height) = if let Some(camera) = &camera {
        (0, 0, camera.size[0], camera.size[1])
    } else {
        world_viewport(root, svgs, pad)?
    };
    let (art_w, art_h) = if let Some(scale) = opts.scale {
        let scaled_width = (scale * width as f64).ceil();
        let scaled_height = (scale * height as f64).ceil();
        let limit = i64::MAX as f64;
        if !(scale > 0.
            && (0. ..limit).contains(&scaled_width)
            && (0. ..limit).contains(&scaled_height))
        {
            let scale = super::geo::go_format_v(scale);
            return Err(format!("SVG scale {scale} produces invalid dimensions"));
        }
        (scaled_width as i64, scaled_height as i64)
    } else {
        (width, height)
    };
    let mut transitions = String::new();
    if timeline.is_some() {
        write!(transitions, "@media(prefers-reduced-motion:reduce){{svg[data-d2-animation={diagram_hash}]>g,.d2-footer-{diagram_hash}>*{{animation-play-state:paused!important}}}}").unwrap();
    }
    let progress = timeline.as_ref().filter(|timeline| {
        timeline.playback.show_progress && total_ms > 0 && width > 0 && height > 0
    });
    if has_pullback && !links.is_empty() {
        let sibling = if progress.is_some() { "*>" } else { "" };
        write!(transitions, ".d2-layer-link-{diagram_hash}:target~{sibling}.d2-frame-{diagram_hash}{{filter:none!important}}").unwrap();
    }
    let (canvas_w, canvas_h, footer, linked_matte) = if let Some(timeline) = progress {
        let line_height = progress::line_height(art_w, art_h);
        let canvas_h = art_h
            .checked_add(progress::GAP + line_height)
            .ok_or("animation progress footer exceeds the supported SVG height")?;
        let (footer, linked_matte) = progress::Footer {
            width: art_w,
            top: art_h,
            line_height,
            total_ms,
            hash: &diagram_hash,
            frames,
            durations: &durations_ms,
            opts,
            explicit: &timeline.playback.progress_color,
            links: &links,
            slots: &slots,
            has_camera,
            has_pullback,
        }
        .render(&mut transitions)?;
        (art_w, canvas_h, footer, linked_matte)
    } else {
        (width, height, String::new(), false)
    };
    let mut buf = String::new();
    if opts.no_xml_tag != Some(true) {
        buf.push_str(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    }
    buf.push_str(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink""#,
    );
    if opts.omit_version != Some(true) {
        buf.push_str(&format!(r#" d2Version="{}""#, super::render::VERSION));
    }
    let alignment = if opts.center == Some(true) {
        "xMidYMid"
    } else {
        "xMinYMin"
    };
    write!(
        buf,
        r#" preserveAspectRatio="{alignment} meet" viewBox="0 0 {canvas_w} {canvas_h}""#
    )
    .unwrap();
    if opts.scale.is_some() {
        let outer_h = if progress.is_some() { canvas_h } else { art_h };
        write!(buf, r#" width="{art_w}" height="{outer_h}""#).unwrap();
    }
    buf.push('>');
    if progress.is_some() {
        layer_links::write_targets(&mut buf, &diagram_hash, &links);
    }
    let scaled_art = progress.is_some() && opts.scale.is_some();
    let (inner_w, inner_h) = if scaled_art {
        (art_w, art_h)
    } else {
        (width, height)
    };
    write!(buf, r#"<svg class="d2-svg" width="{inner_w}" height="{inner_h}" viewBox="{left} {top} {width} {height}""#).unwrap();
    if scaled_art {
        write!(buf, r#" preserveAspectRatio="{alignment} meet""#).unwrap();
    }
    if timeline.is_some() {
        write!(buf, r#" data-d2-animation="{diagram_hash}""#).unwrap();
    }
    buf.push('>');
    let original: Vec<_> = if links.is_empty() {
        svgs.iter().map(Vec::as_slice).collect()
    } else {
        linked_artwork.iter().map(AsRef::as_ref).collect()
    };
    let text = (share_artwork && svgs.len() > 1)
        .then(|| {
            original
                .iter()
                .map(|frame| std::str::from_utf8(frame).ok())
                .collect::<Option<Vec<_>>>()
        })
        .flatten();
    let native = text
        .as_deref()
        .filter(|_| links.is_empty() && !has_camera)
        .and_then(|rendered| native_motion::compose(frames, rendered, &diagram_hash, total_ms));
    let need_frame_clock = native
        .as_ref()
        .is_none_or(|motion| motion.needs_frame_clock)
        || footer.contains("d2Transition-");
    if let Some(motion) = &native {
        transitions.push_str(&motion.css);
        write!(transitions, "@media(prefers-reduced-motion:reduce){{svg[data-d2-animation={diagram_hash}] *{{animation-play-state:paused!important}}}}").unwrap();
    }
    let discrete = text.as_deref().filter(|_| native.is_none());
    let stationary = discrete.and_then(|frames| static_shapes::share(root, frames, &diagram_hash));
    let stationary_frames = stationary
        .as_ref()
        .map(|(_, frames)| frames.iter().map(String::as_str).collect::<Vec<_>>());
    let shared = stationary_frames
        .as_deref()
        .or(discrete)
        .and_then(|frames| compact::share(frames, &diagram_hash));
    let defs = stationary.as_ref().map_or("", |(defs, _)| defs);
    let graphics = shared.as_ref().map_or("", |(defs, _)| defs);
    let reduced = shared.as_ref().or(stationary.as_ref()).map(|(_, frames)| {
        frames
            .iter()
            .map(|frame| frame.as_bytes())
            .collect::<Vec<_>>()
    });
    let native_artwork = native.as_ref().map(|motion| [motion.art.as_bytes()]);
    let artwork = native_artwork
        .as_ref()
        .map(|art| art.as_slice())
        .or(reduced.as_deref())
        .unwrap_or(&original);
    let artwork_size: usize = artwork.iter().map(|frame| frame.len()).sum();

    // A stationary run already uses references, so its font scan uses the
    // full target corpus. Otherwise scan the original artwork for font subsets.
    let (style_frames, style_graphics) = if stationary.is_some() || native.is_some() {
        (artwork, graphics)
    } else {
        (original.as_slice(), "")
    };
    let source_size = style_frames.iter().map(|frame| frame.len()).sum::<usize>();
    let mut svgs_str = String::with_capacity(
        footer.len() + defs.len() + style_graphics.len() + source_size + style_frames.len(),
    );
    svgs_str.push_str(&footer);
    svgs_str.push_str(defs);
    svgs_str.push_str(style_graphics);
    for svg in style_frames {
        svgs_str += &String::from_utf8_lossy(svg);
        svgs_str.push(' ');
    }
    let (mut hidden, mut visible) = if slots.is_empty() && (!uniform || artwork.len() > 100) {
        (
            String::from("{clip-path:inset(50%)"),
            String::from("{clip-path:none"),
        )
    } else {
        (String::from("{opacity:0"), String::from("{opacity:1"))
    };
    // Transparent frames still receive pointer and keyboard events.
    // Link and camera rules join the timeline CSS already in `transitions`.
    if svgs_str.contains("<a ") || svgs_str.contains("<title>") {
        write!(
            transitions,
            ".{diagram_hash} a{{visibility:var(--d2-link-visibility,inherit)}}"
        )
        .unwrap();
        hidden.push_str(";pointer-events:none;--d2-link-visibility:hidden");
        visible.push_str(";pointer-events:inherit;--d2-link-visibility:initial");
    }
    if has_camera || !links.is_empty() {
        write!(transitions, ".d2-frame-{diagram_hash}>g>g>g{{visibility:var(--d2-link-visibility,inherit)}}.d2-frame-{diagram_hash} :where(defs,mask,marker,clipPath,pattern){{visibility:visible}}").unwrap();
    }
    hidden.push('}');
    visible.push('}');
    let clock = FrameClock {
        hash: &diagram_hash,
        total_ms,
        hidden: &hidden,
        visible: &visible,
    };
    let frame_start = |i: usize| frames.get(i).and_then(|frame| frame.uniform_start_ms);
    if need_frame_clock {
        let mut start_ms = 0;
        for (i, duration) in durations_ms.iter().enumerate() {
            let end_ms = start_ms + duration;
            let fraction = [frame_start(i), frame_start(i + 1)];
            clock.write(
                &mut transitions,
                "d2Transition",
                i,
                [start_ms, end_ms],
                fraction,
            );
            if let Some(slot) = slots.get(i).filter(|slot| slot.count > 1) {
                FrameClock {
                    total_ms: slot.total_ms,
                    ..clock
                }
                .write(
                    &mut transitions,
                    "d2LayerStep",
                    i,
                    [slot.start_ms, slot.start_ms + frames[i].duration_ms],
                    fraction,
                );
            }
            start_ms = end_ms;
        }
    }
    if need_frame_clock && frames.iter().any(|frame| frame.tween_sample) {
        transitions.push_str("@media(prefers-reduced-motion:reduce){");
        let mut start_ms = 0;
        let mut i = 0;
        while i < frames.len() {
            let board = i + frames[i..]
                .iter()
                .take_while(|frame| frame.tween_sample)
                .count();
            let end = board
                + 1
                + frames[board + 1..]
                    .iter()
                    .take_while(|frame| frame.tween_sample)
                    .count();
            let duration: i64 = frames[i..end].iter().map(|frame| frame.duration_ms).sum();
            for sample in (i..end).filter(|&j| j != board) {
                write!(
                    transitions,
                    "@keyframes d2Transition-{diagram_hash}-{sample}{{0%,100%{hidden}}}"
                )
                .unwrap();
            }
            clock.write(
                &mut transitions,
                "d2Transition",
                board,
                [start_ms, start_ms + duration],
                [frame_start(i), frame_start(end)],
            );
            start_ms += duration;
            i = end;
        }
        transitions.push('}');
    }
    if let Some(camera) = &camera {
        if !routes.is_empty() {
            layer_camera::write_playback(
                &mut transitions,
                &diagram_hash,
                &durations_ms,
                total_ms,
                movement_ms,
                camera,
                &routes,
            );
        }
        layer_links::write_click_zooms(
            &mut transitions,
            &mut links,
            &diagram_hash,
            camera,
            movement_ms,
        );
    }
    super::stylesheet::write_animation_styles(
        &mut buf,
        &diagram_hash,
        &svgs_str,
        root,
        opts,
        &transitions,
    )?;
    let has_icon_clocks = svgs_str.contains(r#"class="d2-icon-tour-clock""#);
    drop(svgs_str);
    if !links.is_empty() {
        layer_links::write_navigation(
            &mut buf,
            &diagram_hash,
            &links,
            &slots,
            progress.is_some(),
            linked_matte,
        );
        if progress.is_none() {
            layer_links::write_targets(&mut buf, &diagram_hash, &links);
        }
    }

    if has_icon_clocks {
        let outer_fragments = progress.is_some() && !links.is_empty();
        icon_timeline::write_clocks(&mut buf, &diagram_hash, &links, &slots, outer_fragments);
    }

    let style_prefix = format!(r#"<g style="animation: d2Transition-{diagram_hash}-"#);
    let style_suffix = format!(r#" {total_ms}ms steps(1,end) infinite""#);
    let attribute_size = style_prefix.len() + style_suffix.len() + svgs.len().to_string().len();
    let mut output = buf.into_bytes();
    output.reserve(
        defs.len()
            + graphics.len()
            + artwork_size
            + footer.len()
            + svgs.len() * attribute_size
            + "</svg></svg>".len(),
    );
    output.extend_from_slice(defs.as_bytes());
    output.extend_from_slice(graphics.as_bytes());
    let mut wrapper = String::new();
    for (i, svg) in artwork.iter().enumerate() {
        if has_camera || !links.is_empty() {
            wrapper.clear();
            open_layer_frame(
                &mut wrapper,
                &diagram_hash,
                i,
                total_ms,
                &slots,
                true,
                linked_matte,
            );
            output.extend_from_slice(wrapper.as_bytes());
            let [dx, dy] = camera.as_ref().map_or([0, 0], |camera| camera.offsets[i]);
            write!(output, r#"<g transform="translate({dx} {dy})">"#).unwrap();
            output.extend_from_slice(svg);
            output.extend_from_slice(b"</g></g></g></g>");
        } else if native.is_none()
            && let Some(opening) = svg.windows(2).position(|bytes| bytes == b"<g")
        {
            output.extend_from_slice(&svg[..opening]);
            write!(output, "{style_prefix}{i}{style_suffix}").unwrap();
            output.extend_from_slice(&svg[opening + 2..]);
        } else {
            output.extend_from_slice(svg);
        }
    }
    output.extend_from_slice(b"</svg>");
    output.extend_from_slice(footer.as_bytes());
    output.extend_from_slice(b"</svg>");
    Ok(output)
}

fn world_viewport(
    root: &TargetDiagram,
    svgs: &[Vec<u8>],
    pad: i64,
) -> Result<(i64, i64, i64, i64), String> {
    let ((tlx, tly), (brx, bry)) = root.nested_go_bounding_box()?;
    let dimensions_error = || "animation viewport dimensions exceed the supported range".to_owned();
    let x1 = tlx.checked_sub(pad).ok_or_else(dimensions_error)?;
    let y1 = tly.checked_sub(pad).ok_or_else(dimensions_error)?;
    let x2 = brx.checked_add(pad).ok_or_else(dimensions_error)?;
    let y2 = bry.checked_add(pad).ok_or_else(dimensions_error)?;
    let (mut left, mut top) = (x1.min(x2), y1.min(y2));
    let (mut right, mut bottom) = (x1.max(x2), y1.max(y2));
    for svg in svgs {
        if let Some(frame) = layer_camera::read_viewbox(svg) {
            if frame.left >= frame.right || frame.top >= frame.bottom {
                continue;
            }
            if left >= right || top >= bottom {
                (left, top, right, bottom) = (frame.left, frame.top, frame.right, frame.bottom);
            } else {
                left = left.min(frame.left);
                top = top.min(frame.top);
                right = right.max(frame.right);
                bottom = bottom.max(frame.bottom);
            }
        }
    }
    let width = right.checked_sub(left).ok_or_else(dimensions_error)?;
    let height = bottom.checked_sub(top).ok_or_else(dimensions_error)?;
    Ok((left, top, width, height))
}

/// The outer group owns the tour clock. Its descendants host the local step
/// clock and the camera so the fragment selector can control each independently.
fn open_layer_frame(
    out: &mut String,
    hash: &str,
    index: usize,
    total_ms: i64,
    slots: &[layer_navigation::LayerSlot],
    artwork: bool,
    linked_matte: bool,
) {
    out.push_str("<g");
    if artwork {
        write!(out, r#" id="d2-frame-{hash}-{index}""#).unwrap();
    }
    write!(out, r#" class="d2-frame-{hash}"#).unwrap();
    if linked_matte {
        write!(out, " d2-frame-{hash}-{index}").unwrap();
    }
    let slot = slots.get(index);
    if let Some(slot) = slot {
        write!(out, " d2-layer-{hash}-{}", slot.id).unwrap();
    }
    out.push_str(r#"" style=""#);
    if let Some(slot) = slot.filter(|slot| slot.count > 1) {
        write!(
            out,
            "--d2-slot:d2LayerStep-{hash}-{index} {}ms steps(1,end);",
            slot.total_ms
        )
        .unwrap();
    }
    write!(
        out,
        r#"animation: d2Transition-{hash}-{index} {total_ms}ms steps(1,end) infinite"><g><g>"#
    )
    .unwrap();
}

pub(crate) fn video_layer_departures(
    root: &TargetDiagram,
    frames: &[PlaybackFrame<'_>],
    board_path: &[String],
) -> Vec<Option<crate::VideoLayerRoute>> {
    let mut routes = vec![None; frames.len()];
    if frames.len() < 2 {
        return routes;
    }
    let nav = layer_navigation::Navigation::new(root, board_path, frames);
    let exact: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| !frame.tween_sample)
        .map(|(index, _)| index)
        .collect();
    for pair in exact.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        if frames[to]
            .diagram
            .tween_frames
            .as_ref()
            .is_some_and(|tween| !tween.is_empty())
        {
            continue;
        }
        if let Some(route) = video_route(&nav, from, to) {
            routes[from] = Some(route);
        }
    }
    routes
}

pub(crate) fn video_layer_return_route(
    root: &TargetDiagram,
    frames: &[PlaybackFrame<'_>],
    board_path: &[String],
) -> Option<crate::VideoLayerRoute> {
    let exact: Vec<usize> = frames
        .iter()
        .enumerate()
        .filter(|(_, frame)| !frame.tween_sample)
        .map(|(index, _)| index)
        .collect();
    let (first, last) = (*exact.first()?, *exact.last()?);
    if first == last
        || frames[first]
            .diagram
            .tween_frames
            .as_ref()
            .is_some_and(|tween| !tween.is_empty())
    {
        return None;
    }
    video_route(
        &layer_navigation::Navigation::new(root, board_path, frames),
        last,
        first,
    )
}

fn video_route(
    nav: &layer_navigation::Navigation<'_>,
    from: usize,
    to: usize,
) -> Option<crate::VideoLayerRoute> {
    let legs = nav.route_to(from, to);
    if legs.is_empty() {
        return None;
    }
    let pullback = layer_pullback::is_pullback(&legs);
    Some(crate::VideoLayerRoute {
        pullback,
        legs: legs
            .into_iter()
            .map(|leg| crate::VideoLayerLeg {
                from: leg.from,
                to: leg.to,
                inward: leg.zoom.inward,
                portal_x: leg.zoom.portal.x,
                portal_y: leg.zoom.portal.y,
                portal_width: leg.zoom.portal.width,
                portal_height: leg.zoom.portal.height,
            })
            .collect(),
    })
}

pub(crate) fn video_route_duration_ms(legs: usize, movement_ms: i64) -> i64 {
    layer_camera::RouteTiming::plan(legs, movement_ms).duration_ms()
}

pub(crate) fn video_route_sample(legs: usize, movement_ms: i64, elapsed_ms: f64) -> (usize, f64) {
    layer_camera::RouteTiming::plan(legs, movement_ms).sample(elapsed_ms)
}

pub(crate) fn video_pullback_position(legs: usize, progress: f64) -> (usize, f64) {
    layer_pullback::pullback_position(legs, progress)
}

pub(crate) fn video_zoom_poses(
    portal: (i64, i64, i64, i64),
    inward: bool,
    canvas: (i64, i64),
    progress: f64,
) -> (crate::VideoCameraPose, crate::VideoCameraPose) {
    let zoom = layer_camera::Zoom {
        portal: rect(portal),
        inward,
    };
    let (parent, child) = zoom.poses([canvas.0, canvas.1], progress);
    (camera_pose(parent, 0.0), camera_pose(child, 0.0))
}

pub(crate) fn video_pullback_poses(
    canvas: (i64, i64),
    previous: Option<(i64, i64, i64, i64)>,
    portal: (i64, i64, i64, i64),
    next: Option<(i64, i64, i64, i64)>,
    local: f64,
) -> (crate::VideoCameraPose, crate::VideoCameraPose) {
    let (parent, parent_blur, child, child_blur) = layer_pullback::pullback_camera_poses(
        [canvas.0, canvas.1],
        previous.map(rect),
        rect(portal),
        next.map(rect),
        local,
    );
    (
        camera_pose(parent, parent_blur),
        camera_pose(child, child_blur),
    )
}

fn rect(value: (i64, i64, i64, i64)) -> layer_camera::Rect {
    layer_camera::Rect {
        x: value.0,
        y: value.1,
        width: value.2,
        height: value.3,
    }
}

fn camera_pose(pose: layer_camera::Pose, blur: f64) -> crate::VideoCameraPose {
    crate::VideoCameraPose {
        scale: pose.scale,
        dx: pose.dx,
        dy: pose.dy,
        opacity: pose.opacity,
        blur,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sampled_caption_controls_svg_viewport_and_mask() {
        // The authored caption can extend past the free tip of the sample.
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "isFolderOnly": false,
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "a", "type": "rectangle", "width": 20, "height": 20,
                        "strokeWidth": 2, "stroke": "black", "opacity": 1
                    }],
                    "connections": [{
                        "id": "edge", "src": "a", "srcArrow": "none", "dstArrow": "none",
                        "route": [{"x": 20, "y": 10}, {"x": 30, "y": 10}],
                        "strokeWidth": 2, "stroke": "black", "opacity": 1,
                        "label": "Request", "fontSize": 16, "labelWidth": 46, "labelHeight": 20,
                        "labelPosition": "INSIDE_MIDDLE_CENTER",
                        "motionLabel": {"x": 100, "y": 11, "opacity": 0.35}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions {
            pad: 0.0,
            ..Default::default()
        };
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"width="147" height="32" viewBox="-1 -1 147 32""#));
        assert!(
            svg.contains(r#"<rect x="98" y="11" width="50" height="20" fill="rgba(0,0,0,0.35)"/>"#)
        );
        assert!(svg.contains(r#"<g opacity="0.35"><text x="123" y="27""#));
    }

    #[test]
    fn sampled_grid_clips_shapes_connections_and_appendix_icons() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "a", "type": "rectangle", "width": 80, "height": 20,
                        "strokeWidth": 2, "stroke": "black", "opacity": 0.5,
                        "tooltip": "Cell details",
                        "motionClip": {"x": 4, "y": -2, "width": 16, "height": 24}
                    }],
                    "connections": [{
                        "id": "edge", "src": "a", "srcArrow": "none", "dstArrow": "none",
                        "route": [{"x": 10, "y": 10}, {"x": 40, "y": 10}],
                        "strokeWidth": 2, "stroke": "black", "opacity": 1,
                        "motionClip": {"x": 4, "y": 0, "width": 16, "height": 20}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        let shape_viewport =
            r#"<svg x="4" y="-2" width="16" height="24" viewBox="4 -2 16 24" overflow="hidden">"#;
        assert!(svg.contains(&format!(
            r#"{shape_viewport}<g class="YQ==" style='opacity:0.5'>"#
        )));
        assert!(svg.contains(&format!(r#"{shape_viewport}<g opacity="0.5">"#)));
        assert!(svg.contains(
            r#"<svg x="4" y="0" width="16" height="20" viewBox="4 0 16 20" overflow="hidden"><g class="ZWRnZQ==">"#
        ));
    }

    #[test]
    fn sampled_container_outline_traces_from_the_top_center() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "container", "type": "rectangle",
                        "pos": {"x": 10, "y": 20}, "width": 100, "height": 60,
                        "outlineProgress": 0.5, "strokeWidth": 2,
                        "stroke": "black", "fill": "white", "opacity": 1
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"d="M 10 50 L 10 20 L 60 20 L 110 20 L 110 50""#));
    }

    #[test]
    fn sampled_latex_uses_the_motion_anchor_and_scale() {
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 40,
                "tweenFrames": [{
                    "shapes": [{
                        "id": "formula", "type": "text", "language": "latex",
                        "width": 40, "height": 20, "label": "x^2",
                        "labelWidth": 20, "labelHeight": 12, "opacity": 1,
                        "motionScale": 0.5, "motionLabelTopLeft": {"x": 3, "y": 8}
                    }]
                }]
            }]
        }"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 100).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert!(svg.contains(r#"transform="translate(3 8) scale(0.5)""#));
    }

    #[test]
    fn sampled_step_preserves_the_authored_endpoint_in_svg_playback() {
        // v0.10.0 d2animate.TestTimelineSampleBoundaries splits the last 34ms
        // between the interpolated board and the exact authored endpoint.
        let target = br#"{"steps":[{"tweenDurationMS":101,"tweenFrames":[{},{},{}]}]}"#;
        let options = crate::RenderOptions::default();
        let svg = super::super::render_cli_animated(target, &options, false, 101).unwrap();
        let svg = String::from_utf8(svg).unwrap();
        assert_eq!(svg.matches("202ms steps(1,end) infinite").count(), 5);
        for boundary in ["50%", "66.336633663%", "83.168316832%", "91.584158416%"] {
            assert!(svg.contains(&format!("{boundary}{{clip-path:none}}")));
        }
    }

    #[test]
    fn sampled_strokes_keep_fractional_geometry_and_distinct_markers() {
        // D2 v0.10.0's SVG timeline preserves the fractional part of each
        // sample in the recursive hash, shaft insets, and arrowhead geometry.
        let target = br#"{
            "isFolderOnly": true,
            "steps": [{
                "tweenDurationMS": 80,
                "tweenFrames": [{
                    "root": {"strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black"},
                    "shapes": [{
                        "id": "a", "type": "rectangle", "opacity": 1, "width": 20, "height": 20,
                        "strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black"
                    }],
                    "connections": [{
                        "id": "one", "src": "a", "srcArrow": "none", "dstArrow": "triangle",
                        "strokeWidth": 2, "strokeWidthOffset": 0.25, "stroke": "black", "opacity": 1,
                        "route": [{"x": 20, "y": 10}, {"x": 100, "y": 10}]
                    }, {
                        "id": "two", "src": "a", "srcArrow": "none", "dstArrow": "triangle",
                        "strokeWidth": 2, "strokeWidthOffset": 0.5, "stroke": "black", "opacity": 1,
                        "route": [{"x": 20, "y": 20}, {"x": 100, "y": 20}]
                    }]
                }],
                "shapes": [{
                    "id": "a", "type": "rectangle", "opacity": 1, "width": 20, "height": 20,
                    "strokeWidth": 2, "stroke": "black"
                }]
            }]
        }"#;
        let options = crate::RenderOptions {
            pad: 0.,
            ..Default::default()
        };
        let render = |bytes: &[u8]| super::super::render_cli_animated(bytes, &options, false, 100);
        let svg = String::from_utf8(render(target).unwrap()).unwrap();
        let doc = roxmltree::Document::parse(&svg).unwrap();
        assert!(svg.contains("d2Transition-d2-1632514970-0"));
        assert!(svg.contains(r#"viewBox="-6 -6 112 32""#));
        assert!(svg.contains(r#"stroke-width="2.25""#));
        assert!(svg.contains(r#"style="stroke-width:2;""#));

        let cases = [
            ("M 22.25 10 L 96.625 10", "2.25", "10.75", "13"),
            ("M 22.375 20 L 96.25 20", "2.5", "11.5", "14"),
        ];
        for (route, stroke, width, height) in cases {
            let shaft = doc
                .descendants()
                .find(|node| node.attribute("d") == Some(route))
                .unwrap();
            assert_eq!(
                shaft.attribute("style").unwrap(),
                format!("stroke-width:{stroke};"),
            );
            let marker_id = shaft
                .attribute("marker-end")
                .unwrap()
                .strip_prefix("url(#")
                .unwrap()
                .strip_suffix(')')
                .unwrap();
            let marker = doc
                .descendants()
                .find(|node| node.attribute("id") == Some(marker_id))
                .unwrap();
            assert_eq!(marker.attribute("markerWidth"), Some(width));
            assert_eq!(marker.attribute("markerHeight"), Some(height));
        }

        let mut invalid: serde_json::Value = serde_json::from_slice(target).unwrap();
        invalid["steps"][0]["tweenFrames"][0]["root"]["strokeWidthOffset"] = 1.into();
        let invalid = serde_json::to_vec(&invalid).unwrap();
        let error = render(&invalid).unwrap_err();
        assert!(
            error.contains("strokeWidthOffset has invalid value 1: must be subpixel"),
            "{error}",
        );
    }

    #[test]
    fn sampled_underlines_follow_plain_lines_and_markdown_runs() {
        let plain = serde_json::json!({
            "id": "plain", "type": "rectangle", "opacity": 1,
            "width": 120, "height": 70, "fontSize": 16, "bold": true,
            "label": "First line\nSecond line", "labelWidth": 80, "labelHeight": 37,
        });
        let markdown = serde_json::json!({
            "id": "markdown", "type": "text", "opacity": 1, "pos": {"y": 100},
            "width": 75, "height": 24, "fontSize": 16, "labelWidth": 75, "labelHeight": 24,
            "label": "**Alpha** beta", "language": "markdown",
        });
        let mut sampled_plain = plain.clone();
        let mut sampled_markdown = markdown.clone();
        sampled_plain["underlineProgress"] = 0.25.into();
        sampled_markdown["underlineProgress"] = 0.25.into();
        let mut target = serde_json::json!({
            "config": {"animateInterval": 80, "animateDuration": 40},
            "shapes": [plain.clone(), markdown.clone()],
            "steps": [{
                "shapes": [plain, markdown], "tweenDurationMS": 40,
                "tweenFrames": [{"shapes": [sampled_plain, sampled_markdown]}],
            }]
        });
        let target_bytes = target.to_string();
        let diagram = super::TargetDiagram::decode_json(target_bytes.as_bytes())
            .unwrap()
            .unwrap();
        let hash_input = String::from_utf8(diagram.hash_input().unwrap()).unwrap();
        assert!(hash_input.contains(r#"{"animateInterval":80,"animateDuration":40,"sketch":"#));
        assert_eq!(hash_input.matches(r#""underlineProgress":0.25"#).count(), 2);

        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(&target.to_string().into_bytes(), &options, false, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        // See v0.10.0 object_writer.go animatedUnderline and
        // markdown_svg.go RunUnderlineProgress. Only the run intersecting
        // the pen is clipped. The painted duplicate is hidden from selection
        // and the accessibility tree.
        let ink = r#"style="text-anchor:middle;font-size:16px;clip-path:inset(-100% 75% -100% -100%) fill-box;user-select:none" aria-hidden="true">"#;
        for label in ["First line", "Second line"] {
            assert!(svg.contains(&format!("{ink}{label}</text>")));
        }
        assert!(
            svg.contains(r#"fill-box;user-select:none" text-decoration="underline">Alpha</text>"#)
        );
        assert!(!svg.contains(r#"text-decoration="underline"> beta</text>"#));
        assert_eq!(svg.matches(r#"aria-hidden="true""#).count(), 3);

        target["steps"][0]["tweenFrames"][0]["shapes"][0]["underlineProgress"] = 1.01.into();
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("underlineProgress has invalid value 1.01"),
            "{error}"
        );
    }

    #[test]
    fn sampled_strike_preserves_shared_ink_and_retracts_plain_ranges() {
        let plain = serde_json::json!({
            "id": "plain", "type": "rectangle", "opacity": 1, "width": 120, "height": 70,
            "fontSize": 20, "labelWidth": 80, "labelHeight": 25, "label": "old route",
        });
        let markdown = serde_json::json!({
            "id": "markdown", "type": "text", "opacity": 1, "pos": {"y": 100},
            "width": 75, "height": 24, "fontSize": 16, "labelWidth": 75, "labelHeight": 24,
            "label": "~~hot path~~", "language": "markdown",
        });
        let mut sampled_plain = plain.clone();
        sampled_plain["markdownStrike"] = serde_json::json!({
            "from": "o~~ld rou~~te", "progress": 0.5, "plainRanges": [[0.25, 0.75]],
        });
        let mut sampled_markdown = markdown.clone();
        sampled_markdown["markdownStrike"] =
            serde_json::json!({"from": "~~hot~~ path", "progress": 0.5});
        let mut previous_markdown = markdown.clone();
        previous_markdown["label"] = "~~hot~~ path".into();
        let mut target = serde_json::json!({
            "shapes": [plain.clone(), previous_markdown],
            "steps": [{
                "shapes": [plain, markdown],
                "tweenDurationMS": 60,
                "tweenFrames": [{"shapes": [sampled_plain, sampled_markdown]}],
            }]
        });
        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(&target.to_string().into_bytes(), &options, false, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        let frames: Vec<_> = svg
            .split(r#"style="animation: d2Transition-"#)
            .skip(1)
            .collect();
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[1].matches(r#"width="20" height="1.25""#).count(), 1);
        // v0.10.1 svg.FormatFloat prints integral coordinates as integers.
        // The sample still paints all of "hot" and half of the added span.
        for attrs in [
            r#"x="0" y="12" width="22.781" height="1""#,
            r#"x="22.781" y="12" width="17.125" height="1""#,
        ] {
            assert_eq!(frames[1].matches(attrs).count(), 1, "{attrs}");
        }
        assert!(frames[2].contains(r#"x="0" y="12" width="57.031" height="1""#));
        target["steps"][0]["tweenFrames"][0]["shapes"][0]["markdownStrike"]["plainRanges"] =
            serde_json::json!([[0.25, 0.75], [0.5, 0.9]]);
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("markdownStrike.plainRanges must be ordered"),
            "{error}"
        );
    }

    #[test]
    fn sampled_sketch_fill_erases_over_clear_paper() {
        let shape = serde_json::json!({
            "id": "a", "type": "rectangle", "opacity": 1, "width": 80, "height": 40,
            "strokeWidth": 2, "stroke": "black", "fill": "#fecd86",
        });
        let mut sample = shape.clone();
        sample["sketchFillTransition"] =
            serde_json::json!({"from": "#fecd86", "to": "transparent", "progress": 0.25});
        let mut endpoint = shape.clone();
        endpoint["fill"] = "transparent".into();
        let mut target = serde_json::json!({
            "shapes": [shape],
            "steps": [{
                "shapes": [endpoint], "tweenDurationMS": 40,
                "tweenFrames": [{"shapes": [sample]}],
            }]
        });
        let options = crate::RenderOptions::default();
        let render = |target: &serde_json::Value| {
            super::super::render_cli_animated(target.to_string().as_bytes(), &options, true, 80)
        };
        let svg = String::from_utf8(render(&target).unwrap()).unwrap();
        let frames: Vec<_> = svg
            .split(r#"style="animation: d2Transition-"#)
            .skip(1)
            .collect();
        assert_eq!(frames.len(), 3);
        // v0.10.0 SamplePencilFill draws the inverse 75% pass at this point
        // in an erase. The release's first stroke uses the settled band width.
        assert!(frames[1].contains(r#"d="M10.398134 -8L13.601866 -8L-6.398134 12"#));
        assert!(frames[1].contains(r#"<rect width="80" height="40" fill="transparent"/>"#));
        assert!(frames[1].contains(r##"<use fill="#fecd86" href="#pencil-"##));
        assert!(frames[1].contains(r#"fill="url(#pencil-"#));
        assert!(!frames[0].contains("pencil-"));
        assert!(!frames[2].contains("pencil-"));

        let transition =
            &mut target["steps"][0]["tweenFrames"][0]["shapes"][0]["sketchFillTransition"];
        transition["to"] = "url(#other-paint)".into();
        let error = render(&target).unwrap_err();
        assert!(
            error.contains("sketchFillTransition requires solid fills"),
            "{error}"
        );
    }
}
