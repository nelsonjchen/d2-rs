// SPDX-License-Identifier: MPL-2.0
//! MP4 and WebM export from D2 v0.10.1 `d2cli/video_*.go`.
//!
//! Boards without scenarios, layers, or steps stay on static holds. Those
//! boards, and step tweens, use the display clock in `video_display.rs`:
//! 60 fps samples, shared viewports, linked-layer camera legs, and the
//! progress footer. Caption holds are not sampled yet.

use d2_rs_export::ExportFormat;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;
#[path = "video_display.rs"]
mod display;

const VIDEO_FPS: u32 = 60;
const VIDEO_MIN_SIDE: u32 = 48;
const VIDEO_MAX_WIDTH: u32 = 4096;
const VIDEO_MAX_HEIGHT: u32 = 2304;
const VIDEO_MAX_MACROBLOCKS_PER_SECOND: u32 = 2_073_600;
const VIDEO_MAX_TOTAL_PIXELS: i64 = 4096 * 2160 * 60 * 5 * 60;
const NANOS_PER_MILLI: u128 = 1_000_000;
const NANOS_PER_SECOND: u128 = 1_000_000_000;
const VIDEO_MAX_DURATION_NANOS: u128 = 3_600 * NANOS_PER_SECOND;

pub(crate) struct VideoOptions {
    pub size: Option<(u32, u32)>,
    pub quality: String,
    pub duration: Option<Duration>,
    pub interval_ms: u64,
    pub authored_scale: f64,
}

pub(crate) fn export(
    input: &[u8],
    boards: &[Vec<String>],
    format: ExportFormat,
    options: &VideoOptions,
    output: &Path,
) -> Result<Vec<u8>, String> {
    if boards.is_empty() {
        return Err("video requires at least one renderable board".into());
    }
    let encoder = encoder_name(format)?;
    let crf = quality_crf(format, &options.quality)?;
    let ffmpeg = look_path("ffmpeg").map_err(|error| missing_ffmpeg_error(format, &error))?;
    let frames = render_holds(input, boards, options)?;
    if frames.is_empty() {
        return Err("video renderer produced no frames".into());
    }
    let stdout = output.as_os_str() == "-";
    let staged = stage_output(output, stdout)?;
    let encode_result = encode_frames(&ffmpeg, &staged.path, format, encoder, crf, &frames);
    if let Err(error) = encode_result {
        let _ = std::fs::remove_file(&staged.path);
        return Err(error);
    }
    if stdout {
        let bytes = std::fs::read(&staged.path).map_err(|error| error.to_string())?;
        let _ = std::fs::remove_file(&staged.path);
        return Ok(bytes);
    }
    publish(&staged, output)?;
    Ok(Vec::new())
}

pub(crate) struct TimelineExport<'a> {
    pub root: &'a d2_rs_render::target::TargetDiagram,
    pub options: &'a d2_rs_render::RenderOptions,
    pub sketch: bool,
    pub progress: bool,
    pub progress_color: Option<&'a str>,
    pub layer_duration_ms: i64,
    pub board_path: &'a [String],
}

/// Encode a display-clock timeline. Static holds stay on `export`.
pub(crate) fn export_timeline(
    format: ExportFormat,
    options: &VideoOptions,
    output: &Path,
    request: TimelineExport<'_>,
) -> Result<Vec<u8>, String> {
    let encoder = encoder_name(format)?;
    let crf = quality_crf(format, &options.quality)?;
    let ffmpeg = look_path("ffmpeg").map_err(|error| missing_ffmpeg_error(format, &error))?;
    let frames = display::render(
        &display::DisplayRequest {
            root: request.root,
            options: request.options,
            sketch: request.sketch,
            progress: request.progress,
            progress_color: request.progress_color,
            layer_duration_ms: request.layer_duration_ms,
            board_path: request.board_path,
        },
        options,
    )?;
    if frames.is_empty() {
        return Err("video renderer produced no frames".into());
    }
    let stdout = output.as_os_str() == "-";
    let staged = stage_output(output, stdout)?;
    let encode_result = encode_frames(&ffmpeg, &staged.path, format, encoder, crf, &frames);
    if let Err(error) = encode_result {
        let _ = std::fs::remove_file(&staged.path);
        return Err(error);
    }
    if stdout {
        let bytes = std::fs::read(&staged.path).map_err(|error| error.to_string())?;
        let _ = std::fs::remove_file(&staged.path);
        return Ok(bytes);
    }
    publish(&staged, output)?;
    Ok(Vec::new())
}

struct Staged {
    path: PathBuf,
    atomic: bool,
}

fn stage_output(output: &Path, stdout: bool) -> Result<Staged, String> {
    if stdout {
        let file = tempfile_in(&std::env::temp_dir())?;
        return Ok(Staged {
            path: file,
            atomic: false,
        });
    }
    if output.as_os_str().is_empty() || output.to_string_lossy().ends_with('/') {
        return Err(format!("output path {} is a directory", output.display()));
    }
    if let Ok(info) = std::fs::symlink_metadata(output) {
        if info.is_dir() {
            return Err(format!("output path {} is a directory", output.display()));
        }
        if !info.is_file() {
            return Ok(Staged {
                path: tempfile_in(&std::env::temp_dir())?,
                atomic: false,
            });
        }
    }
    let directory = output.parent().filter(|path| !path.as_os_str().is_empty());
    if let Some(directory) = directory {
        std::fs::create_dir_all(directory).map_err(|error| error.to_string())?;
        if let Ok(path) = tempfile_in(directory) {
            return Ok(Staged { path, atomic: true });
        }
    }
    Ok(Staged {
        path: tempfile_in(&std::env::temp_dir())?,
        atomic: false,
    })
}

fn tempfile_in(directory: &Path) -> Result<PathBuf, String> {
    let name = format!("d2-video-{}-{}.part", std::process::id(), unique_suffix());
    let path = directory.join(name);
    std::fs::File::create(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

fn unique_suffix() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    COUNTER.fetch_add(1, Ordering::Relaxed)
}

fn publish(staged: &Staged, output: &Path) -> Result<(), String> {
    if staged.atomic && std::fs::rename(&staged.path, output).is_ok() {
        return Ok(());
    }
    std::fs::copy(&staged.path, output).map_err(|error| error.to_string())?;
    let _ = std::fs::remove_file(&staged.path);
    Ok(())
}

struct HeldFrame {
    rgba: Arc<[u8]>,
    width: u32,
    height: u32,
    repeats: u32,
}

fn render_holds(
    input: &[u8],
    boards: &[Vec<String>],
    options: &VideoOptions,
) -> Result<Vec<HeldFrame>, String> {
    let holds = plan_static_repeats(boards.len(), options.interval_ms, options.duration)?;
    let mut measured = Vec::with_capacity(boards.len());
    for args in boards {
        let mut prepared = super::prepare_source_gif_board(input, args)?;
        prepared.options.scale = Some(1.0);
        let (graph, result, labels, styles) = &prepared.source.layout;
        let board = d2_rs_export::plan_video_board(
            graph,
            result,
            labels,
            styles,
            &prepared.options,
            prepared.sketch,
        )
        .map_err(|error| error.to_string())?;
        let (width, height) = board.view_size();
        if !(width > 0.0 && height > 0.0) {
            return Err(format!(
                "video canvas {width:.0}x{height:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
            ));
        }
        measured.push((args, width, height));
    }
    let view_w = measured.iter().map(|(_, w, _)| *w).fold(0.0, f64::max);
    let view_h = measured.iter().map(|(_, _, h)| *h).fold(0.0, f64::max);
    let framing = frame_canvas(view_w, view_h, options.authored_scale, options.size)?;
    let samples = holds.len() as i64;
    let pixels = i64::from(framing.canvas_w) * i64::from(framing.canvas_h);
    if samples > 0 && pixels > VIDEO_MAX_TOTAL_PIXELS / samples {
        return Err(format!(
            "video canvas {}x{} over {samples} coded samples exceeds the {VIDEO_MAX_TOTAL_PIXELS} cumulative-pixel limit; reduce --video-size, --scale, or --video-duration",
            framing.canvas_w, framing.canvas_h
        ));
    }
    let mut rendered = Vec::with_capacity(measured.len());
    for (args, _, _) in &measured {
        let mut prepared = super::prepare_source_gif_board(input, args)?;
        prepared.options.scale = Some(framing.scale);
        let (graph, result, labels, styles) = &prepared.source.layout;
        let mut board = d2_rs_export::plan_video_board(
            graph,
            result,
            labels,
            styles,
            &prepared.options,
            prepared.sketch,
        )
        .map_err(|error| error.to_string())?;
        let (width, height, rgba) = board.render_rgba().map_err(|error| error.to_string())?;
        rendered.push(Arc::<[u8]>::from(place_on_canvas(
            width,
            height,
            &rgba,
            framing.canvas_w,
            framing.canvas_h,
        )));
    }
    let mut sequence = Vec::with_capacity(holds.len());
    for (board, repeats) in holds {
        sequence.push(HeldFrame {
            rgba: Arc::clone(&rendered[board]),
            width: framing.canvas_w,
            height: framing.canvas_h,
            repeats,
        });
    }
    Ok(sequence)
}

struct StaticTimeline {
    ends: Vec<u128>,
    period_ns: u128,
    duration_ns: u128,
    frames: u32,
    finish_on_last: bool,
    last_start: u128,
}

/// `videoFrameCount`: round the complete output clock up once.
fn video_frame_count(duration_ns: u128) -> u32 {
    let ticks = duration_ns
        .saturating_mul(u128::from(VIDEO_FPS))
        .saturating_add(NANOS_PER_SECOND - 1)
        / NANOS_PER_SECOND;
    u32::try_from(ticks).unwrap_or(u32::MAX)
}

/// `time.Duration(index) * time.Second / videoFPS`.
fn frame_instant_ns(index: u32) -> u128 {
    u128::from(index) * NANOS_PER_SECOND / u128::from(VIDEO_FPS)
}

/// Static `planVideo` + `sample` + `emitVideoHold`. Each entry is
/// `(board, repeats)`. The final tick of the last hold is already split.
fn plan_static_repeats(
    board_count: usize,
    interval_ms: u64,
    requested: Option<Duration>,
) -> Result<Vec<(usize, u32)>, String> {
    if board_count == 0 {
        return Err("video requires at least one renderable board".into());
    }
    let requested_ns = requested.map(|duration| duration.as_nanos());
    if let Some(nanos) = requested_ns.filter(|nanos| *nanos > 0) {
        if nanos > VIDEO_MAX_DURATION_NANOS {
            return Err("video duration must be between zero and 1h0m0s".into());
        }
    }
    let explicit = requested_ns.filter(|nanos| *nanos > 0);
    let hold_ns = u128::from(interval_ms) * NANOS_PER_MILLI;
    let mut ends = Vec::with_capacity(board_count);
    let mut cursor = 0_u128;
    for _ in 0..board_count {
        cursor = cursor.saturating_add(hold_ns);
        ends.push(cursor);
    }
    let mut period_ns = cursor;
    if let Some(wanted) = explicit {
        if wanted > period_ns && board_count == 1 {
            period_ns = wanted;
            ends[0] = wanted;
        }
    }
    let duration_ns = explicit.unwrap_or(period_ns);
    if period_ns == 0 || duration_ns == 0 || duration_ns > VIDEO_MAX_DURATION_NANOS {
        return Err("video exceeds the 1h0m0s duration limit".into());
    }
    let frames = video_frame_count(duration_ns);
    if frames == 0 {
        return Err("video renderer produced no frames".into());
    }
    let last_start = if board_count == 1 {
        0
    } else {
        ends[board_count - 2]
    };
    let timeline = StaticTimeline {
        ends,
        period_ns,
        duration_ns,
        frames,
        finish_on_last: explicit.is_none_or(|wanted| wanted == period_ns)
            && frame_instant_ns(frames - 1) < last_start,
        last_start,
    };
    let mut repeats = Vec::new();
    let mut index = 0_u32;
    while index < frames {
        let (segment, count) = timeline.sample(index);
        let final_hold = index + count >= frames;
        if final_hold && count > 1 {
            repeats.push((segment, count - 1));
            repeats.push((segment, 1));
        } else {
            repeats.push((segment, count));
        }
        index += count;
    }
    Ok(repeats)
}

impl StaticTimeline {
    fn sample(&self, index: u32) -> (usize, u32) {
        let at = frame_instant_ns(index);
        let mut in_cycle = at % self.period_ns;
        if self.finish_on_last && index + 1 == self.frames {
            in_cycle = self.last_start;
        }
        let segment = self
            .ends
            .iter()
            .position(|end| *end > in_cycle)
            .unwrap_or(self.ends.len() - 1);
        let stop = self.ends[segment];
        let boundary = at
            + stop
                .saturating_sub(in_cycle)
                .min(self.duration_ns.saturating_sub(at));
        let mut end = video_frame_count(boundary).min(self.frames);
        if self.finish_on_last && index + 1 < self.frames {
            end = end.min(self.frames - 1);
        }
        (segment, end.saturating_sub(index).max(1))
    }
}

struct Framing {
    canvas_w: u32,
    canvas_h: u32,
    scale: f64,
}

fn frame_canvas(
    view_w: f64,
    view_h: f64,
    authored_scale: f64,
    requested: Option<(u32, u32)>,
) -> Result<Framing, String> {
    let natural = requested.is_none();
    let scale = if let Some((width, height)) = requested {
        (f64::from(width) / view_w).min(f64::from(height) / view_h)
    } else {
        authored_scale
    };
    if !(scale > 0.0) || scale.is_infinite() {
        return Err(format!("invalid video scale {scale}"));
    }
    let mut width = (view_w * scale).ceil();
    let mut height = (view_h * scale).ceil();
    if let Some((requested_w, requested_h)) = requested {
        width = width.min(f64::from(requested_w));
        height = height.min(f64::from(requested_h));
    }
    if !(width > 0.0 && height > 0.0)
        || width > f64::from(VIDEO_MAX_WIDTH)
        || height > f64::from(VIDEO_MAX_HEIGHT)
    {
        return Err(format!(
            "video canvas {width:.0}x{height:.0} exceeds the video export limits of {VIDEO_MAX_WIDTH}x{VIDEO_MAX_HEIGHT}; use --video-size=1920x1080 or reduce --scale"
        ));
    }
    let (canvas_w, canvas_h) = if natural {
        let mut w = width as u32;
        let mut h = height as u32;
        w += w % 2;
        h += h % 2;
        w = w.max(VIDEO_MIN_SIDE);
        h = h.max(VIDEO_MIN_SIDE);
        validate_size(w, h).map_err(|error| {
            format!("video canvas: {error}; use --video-size=1920x1080 or reduce --scale")
        })?;
        (w, h)
    } else {
        let (w, h) = requested.unwrap();
        validate_size(w, h)?;
        (w, h)
    };
    Ok(Framing {
        canvas_w,
        canvas_h,
        scale,
    })
}

pub(crate) fn parse_video_size(raw: &str) -> Result<(u32, u32), String> {
    let lowered = raw.to_ascii_lowercase();
    let Some((width, height)) = lowered.split_once('x') else {
        return Err("expected WIDTHxHEIGHT, for example 1920x1080".into());
    };
    let width = parse_uint31(width)?;
    let height = parse_uint31(height)?;
    validate_size(width, height)?;
    Ok((width, height))
}

/// `strconv.ParseUint(s, 10, 31)`: no sign, and the value must fit in 31 bits.
fn parse_uint31(raw: &str) -> Result<u32, String> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("expected WIDTHxHEIGHT, for example 1920x1080".into());
    }
    let value: u64 = raw
        .parse()
        .map_err(|_| "expected WIDTHxHEIGHT, for example 1920x1080".to_owned())?;
    if value > i32::MAX as u64 {
        return Err("expected WIDTHxHEIGHT, for example 1920x1080".into());
    }
    Ok(value as u32)
}

fn validate_size(width: u32, height: u32) -> Result<(), String> {
    if width < VIDEO_MIN_SIDE
        || height < VIDEO_MIN_SIDE
        || !width.is_multiple_of(2)
        || !height.is_multiple_of(2)
    {
        return Err(format!(
            "{width}x{height} is invalid: dimensions must be even and at least {VIDEO_MIN_SIDE} pixels"
        ));
    }
    if width > VIDEO_MAX_WIDTH || height > VIDEO_MAX_HEIGHT {
        return Err(format!(
            "{width}x{height} exceeds the video export limits of {VIDEO_MAX_WIDTH} pixels wide and {VIDEO_MAX_HEIGHT} high"
        ));
    }
    let blocks = width.div_ceil(16) * height.div_ceil(16);
    if blocks.saturating_mul(VIDEO_FPS) > VIDEO_MAX_MACROBLOCKS_PER_SECOND {
        return Err(format!(
            "{width}x{height} at {VIDEO_FPS} fps exceeds the video export limit; try 3840x2160"
        ));
    }
    Ok(())
}

fn place_on_canvas(width: u32, height: u32, rgba: &[u8], canvas_w: u32, canvas_h: u32) -> Vec<u8> {
    let mut canvas = vec![255_u8; canvas_w as usize * canvas_h as usize * 4];
    let copy_w = width.min(canvas_w) as usize;
    let copy_h = height.min(canvas_h) as usize;
    let origin_x = (canvas_w as usize - copy_w) / 2;
    let origin_y = (canvas_h as usize - copy_h) / 2;
    for y in 0..copy_h {
        let src = (y * width as usize) * 4;
        let dst = ((origin_y + y) * canvas_w as usize + origin_x) * 4;
        let row = &rgba[src..src + copy_w * 4];
        canvas[dst..dst + copy_w * 4].copy_from_slice(row);
    }
    canvas
}

fn encoder_name(format: ExportFormat) -> Result<&'static str, String> {
    match format {
        ExportFormat::Mp4 => Ok("libx264"),
        ExportFormat::Webm => Ok("libvpx-vp9"),
        _ => Err("video export requires MP4 or WebM output".into()),
    }
}

fn quality_crf(format: ExportFormat, quality: &str) -> Result<i32, String> {
    let table: &[(&str, i32, i32)] = &[
        ("low", 28, 48),
        ("medium", 22, 42),
        ("high", 18, 36),
        ("best", 12, 20),
    ];
    let Some((_, mp4, webm)) = table.iter().find(|(name, _, _)| *name == quality) else {
        return Err("--video-quality must be low, medium, high, or best".into());
    };
    match format {
        ExportFormat::Mp4 => Ok(*mp4),
        ExportFormat::Webm => Ok(*webm),
        _ => Err(format!("invalid video format or quality {quality:?}")),
    }
}

fn encode_frames(
    ffmpeg: &Path,
    path: &Path,
    format: ExportFormat,
    encoder: &str,
    crf: i32,
    frames: &[HeldFrame],
) -> Result<(), String> {
    let mut child = Command::new(ffmpeg)
        .args(encoder_args(format, encoder, crf, path))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start FFmpeg: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("FFmpeg stdin was not piped")?;
    let first = &frames[0];
    let write_result = (|| {
        stdin.write_all(&track_header(first.width, first.height))?;
        let mut tick = 0_u32;
        let mut last_hold = 0_u32;
        for frame in frames {
            if frame.repeats == 0 || frame.width % 2 != 0 || frame.height % 2 != 0 {
                return Err(std::io::Error::other(format!(
                    "invalid video frame or repeat count {}",
                    frame.repeats
                )));
            }
            stdin.write_all(&block_header(
                tick,
                frame.repeats,
                frame.width * frame.height * 4,
            ))?;
            stdin.write_all(&frame.rgba)?;
            tick += frame.repeats;
            last_hold = frame.repeats;
        }
        if last_hold != 1 {
            return Err(std::io::Error::other(
                "video renderer must emit its final tick separately",
            ));
        }
        Ok(())
    })();
    drop(stdin);
    let output = child
        .wait_with_output()
        .map_err(|error| error.to_string())?;
    if let Err(error) = write_result {
        return Err(error.to_string());
    }
    if !output.status.success() {
        let message = String::from_utf8_lossy(&output.stderr);
        let message = message.trim();
        let status = output
            .status
            .code()
            .map(|code| format!("exit status {code}"))
            .unwrap_or_else(|| output.status.to_string());
        if message.is_empty() {
            return Err(format!("FFmpeg ({encoder}): {status}"));
        }
        let hint = if message.contains("fps_mode") {
            " (video export requires FFmpeg 5.1 or newer)"
        } else {
            ""
        };
        return Err(format!("FFmpeg ({encoder}): {status}: {message}{hint}"));
    }
    Ok(())
}

fn encoder_args(format: ExportFormat, encoder: &str, crf: i32, path: &Path) -> Vec<String> {
    let mut args = vec![
        "-nostdin".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
        "-filter_threads".into(),
        "1".into(),
        "-f".into(),
        "matroska".into(),
        "-i".into(),
        "pipe:0".into(),
        "-an".into(),
        "-c:v".into(),
        encoder.into(),
        "-threads".into(),
        "4".into(),
        "-crf".into(),
        crf.to_string(),
        "-vf".into(),
        "scale=in_range=full:out_range=limited:out_color_matrix=bt709,format=yuv420p,setparams=range=limited:color_primaries=bt709:color_trc=iec61966-2-1:colorspace=bt709".into(),
        "-enc_time_base".into(),
        format!("1:{VIDEO_FPS}"),
        "-fps_mode".into(),
        "passthrough".into(),
    ];
    match format {
        ExportFormat::Mp4 => args.extend([
            "-bf".into(),
            "0".into(),
            "-preset".into(),
            "medium".into(),
            "-x264-params".into(),
            "rc-lookahead=4:sync-lookahead=0".into(),
            "-movie_timescale".into(),
            "30000".into(),
            "-movflags".into(),
            "+faststart".into(),
            "-f".into(),
            "mp4".into(),
        ]),
        ExportFormat::Webm => args.extend([
            "-b:v".into(),
            "0".into(),
            "-deadline".into(),
            "realtime".into(),
            "-cpu-used".into(),
            "5".into(),
            "-tune-content".into(),
            "screen".into(),
            "-row-mt".into(),
            "1".into(),
            "-lag-in-frames".into(),
            "0".into(),
            "-f".into(),
            "webm".into(),
        ]),
        _ => {}
    }
    args.push(format!("file:{}", path.display()));
    args
}

pub(crate) fn look_path(name: &str) -> Result<PathBuf, String> {
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    for directory in std::env::split_paths(&path_env) {
        if directory.as_os_str().is_empty() {
            continue;
        }
        let candidate = directory.join(name);
        if is_executable(&candidate) {
            return Ok(candidate);
        }
    }
    Err(format!(
        "exec: \"{name}\": executable file not found in $PATH"
    ))
}

fn is_executable(path: &Path) -> bool {
    let Ok(info) = std::fs::metadata(path) else {
        return false;
    };
    if !info.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        info.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

pub(crate) fn missing_ffmpeg_error(format: ExportFormat, err: &str) -> String {
    let encoder = encoder_name(format).unwrap_or("libx264");
    let label = match format {
        ExportFormat::Webm => "webm",
        _ => "mp4",
    };
    format!("{label} export requires FFmpeg 5.1 or newer with {encoder} on PATH: {err}")
}

fn track_header(width: u32, height: u32) -> Vec<u8> {
    let mut header = ebml_element(
        0x1a45dfa3,
        &[
            ebml_element(0x4282, &[b"matroska".to_vec()]),
            ebml_element(0x4287, &[vec![4]]),
            ebml_element(0x4285, &[vec![2]]),
        ],
    );
    header.extend_from_slice(&[
        0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ]);
    header.extend(ebml_element(
        0x1549a966,
        &[
            ebml_element(0x2ad7b1, &[ebml_uint(1_000_000)]),
            ebml_element(0x4d80, &[b"D2".to_vec()]),
            ebml_element(0x5741, &[b"D2".to_vec()]),
        ],
    ));
    let track = ebml_element(
        0xae,
        &[
            ebml_element(0xd7, &[vec![1]]),
            ebml_element(0x73c5, &[vec![1]]),
            ebml_element(0x83, &[vec![1]]),
            ebml_element(0x86, &[b"V_UNCOMPRESSED".to_vec()]),
            ebml_element(0x23e383, &[ebml_uint(1_000_000_000 / u64::from(VIDEO_FPS))]),
            ebml_element(
                0xe0,
                &[
                    ebml_element(0xb0, &[ebml_uint(u64::from(width))]),
                    ebml_element(0xba, &[ebml_uint(u64::from(height))]),
                    ebml_element(0x2eb524, &[b"RGBA".to_vec()]),
                ],
            ),
        ],
    );
    header.extend(ebml_element(0x1654ae6b, &[track]));
    header
}

fn block_header(tick: u32, repeats: u32, pixel_bytes: u32) -> Vec<u8> {
    let milliseconds =
        |frame: u32| (u64::from(frame) * 1000 + u64::from(VIDEO_FPS) / 2) / u64::from(VIDEO_FPS);
    let start = milliseconds(tick);
    let duration = milliseconds(tick + repeats) - start;
    let block = ebml_prefix(0xa1, pixel_bytes as usize, &[vec![0x81, 0, 0, 0]]);
    let group = ebml_prefix(
        0xa0,
        pixel_bytes as usize,
        &[ebml_element(0x9b, &[ebml_uint(duration)]), block],
    );
    ebml_prefix(
        0x1f43b675,
        pixel_bytes as usize,
        &[ebml_element(0xe7, &[ebml_uint(start)]), group],
    )
}

fn ebml_element(id: u32, fields: &[Vec<u8>]) -> Vec<u8> {
    ebml_prefix(id, 0, fields)
}

fn ebml_prefix(id: u32, following: usize, fields: &[Vec<u8>]) -> Vec<u8> {
    let size = following + fields.iter().map(Vec::len).sum::<usize>();
    let width = 1.max(usize_bits(size + 1).div_ceil(7));
    let mut header = ebml_uint(u64::from(id));
    header.extend(ebml_uint(size as u64 | 1 << (7 * width)));
    for field in fields {
        header.extend_from_slice(field);
    }
    header
}

fn ebml_uint(value: u64) -> Vec<u8> {
    let width = 1.max(u64_bits(value).div_ceil(8));
    value.to_be_bytes()[8 - width..].to_vec()
}

fn usize_bits(value: usize) -> usize {
    usize::BITS as usize - value.leading_zeros() as usize
}

fn u64_bits(value: u64) -> usize {
    64 - value.leading_zeros() as usize
}

pub(crate) fn parse_go_duration(raw: &str) -> Result<Duration, String> {
    if raw.is_empty() {
        return Err(format!("time: invalid duration {raw:?}"));
    }
    let mut rest = raw;
    let mut negative = false;
    if let Some(stripped) = rest.strip_prefix('-') {
        negative = true;
        rest = stripped;
    } else if let Some(stripped) = rest.strip_prefix('+') {
        rest = stripped;
    }
    if rest.is_empty()
        || !rest
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '.')
    {
        return Err(format!("time: invalid duration {raw:?}"));
    }
    let mut nanos: i128 = 0;
    let mut saw_unit = false;
    while !rest.is_empty() {
        let number_end = rest
            .find(|c: char| c != '.' && !c.is_ascii_digit())
            .unwrap_or(rest.len());
        if number_end == 0 {
            return Err(format!("time: invalid duration {raw:?}"));
        }
        let number = &rest[..number_end];
        rest = &rest[number_end..];
        let unit_end = rest
            .find(|c: char| c.is_ascii_digit() || c == '.')
            .unwrap_or(rest.len());
        let unit = &rest[..unit_end];
        rest = &rest[unit_end..];
        if unit.is_empty() {
            return Err(format!("time: missing unit in duration {raw:?}"));
        }
        let scale: i128 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            other => return Err(format!("time: unknown unit {other:?} in duration {raw:?}")),
        };
        let value: f64 = number
            .parse()
            .map_err(|_| format!("time: invalid duration {raw:?}"))?;
        if !value.is_finite() {
            return Err(format!("time: invalid duration {raw:?}"));
        }
        nanos += (value * scale as f64).round() as i128;
        saw_unit = true;
    }
    if !saw_unit {
        return Err(format!("time: missing unit in duration {raw:?}"));
    }
    if negative {
        nanos = -nanos;
    }
    if nanos < 0 {
        return Ok(Duration::ZERO);
    }
    Ok(Duration::from_nanos(
        u64::try_from(nanos).unwrap_or(u64::MAX),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_size_rejects_odd_and_named_resolutions() {
        assert!(
            parse_video_size("1080p")
                .unwrap_err()
                .contains("WIDTHxHEIGHT")
        );
        assert!(parse_video_size("1920x1080").is_ok());
        assert!(
            parse_video_size("47x48")
                .unwrap_err()
                .contains("at least 48")
        );
    }

    #[test]
    fn natural_canvas_pads_to_an_even_minimum() {
        let framing = frame_canvas(10.0, 10.0, 1.0, None).unwrap();
        assert_eq!((framing.canvas_w, framing.canvas_h), (48, 48));
        let fitted = frame_canvas(100.0, 50.0, 1.0, Some((320, 180))).unwrap();
        assert_eq!((fitted.canvas_w, fitted.canvas_h), (320, 180));
        assert!((fitted.scale - 3.2).abs() < 1e-9);
    }

    #[test]
    fn matroska_header_names_the_rgba_track() {
        let header = track_header(48, 58);
        assert!(header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
        assert!(header.windows(8).any(|window| window == b"matroska"));
        assert!(header.windows(4).any(|window| window == b"RGBA"));
    }

    #[test]
    fn final_tick_is_split_from_a_hold() {
        assert_eq!(
            plan_static_repeats(1, 1000, None).unwrap(),
            vec![(0, 59), (0, 1)]
        );
    }

    #[test]
    fn clock_rounds_the_whole_tour_once() {
        // video_frames_test.go TestVideoClockRoundsOnceAndHonorsCaptions, the
        // caption-free 39ms / 300ms arm.
        let holds = plan_static_repeats(3, 39, Some(Duration::from_millis(300))).unwrap();
        let mut frames = Vec::new();
        for (segment, repeats) in holds {
            frames.extend(std::iter::repeat_n(segment, repeats as usize));
        }
        assert_eq!(
            frames,
            vec![0, 0, 0, 1, 1, 2, 2, 2, 0, 0, 1, 1, 2, 2, 2, 0, 0, 1]
        );
    }

    #[test]
    fn minute_holds_split_only_the_final_tick() {
        // video_frames_test.go TestVideoStaticHoldAndStablePlacement.
        assert_eq!(
            plan_static_repeats(2, 60_000, None).unwrap(),
            vec![(0, 3600), (1, 3599), (1, 1)]
        );
    }

    #[test]
    fn longer_single_board_is_one_hold() {
        assert_eq!(
            plan_static_repeats(1, 1000, Some(Duration::from_millis(2500))).unwrap(),
            vec![(0, 149), (0, 1)]
        );
    }

    #[test]
    fn trimmed_tour_keeps_millisecond_boundaries() {
        assert_eq!(
            plan_static_repeats(3, 1000, Some(Duration::from_millis(1500))).unwrap(),
            vec![(0, 60), (1, 29), (1, 1)]
        );
    }

    #[test]
    fn duration_limits_match_go() {
        assert_eq!(
            plan_static_repeats(1, 1000, Some(Duration::from_secs(3601))).unwrap_err(),
            "video duration must be between zero and 1h0m0s"
        );
        assert_eq!(
            plan_static_repeats(3601, 1000, None).unwrap_err(),
            "video exceeds the 1h0m0s duration limit"
        );
        assert!(plan_static_repeats(3600, 1000, None).is_ok());
        assert!(plan_static_repeats(4000, 1000, Some(Duration::from_secs(10))).is_ok());
    }

    #[test]
    fn thirty_minute_uhd_static_hold_fits_the_five_minute_budget() {
        // video_frames_test.go TestVideoLong4KBudget: one static board held
        // for 30 minutes is two coded samples and must not exceed 3840x2160.
        let holds = plan_static_repeats(1, 1000, Some(Duration::from_secs(30 * 60))).unwrap();
        assert_eq!(holds, vec![(0, 107_999), (0, 1)]);
        let pixels = 3840_i64 * 2160;
        assert!(pixels <= VIDEO_MAX_TOTAL_PIXELS / holds.len() as i64);
        // A one-pass tour of 400 distinct 4K holds is inside Go's budget and
        // outside the previous constant, which dropped the final * 60.
        let wide = plan_static_repeats(400, 1000, None).unwrap();
        assert!(wide.len() > 320);
        assert!(pixels <= VIDEO_MAX_TOTAL_PIXELS / wide.len() as i64);
        assert!(pixels > (4096 * 2160 * 60 * 5) / wide.len() as i64);
    }

    #[test]
    fn video_size_matches_go_acceptance() {
        for valid in [
            "48x48",
            "1920X1080",
            "1080x1920",
            "3840x2160",
            "4096x2160",
            "4096x2048",
            "3584x2304",
        ] {
            assert!(parse_video_size(valid).is_ok(), "{valid}");
        }
        for invalid in [
            "",
            "1920",
            "480p",
            "2x2",
            "1281x720",
            "4098x48",
            "48x2306",
            "4096x2176",
            "2160x3840",
            "2147483648x50",
        ] {
            assert!(parse_video_size(invalid).is_err(), "{invalid}");
        }
        assert!(
            parse_video_size("2147483648x50")
                .unwrap_err()
                .contains("WIDTHxHEIGHT")
        );
        assert!(
            parse_video_size("+1920x1080")
                .unwrap_err()
                .contains("WIDTHxHEIGHT")
        );
    }

    #[test]
    fn duration_parser_matches_go_units() {
        assert_eq!(
            parse_go_duration("700ms").unwrap(),
            Duration::from_millis(700)
        );
        assert_eq!(
            parse_go_duration("1.5s").unwrap(),
            Duration::from_millis(1500)
        );
        assert!(parse_go_duration("1").unwrap_err().contains("missing unit"));
        assert!(
            parse_go_duration("1x")
                .unwrap_err()
                .contains("unknown unit")
        );
    }

    #[test]
    fn static_board_renders_an_even_canvas_without_ffmpeg() {
        let frames = super::render_holds(
            b"a -> b\n",
            &[Vec::new()],
            &super::VideoOptions {
                size: Some((320, 180)),
                quality: "high".into(),
                duration: None,
                interval_ms: 1000,
                authored_scale: 1.0,
            },
        )
        .unwrap();
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].width, 320);
        assert_eq!(frames[0].height, 180);
        assert_eq!(frames[0].repeats, 59);
        assert_eq!(frames[1].repeats, 1);
        assert_eq!(frames[0].rgba.len(), 320 * 180 * 4);
        assert!(frames[0].rgba.iter().any(|byte| *byte != 255));
    }
}
